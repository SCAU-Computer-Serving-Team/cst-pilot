use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    billing::{
        BILLING_LEDGER_FILE, Billing, BillingLedgerEntry, BillingLookup, BillingRequest,
        MAX_BILLING_LEDGER_BYTES,
    },
    outbox::{MAX_RECORD_BYTES, QueuedRecord},
    owner::{Owner, Proof},
    record::local_iso,
    storage::{LocalFiles, encode_name},
};

const DRAFT_BYTES: usize = 2 * MAX_RECORD_BYTES;
#[derive(Clone)]
pub struct Drafts {
    files: LocalFiles,
}
struct Candidate {
    raw: Vec<u8>,
    draft: Value,
}
impl Drafts {
    pub fn new(root: &Path, owner: Arc<Owner>) -> Result<Self, String> {
        Ok(Self {
            files: LocalFiles::new(root, owner)?,
        })
    }
    pub fn path(&self, id: &str) -> Result<PathBuf, String> {
        Ok(self
            .files
            .path(&format!("drafts/{}.json", encode_name(id)?)))
    }
    /// No await or external lookup while the short per-file transaction is held.
    pub fn save(
        &self,
        record: &QueuedRecord,
        last_activity: u64,
        requests: &[BillingRequest],
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let sealed = record.value()["final"].as_bool().unwrap_or(false)
            || !record.value()["endReason"]
                .as_str()
                .unwrap_or("")
                .is_empty();
        self.save_snapshot(record, last_activity, requests, sealed, cancel)
    }
    pub(crate) fn save_snapshot(
        &self,
        record: &QueuedRecord,
        last_activity: u64,
        requests: &[BillingRequest],
        sealed: bool,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let path = self.path(record.id())?;
        let value = json!({"record":record.value(),"lastTurnEndedAt":last_activity,"ownerPid":std::process::id(),"owner":self.files.owner.proof(),"cstoaRequests":requests,"sealed":sealed});
        let bytes = serde_json::to_vec(&value).map_err(|_| "遥测草稿无法编码。")?;
        if bytes.len() > DRAFT_BYTES {
            return Err("遥测草稿超过大小限制。".into());
        }
        self.files.transaction(&path, cancel, || {
            if let Some(old) = self.files.read(&path, DRAFT_BYTES)? {
                let previous: Value =
                    serde_json::from_slice(&old).map_err(|_| "已有遥测草稿损坏。")?;
                if previous.pointer("/record/recordId").and_then(Value::as_str) != Some(record.id())
                {
                    return Err("已有草稿记录标识不匹配。".into());
                }
                if previous
                    .get("owner")
                    .and_then(|value| serde_json::from_value::<Proof>(value.clone()).ok())
                    .is_some_and(|proof| {
                        proof.token != self.files.owner.proof().token && proof.alive()
                    })
                {
                    return Err("遥测草稿属于另一个活跃实例。".into());
                }
                if previous
                    .pointer("/record/revision")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > record.revision())
                {
                    return Ok(());
                }
                if previous.pointer("/record/revision").and_then(Value::as_u64)
                    == Some(record.revision())
                    && previous.get("record") != Some(record.value())
                {
                    return Err("同一遥测版本的内容不能改写。".into());
                }
                if previous.pointer("/record/final").and_then(Value::as_bool) == Some(true)
                    && !record.value()["final"].as_bool().unwrap_or(false)
                {
                    return Err("已定稿草稿不能恢复为中间快照。".into());
                }
            }
            self.files.write(&path, &bytes, cancel)
        })
    }
    pub fn remove_if(
        &self,
        record: &QueuedRecord,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let path = self.path(record.id())?;
        self.files.transaction(&path, cancel, || {
            if let Some(bytes) = self.files.read(&path, DRAFT_BYTES)? {
                let draft: Value = serde_json::from_slice(&bytes).map_err(|_| "遥测草稿损坏。")?;
                if draft.get("record") == Some(record.value()) {
                    self.files.remove_exact(&path, &bytes)?;
                }
            }
            Ok(())
        })
    }
    fn candidate(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<Candidate>, String> {
        self.files.transaction(path, cancel, || {
            let Some(raw) = self.files.read(path, DRAFT_BYTES)? else {
                return Ok(None);
            };
            let draft: Value = serde_json::from_slice(&raw).map_err(|_| "遥测草稿损坏。")?;
            if draft
                .get("owner")
                .and_then(|value| serde_json::from_value::<Proof>(value.clone()).ok())
                .is_some_and(|proof| proof.alive())
            {
                return Ok(None);
            }
            let record = draft
                .get("record")
                .filter(|value| value.is_object())
                .ok_or("遥测草稿缺少记录。")?;
            // Unknown or damaged records are retained even when counters are absent.
            QueuedRecord::new(record.clone())?;
            if ![
                record.get("prompts"),
                record.get("turns"),
                record.pointer("/cstoaBilling/requests"),
            ]
            .iter()
            .any(|value| value.and_then(Value::as_u64).is_some_and(|v| v > 0))
            {
                self.files.remove_exact(path, &raw)?;
                return Ok(None);
            }
            Ok(Some(Candidate { raw, draft }))
        })
    }
    /// 远端已成功入队后记录 `remoteQueued: true` 并释放 `owner`，使活进程周期恢复能继续完成本地台账补写（R2-P1-05）。
    pub fn mark_remote_queued_and_release_owner(
        &self,
        record: &QueuedRecord,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let path = self.path(record.id())?;
        self.files.transaction(&path, cancel, || {
            let Some(bytes) = self.files.read(&path, DRAFT_BYTES)? else {
                return Ok(());
            };
            let mut draft: Value = serde_json::from_slice(&bytes).map_err(|_| "遥测草稿损坏。")?;
            if draft.get("record") != Some(record.value()) {
                return Ok(());
            }
            if let Some(object) = draft.as_object_mut() {
                object.remove("owner");
                object.insert("sealed".into(), json!(true));
                object.insert("remoteQueued".into(), json!(true));
            }
            let updated = serde_json::to_vec(&draft).map_err(|_| "遥测草稿无法编码。")?;
            if updated.len() > DRAFT_BYTES {
                return Err("遥测草稿超过大小限制。".into());
            }
            self.files.write(&path, &updated, cancel)?;
            Ok(())
        })
    }

    fn mark_remote_queued_exact(
        &self,
        path: &Path,
        expected: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, String> {
        self.files.transaction(path, cancel, || {
            if self.files.read(path, DRAFT_BYTES)?.as_deref() != Some(expected) {
                return Ok(None);
            }
            let mut draft: Value =
                serde_json::from_slice(expected).map_err(|_| "遥测草稿损坏。")?;
            if let Some(object) = draft.as_object_mut() {
                object.insert("remoteQueued".into(), json!(true));
            }
            let updated = serde_json::to_vec(&draft).map_err(|_| "遥测草稿无法编码。")?;
            if updated.len() > DRAFT_BYTES {
                return Err("遥测草稿超过大小限制。".into());
            }
            self.files.write(path, &updated, cancel)?;
            Ok(Some(updated))
        })
    }

    fn seal(
        &self,
        path: &Path,
        candidate: &Candidate,
        record: &QueuedRecord,
        settled_requests: &[BillingRequest],
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, String> {
        self.files.transaction(path, cancel, || {
            if self.files.read(path, DRAFT_BYTES)?.as_deref() != Some(candidate.raw.as_slice()) {
                return Ok(None);
            }
            let mut value = candidate.draft.clone();
            let object = value.as_object_mut().ok_or("遥测草稿格式无效。")?;
            object.remove("owner");
            object.insert("sealed".into(), json!(true));
            object.insert("record".into(), record.value().clone());
            // 将恢复阶段新查得的扣点明细一并落盘封存，防止二次崩溃或台账故障后丢账（R2-P1-01）。
            object.insert(
                "cstoaRequests".into(),
                serde_json::to_value(settled_requests).map_err(|_| "遥测扣点明细无法编码。")?,
            );
            let bytes = serde_json::to_vec(&value).map_err(|_| "遥测草稿无法编码。")?;
            if bytes.len() > DRAFT_BYTES {
                return Err("遥测草稿超过大小限制。".into());
            }
            self.files.write(path, &bytes, cancel)?;
            Ok(Some(bytes))
        })
    }
    /// Freeze recovered content before enqueue. Retries reuse the sealed revision and old environment.
    pub async fn recover<F, Fut>(
        &self,
        persist: F,
        lookup: Option<&dyn BillingLookup>,
        cancel: CancellationToken,
    ) -> Result<Vec<QueuedRecord>, String>
    where
        F: Fn(QueuedRecord) -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        let this = self.clone();
        let paths = tokio::task::spawn_blocking(move || this.list())
            .await
            .map_err(|_| "遥测草稿扫描中断。")??;
        let mut recovered = Vec::new();
        for path in paths {
            if cancel.is_cancelled() {
                break;
            }
            let this = self.clone();
            let target = path.clone();
            let token = cancel.clone();
            let candidate =
                tokio::task::spawn_blocking(move || this.candidate(&target, &token)).await;
            let Ok(Ok(Some(candidate))) = candidate else {
                continue;
            };
            let Ok(mut value) = crash_value(
                candidate.draft["record"].clone(),
                candidate.draft["lastTurnEndedAt"].as_u64().unwrap_or(0),
            ) else {
                continue;
            };
            // Unmarked final drafts are already sealed snapshots from compatible writers.
            let sealed = candidate.draft["sealed"].as_bool().unwrap_or_else(|| {
                !candidate.draft["record"]["endReason"]
                    .as_str()
                    .unwrap_or("")
                    .is_empty()
            });
            let fallback_ts = candidate.draft["lastTurnEndedAt"].as_u64();
            let raw_requests: Vec<BillingRequest> = candidate
                .draft
                .get("cstoaRequests")
                .and_then(|raw| serde_json::from_value::<Vec<BillingRequest>>(raw.clone()).ok())
                .unwrap_or_default()
                .into_iter()
                .filter(|item| {
                    item.request_id.as_ref().is_none_or(|id| {
                        !id.is_empty()
                            && id.len() <= 256
                            && id.bytes().all(|c| c.is_ascii_graphic())
                    }) && item.quota_points.is_none_or(|v| v <= 9_007_199_254_740_991)
                })
                .collect();
            let mut settled_snapshot = raw_requests.clone();
            if !sealed && let Some(lookup) = lookup {
                let billing = Billing::restore(raw_requests);
                billing
                    .settle(lookup, cancel.clone(), Duration::from_millis(4500))
                    .await;
                settled_snapshot = billing.snapshot();
                if let Some(summary) = billing.summary() {
                    let summary =
                        serde_json::to_value(summary).map_err(|_| "遥测扣点汇总无法编码。")?;
                    if value["cstoaBilling"] != summary
                        && value["v"] == "0.2"
                        && value["revision"] == candidate.draft["record"]["revision"]
                    {
                        let revision = value["revision"]
                            .as_u64()
                            .unwrap_or(0)
                            .checked_add(1)
                            .filter(|v| *v <= 9_007_199_254_740_991);
                        let Some(revision) = revision else {
                            continue;
                        };
                        value["revision"] = json!(revision);
                    }
                    value["cstoaBilling"] = summary;
                }
            }
            let session_id_opt = value
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let Ok(record) = QueuedRecord::new(value) else {
                continue;
            };
            let already_remote_queued = candidate.draft["remoteQueued"].as_bool().unwrap_or(false);
            let this = self.clone();
            let target = path.clone();
            let token = cancel.clone();
            let output = record.clone();
            let settled_for_seal = settled_snapshot.clone();
            let sealed = tokio::task::spawn_blocking(move || {
                this.seal(&target, &candidate, &output, &settled_for_seal, &token)
            })
            .await;
            let Ok(Ok(Some(mut bytes))) = sealed else {
                continue;
            };
            // 远端幂等入队与本地补账解耦：台账持续故障不阻断远端定稿入队，两者全部完成后才删除草稿（R2-P1-05）。
            let mut remote_ok = already_remote_queued;
            if !remote_ok && persist(record.clone()).await.is_ok() {
                remote_ok = true;
                recovered.push(record.clone());
                let this = self.clone();
                let target = path.clone();
                let prev_bytes = bytes.clone();
                let token = cancel.clone();
                if let Ok(Ok(Some(updated))) = tokio::task::spawn_blocking(move || {
                    this.mark_remote_queued_exact(&target, &prev_bytes, &token)
                })
                .await
                {
                    bytes = updated;
                }
            }
            let ledger_ok = if let Some(sid) = session_id_opt {
                let this = self.clone();
                let reqs = settled_snapshot;
                let token = cancel.clone();
                matches!(
                    tokio::task::spawn_blocking(move || {
                        this.record_billing_ledger_with_fallback(&sid, &reqs, fallback_ts, &token)
                    })
                    .await,
                    Ok(Ok(()))
                )
            } else {
                true
            };
            if !remote_ok || !ledger_ok {
                continue;
            }
            let this = self.clone();
            let token = cancel.clone();
            let _ = tokio::task::spawn_blocking(move || {
                this.files
                    .transaction(&path, &token, || this.files.remove_exact(&path, &bytes))
            })
            .await;
        }
        Ok(recovered)
    }
    pub fn record_billing_ledger(
        &self,
        session_id: &str,
        requests: &[BillingRequest],
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        self.record_billing_ledger_with_fallback(session_id, requests, None, cancel)
    }

    pub fn record_billing_ledger_with_fallback(
        &self,
        session_id: &str,
        requests: &[BillingRequest],
        fallback_timestamp: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let incoming: Vec<BillingLedgerEntry> = requests
            .iter()
            .filter_map(|req| {
                let request_id = req.request_id.as_ref().filter(|id| !id.is_empty())?.clone();
                let quota_points = req.quota_points?;
                let model_authoritative = req.model_authoritative
                    && req
                        .model
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|m| !m.is_empty());
                let timestamp_authoritative =
                    req.timestamp_authoritative && req.timestamp.is_some_and(|ts| ts > 0);
                Some(BillingLedgerEntry {
                    session_id: session_id.to_owned(),
                    request_id,
                    model: req.model.clone(),
                    timestamp: req
                        .timestamp
                        .filter(|ts| *ts > 0)
                        .or(fallback_timestamp.filter(|ts| *ts > 0)),
                    quota_points: Some(quota_points),
                    model_authoritative,
                    timestamp_authoritative,
                })
            })
            .collect();
        if incoming.is_empty() {
            return Ok(());
        }
        let path = self.files.path(BILLING_LEDGER_FILE);
        self.files.transaction(&path, cancel, || {
            let mut merged: BTreeMap<String, BillingLedgerEntry> = BTreeMap::new();
            let mut saw_corrupt_line = false;
            if let Some(file) = self.files.open_read(&path)? {
                let scan = super::billing::parse_ledger_reader_lossy(
                    std::io::BufReader::new(file),
                    &mut merged,
                )?;
                // 未读至 EOF 绝不允许用部分扫描结果重写覆盖原台账，防止丢失未读尾部有效记录（R2-P1-04）。
                if scan.truncated_scan {
                    return Err("本地台账超过单次安全扫描上限，拒绝覆盖原文件。".into());
                }
                saw_corrupt_line = scan.saw_corrupt;
                // 若非空文件无任何有效行且检测到损坏，拒绝覆盖原文件以保护人工恢复机会。
                if scan.non_empty && merged.is_empty() && saw_corrupt_line {
                    return Err("本地台账文件损坏且无有效记录，拒绝覆盖。".into());
                }
            }
            let mut changed = saw_corrupt_line;
            for entry in incoming {
                if super::billing::merge_ledger_entry(&mut merged, entry) {
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
            let mut serialized: Vec<(BillingLedgerEntry, String)> = merged
                .into_values()
                .filter_map(|entry| {
                    serde_json::to_string(&entry)
                        .ok()
                        .map(|line| (entry, format!("{line}\n")))
                })
                .collect();
            let total_bytes: usize = serialized.iter().map(|(_, s)| s.len()).sum();
            if total_bytes <= MAX_BILLING_LEDGER_BYTES {
                let mut out = String::with_capacity(total_bytes);
                for (_, line) in serialized {
                    out.push_str(&line);
                }
                return self.files.write(&path, out.as_bytes(), cancel);
            }

            // 按实际序列化字节大小将旧条目滚入归档分片，既保证单片 <= 8 MiB 又零丢弃历史积分。
            serialized.sort_by(|(a, _), (b, _)| {
                a.timestamp
                    .unwrap_or(0)
                    .cmp(&b.timestamp.unwrap_or(0))
                    .then_with(|| a.request_id.cmp(&b.request_id))
            });
            let active_budget = (MAX_BILLING_LEDGER_BYTES * 3) / 4;
            let mut active_bytes = 0usize;
            let mut split_idx = serialized.len();
            while split_idx > 0 {
                let next_len = serialized[split_idx - 1].1.len();
                if active_bytes + next_len > active_budget && split_idx < serialized.len() {
                    break;
                }
                active_bytes += next_len;
                split_idx -= 1;
            }
            let archive_slice = &serialized[..split_idx];
            if !archive_slice.is_empty() {
                let mut shard_buf = String::new();
                let mut shard_seq = 0usize;
                let oldest_ts = archive_slice[0].0.timestamp.unwrap_or(0);
                for (_, line) in archive_slice {
                    if !shard_buf.is_empty()
                        && shard_buf.len() + line.len() > MAX_BILLING_LEDGER_BYTES
                    {
                        let shard_name = format!(
                            "billing-ledger-archive-{oldest_ts:013}-{shard_seq:03}-{}.jsonl",
                            uuid::Uuid::new_v4().simple()
                        );
                        let shard_path = self.files.path(&shard_name);
                        self.files
                            .write(&shard_path, shard_buf.as_bytes(), cancel)?;
                        shard_buf.clear();
                        shard_seq += 1;
                    }
                    shard_buf.push_str(line);
                }
                if !shard_buf.is_empty() {
                    let shard_name = format!(
                        "billing-ledger-archive-{oldest_ts:013}-{shard_seq:03}-{}.jsonl",
                        uuid::Uuid::new_v4().simple()
                    );
                    let shard_path = self.files.path(&shard_name);
                    self.files
                        .write(&shard_path, shard_buf.as_bytes(), cancel)?;
                }
            }
            let mut active_out = String::with_capacity(active_bytes);
            for (_, line) in &serialized[split_idx..] {
                active_out.push_str(line);
            }
            self.files.write(&path, active_out.as_bytes(), cancel)
        })
    }
    fn list(&self) -> Result<Vec<PathBuf>, String> {
        let path = self.files.path("drafts");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let _lease = self
            .files
            .base
            .pin_directory(&self.files.tel_rel.join("drafts"), false)?;
        let mut files = Vec::new();
        for entry in std::fs::read_dir(path).map_err(|_| "遥测草稿目录无法读取。")? {
            let entry = entry.map_err(|_| "遥测草稿条目无法读取。")?;
            if entry.path().extension().is_some_and(|ext| ext == "json") {
                files.push(entry.path());
            }
            if files.len() >= 10_000 {
                break;
            }
        }
        Ok(files)
    }
}
fn crash_value(mut value: Value, last_activity: u64) -> Result<Value, String> {
    if !value["endReason"].as_str().unwrap_or("").is_empty() {
        return Ok(value);
    }
    let started = value["startedAt"]
        .as_str()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.timestamp_millis())
        .filter(|at| *at >= 0)
        .ok_or("遥测草稿起始时间无效。")? as u64;
    let ended = last_activity.max(started);
    if value["recordId"].as_str().is_none_or(str::is_empty) {
        value["recordId"] = json!(uuid::Uuid::new_v4().to_string());
    }
    value["endReason"] = json!("crash");
    value["endedAt"] = json!(local_iso(ended));
    value["durationMs"] = json!(ended - started);
    if value["v"] == "0.2" {
        let revision = value["revision"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(1)
            .filter(|v| *v <= 9_007_199_254_740_991)
            .ok_or("遥测草稿版本超过上限。")?;
        value["revision"] = json!(revision);
        value["final"] = json!(true);
    }
    Ok(value)
}
