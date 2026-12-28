use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_ai::{BoxFuture, Credential, CredentialStore};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::{AuthRuntime, oa::OaClient};

const MAX_SAFE: u64 = 9_007_199_254_740_991;
pub const BILLING_LEDGER_FILE: &str = "billing-ledger.jsonl";
pub const MAX_BILLING_LEDGER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub quota_points: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<u64>,
    /// 仅保存在本地草稿与台账中的来源标记，永不进入远端上传 JSON（R2-P1-03）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub model_authoritative: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub timestamp_authoritative: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 本地持久化的 CSTOA 请求级扣点索引条目（仅用于本机上下文洞察聚合，不随遥测上报）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingLedgerEntry {
    pub session_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_points: Option<u64>,
    /// 是否来自真实 HTTP 请求头路由模型（高于回合末回填或占位名，R2-P1-03）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub model_authoritative: bool,
    /// 是否来自真实 HTTP 请求发送时间戳（高于草稿 `lastTurnEndedAt` 回退，防止跨日移账，R2-P1-03）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub timestamp_authoritative: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BillingSummary {
    pub requests: usize,
    pub settled_requests: usize,
    pub quota_points: Option<u64>,
}
/// Only aggregate totals leave this object; request IDs belong exclusively to local drafts.
#[derive(Clone, Default)]
pub struct Billing(Arc<Mutex<Vec<BillingRequest>>>);
impl Billing {
    pub fn restore(requests: Vec<BillingRequest>) -> Self {
        Self(Arc::new(Mutex::new(requests)))
    }
    pub fn start(&self) -> usize {
        self.start_with_meta(None, None)
    }
    pub fn start_with_meta(&self, model: Option<&str>, timestamp: Option<u64>) -> usize {
        let clean_model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        let model_authoritative = clean_model
            .as_deref()
            .is_some_and(|m| !is_placeholder_model_name(m));
        let clean_ts = timestamp.filter(|ts| *ts > 0);
        let timestamp_authoritative = clean_ts.is_some();
        self.start_with_provenance(
            clean_model.as_deref(),
            model_authoritative,
            clean_ts,
            timestamp_authoritative,
        )
    }
    pub fn start_with_provenance(
        &self,
        model: Option<&str>,
        model_authoritative: bool,
        timestamp: Option<u64>,
        timestamp_authoritative: bool,
    ) -> usize {
        let clean_model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        let clean_ts = timestamp.filter(|ts| *ts > 0);
        let mut requests = self.0.lock().expect("billing");
        requests.push(BillingRequest {
            request_id: None,
            quota_points: None,
            model_authoritative: model_authoritative
                && clean_model
                    .as_deref()
                    .is_some_and(|m| !is_placeholder_model_name(m)),
            model: clean_model,
            timestamp_authoritative: timestamp_authoritative && clean_ts.is_some(),
            timestamp: clean_ts,
        });
        requests.len() - 1
    }
    pub fn set_model_if_missing_or_virtual(&self, index: usize, model: Option<&str>) {
        let normalized = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        if let Some(model) = normalized
            && let Some(request) = self.0.lock().expect("billing").get_mut(index)
        {
            let should_replace = match request.model.as_deref() {
                None => true,
                Some(cur) => is_placeholder_model_name(cur),
            };
            if should_replace {
                request.model = Some(model);
                // 回合末回填模型保持低优先级，不与真实请求头路由模型平级竞争（R2-P1-03）。
                request.model_authoritative = false;
            }
        }
    }
    pub fn set_model(&self, index: usize, model: Option<&str>) {
        let normalized = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        if let Some(model) = normalized
            && let Some(request) = self.0.lock().expect("billing").get_mut(index)
        {
            request.model = Some(model);
        }
    }
    pub fn finish(&self, index: usize, id: Option<&str>) {
        let id = id.filter(|id| {
            !id.is_empty() && id.len() <= 256 && id.bytes().all(|c| c.is_ascii_graphic())
        });
        if let Some(request) = self.0.lock().expect("billing").get_mut(index) {
            request.request_id = id.map(str::to_owned);
        }
    }
    pub fn snapshot(&self) -> Vec<BillingRequest> {
        let mut seen = BTreeSet::new();
        self.0
            .lock()
            .expect("billing")
            .iter()
            .filter(|item| {
                item.request_id
                    .as_ref()
                    .is_none_or(|id| seen.insert(id.clone()))
            })
            .cloned()
            .collect()
    }
    pub fn summary(&self) -> Option<BillingSummary> {
        let items = self.snapshot();
        if items.is_empty() {
            return None;
        }
        let settled: Vec<_> = items.iter().filter_map(|item| item.quota_points).collect();
        let sum = settled.iter().try_fold(0u64, |sum, item| {
            sum.checked_add(*item).filter(|v| *v <= MAX_SAFE)
        });
        Some(BillingSummary {
            requests: items.len(),
            settled_requests: settled.len(),
            quota_points: if settled.is_empty() { None } else { sum },
        })
    }
    /// One 4.5s deadline covers every batch, including credential reads. Failure remains unknown.
    pub async fn settle(
        &self,
        lookup: &dyn BillingLookup,
        cancel: CancellationToken,
        budget: Duration,
    ) {
        let ids: Vec<_> = self
            .snapshot()
            .into_iter()
            .filter(|item| item.quota_points.is_none())
            .filter_map(|item| item.request_id)
            .collect();
        let child = cancel.child_token();
        let _cancel_on_drop = child.clone().drop_guard();
        let work = async {
            for batch in ids.chunks(50) {
                if child.is_cancelled() {
                    break;
                }
                let result = tokio::time::timeout(
                    Duration::from_secs(2),
                    lookup.lookup(batch, child.clone()),
                )
                .await;
                let Ok(Ok(values)) = result else { continue };
                let mut requests = self.0.lock().expect("billing");
                for item in requests.iter_mut() {
                    if let Some(value) = item
                        .request_id
                        .as_ref()
                        .filter(|id| batch.contains(id))
                        .and_then(|id| values.get(id))
                        .copied()
                        .flatten()
                        .filter(|v| *v <= MAX_SAFE)
                    {
                        item.quota_points = Some(value);
                    }
                }
            }
        };
        tokio::select! { biased; _=cancel.cancelled()=>(), _=tokio::time::timeout(budget.min(Duration::from_millis(4500)),work)=>() }
    }
}
pub trait BillingLookup: Send + Sync {
    fn lookup<'a>(
        &'a self,
        ids: &'a [String],
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<BTreeMap<String, Option<u64>>, String>>;
}
/// Read-only credentials: no token refresh, no shell resolution, no credential writes.
pub struct OaBilling {
    credentials: Arc<dyn CredentialStore>,
    client: OaClient,
}
impl OaBilling {
    pub fn from_auth(auth: &AuthRuntime) -> Self {
        Self {
            credentials: Arc::new(auth.runtime().credentials().clone()),
            client: auth.catalog.client.clone(),
        }
    }
    fn token(&self) -> Option<String> {
        match self.credentials.inspect("cstoa")?.credential {
            Credential::ApiKey(c) => c.key.filter(|key| !key.is_empty()),
            Credential::OAuth(c) if c.expires > self.client.clock.now() => Some(c.access),
            _ => None,
        }
    }
}
impl BillingLookup for OaBilling {
    fn lookup<'a>(
        &'a self,
        ids: &'a [String],
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<BTreeMap<String, Option<u64>>, String>> {
        Box::pin(async move {
            if ids.len() > 50 {
                return Err("账单查询每批最多 50 项。".into());
            }
            let Some(token) = self.token() else {
                return Ok(BTreeMap::new());
            };
            let (status, value) = self
                .client
                .request(
                    "/api/agent/llm/billing",
                    Some(json!({"requestIds":ids})),
                    Some(&token),
                    cancel,
                    2,
                )
                .await?;
            if self.token().as_deref() != Some(&token) {
                return Ok(BTreeMap::new());
            }
            if !(200..300).contains(&status)
                || value.get("result") != Some(&Value::Bool(true))
                || value.pointer("/data/unit").and_then(Value::as_str) != Some("quota_point")
            {
                return Ok(BTreeMap::new());
            }
            let mut out = BTreeMap::new();
            let mut seen = BTreeSet::new();
            for item in value
                .pointer("/data/requests")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = item
                    .get("requestId")
                    .and_then(Value::as_str)
                    .filter(|id| ids.iter().any(|allowed| allowed == id))
                else {
                    continue;
                };
                // Duplicate response rows are ambiguous; do not confirm either value.
                if !seen.insert(id.to_owned()) {
                    out.remove(id);
                    continue;
                }
                match item.get("quotaPoints") {
                    Some(Value::Null) => {
                        out.insert(id.to_owned(), None);
                    }
                    Some(value) if value.as_u64().is_some_and(|v| v <= MAX_SAFE) => {
                        out.insert(id.to_owned(), value.as_u64());
                    }
                    _ => (),
                }
            }
            Ok(out)
        })
    }
}

fn is_placeholder_model_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("cstoa")
        || trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.to_ascii_lowercase().starts_with("virtual:")
}

fn model_priority(model: Option<&str>, authoritative: bool) -> u8 {
    match model.map(str::trim).filter(|m| !m.is_empty()) {
        None => 0,
        Some(m) if is_placeholder_model_name(m) => 1,
        Some(_) if authoritative => 3,
        Some(_) => 2,
    }
}

pub(crate) fn merge_ledger_entry(
    map: &mut BTreeMap<String, BillingLedgerEntry>,
    mut entry: BillingLedgerEntry,
) -> bool {
    if entry.request_id.is_empty() {
        return false;
    }
    entry.model = entry
        .model
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty());
    if entry.model.is_none() {
        entry.model_authoritative = false;
    }
    entry.timestamp = entry.timestamp.filter(|ts| *ts > 0);
    if entry.timestamp.is_none() {
        entry.timestamp_authoritative = false;
    }
    if let Some(existing) = map.get_mut(&entry.request_id) {
        let mut changed = false;
        if existing.session_id.is_empty() && !entry.session_id.is_empty() {
            existing.session_id = entry.session_id;
            changed = true;
        }
        if let Some(new_pts) = entry.quota_points
            && (existing.quota_points.is_none()
                || (existing.quota_points == Some(0) && new_pts > 0))
        {
            existing.quota_points = Some(new_pts);
            changed = true;
        }
        if let Some(new_model) = entry.model {
            let cur_prio = model_priority(existing.model.as_deref(), existing.model_authoritative);
            let new_prio = model_priority(Some(&new_model), entry.model_authoritative);
            let replace_model = if new_prio != cur_prio {
                new_prio > cur_prio
            } else {
                // 同优先级下采用稳定字典序，确保交换合并顺序结果一致（R2-P1-03）。
                existing
                    .model
                    .as_deref()
                    .is_none_or(|cur| new_model.as_str() < cur)
            };
            if replace_model
                && (existing.model.as_deref() != Some(new_model.as_str())
                    || existing.model_authoritative != entry.model_authoritative)
            {
                existing.model = Some(new_model);
                existing.model_authoritative = entry.model_authoritative;
                changed = true;
            }
        }
        if let Some(new_ts) = entry.timestamp {
            let cur_ts = existing.timestamp.filter(|ts| *ts > 0);
            let replace_ts = match cur_ts {
                None => true,
                Some(cur) => match (
                    entry.timestamp_authoritative,
                    existing.timestamp_authoritative,
                ) {
                    // 真实请求时间始终优先于回退时间，即使回退时间更早也不得跨日覆盖（R2-P1-03）。
                    (true, false) => true,
                    (false, true) => false,
                    _ => new_ts < cur,
                },
            };
            if replace_ts
                && (existing.timestamp != Some(new_ts)
                    || existing.timestamp_authoritative != entry.timestamp_authoritative)
            {
                existing.timestamp = Some(new_ts);
                existing.timestamp_authoritative = entry.timestamp_authoritative;
                changed = true;
            }
        }
        return changed;
    }
    map.insert(entry.request_id.clone(), entry);
    true
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LedgerScanResult {
    pub non_empty: bool,
    pub saw_corrupt: bool,
    /// 文件总扫描量超过安全上限而未读至 EOF；此时写方禁止用部分结果覆盖原文件（R2-P1-04）。
    pub truncated_scan: bool,
}

/// 分块有界流式解析台账文件：单行内存严格封顶 64 KiB，区分「未扫完截断」与「单行损坏」（R2-P1-04）。
pub(crate) fn parse_ledger_reader_lossy<R: BufRead>(
    mut reader: R,
    out: &mut BTreeMap<String, BillingLedgerEntry>,
) -> Result<LedgerScanResult, String> {
    const MAX_LINE_BYTES: usize = 64 * 1024;
    const MAX_TOTAL_SCAN_BYTES: usize = 128 * 1024 * 1024;
    let mut line_buf: Vec<u8> = Vec::with_capacity(512);
    let mut line_oversize = false;
    let mut result = LedgerScanResult::default();
    let mut total_scanned = 0usize;

    let mut flush_line = |buf: &mut Vec<u8>, oversize: &mut bool, res: &mut LedgerScanResult| {
        if *oversize {
            res.saw_corrupt = true;
            buf.clear();
            *oversize = false;
            return;
        }
        let trimmed = buf.strip_suffix(b"\r").unwrap_or(buf.as_slice());
        if !trimmed.iter().all(|b| b.is_ascii_whitespace()) {
            match std::str::from_utf8(trimmed) {
                Ok(text) => match serde_json::from_str::<BillingLedgerEntry>(text.trim()) {
                    Ok(entry) if !entry.request_id.is_empty() => {
                        merge_ledger_entry(out, entry);
                    }
                    _ => res.saw_corrupt = true,
                },
                Err(_) => res.saw_corrupt = true,
            }
        }
        buf.clear();
    };

    loop {
        let chunk = reader
            .fill_buf()
            .map_err(|_| "遥测台账读取失败。".to_owned())?;
        if chunk.is_empty() {
            if !line_buf.is_empty() || line_oversize {
                flush_line(&mut line_buf, &mut line_oversize, &mut result);
            }
            break;
        }
        result.non_empty = true;
        let remaining_budget = MAX_TOTAL_SCAN_BYTES.saturating_sub(total_scanned);
        if remaining_budget == 0 {
            result.truncated_scan = true;
            break;
        }
        let take_len = chunk.len().min(remaining_budget);
        let hit_budget = take_len < chunk.len();
        let slice = &chunk[..take_len];
        let mut pos = 0usize;
        while pos < slice.len() {
            if let Some(rel_nl) = slice[pos..].iter().position(|&b| b == b'\n') {
                let seg = &slice[pos..pos + rel_nl];
                if !line_oversize {
                    if line_buf.len().saturating_add(seg.len()) > MAX_LINE_BYTES {
                        line_oversize = true;
                        line_buf.clear();
                    } else {
                        line_buf.extend_from_slice(seg);
                    }
                }
                flush_line(&mut line_buf, &mut line_oversize, &mut result);
                pos += rel_nl + 1;
            } else {
                let seg = &slice[pos..];
                if !line_oversize {
                    if line_buf.len().saturating_add(seg.len()) > MAX_LINE_BYTES {
                        line_oversize = true;
                        line_buf.clear();
                    } else {
                        line_buf.extend_from_slice(seg);
                    }
                }
                pos = slice.len();
            }
        }
        total_scanned = total_scanned.saturating_add(take_len);
        reader.consume(take_len);
        if hit_budget {
            result.truncated_scan = true;
            break;
        }
    }
    Ok(result)
}

fn read_bounded_file(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    let mut limited = file.take((limit as u64).saturating_add(1));
    if limited.read_to_end(&mut buf).is_err() {
        return None;
    }
    if buf.len() > limit {
        buf.truncate(limit);
    }
    Some(buf)
}

fn collect_file_fingerprints(
    dir: &Path,
    predicate: impl Fn(&str) -> bool,
) -> Vec<(std::path::PathBuf, u64, u128)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut list: Vec<(std::path::PathBuf, u64, u128)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(&predicate)
        })
        .map(|p| {
            let (len, mtime) = fs::metadata(&p)
                .map(|m| {
                    let ns = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_nanos());
                    (m.len(), ns)
                })
                .unwrap_or((0, 0));
            (p, len, mtime)
        })
        .collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

type FileMetaFingerprint = (std::path::PathBuf, u64, u128);
type TelemetrySnapshotFingerprint = (Vec<FileMetaFingerprint>, Vec<FileMetaFingerprint>);

fn telemetry_snapshot_fingerprint(tel_dir: &Path) -> TelemetrySnapshotFingerprint {
    let ledgers = collect_file_fingerprints(tel_dir, |n| {
        n.starts_with("billing-ledger") && n.ends_with(".jsonl")
    });
    let drafts = collect_file_fingerprints(&tel_dir.join("drafts"), |n| n.ends_with(".json"));
    (ledgers, drafts)
}

fn read_snapshot_once_cancellable(
    ledgers: &[FileMetaFingerprint],
    drafts: &[FileMetaFingerprint],
    cancel: &CancellationToken,
) -> Option<BTreeMap<String, BillingLedgerEntry>> {
    const MAX_DRAFT_BYTES: usize = 4 * 1024 * 1024;
    let mut merged: BTreeMap<String, BillingLedgerEntry> = BTreeMap::new();
    for (ledger_path, _, _) in ledgers {
        if cancel.is_cancelled() {
            return None;
        }
        if let Ok(file) = File::open(ledger_path) {
            let _ = parse_ledger_reader_lossy(BufReader::new(file), &mut merged);
        }
    }
    for (path, _, _) in drafts {
        if cancel.is_cancelled() {
            return None;
        }
        let Some(raw) = read_bounded_file(path, MAX_DRAFT_BYTES) else {
            continue;
        };
        let Ok(draft) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        let session_id = draft
            .pointer("/record/sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let fallback_ts = draft.get("lastTurnEndedAt").and_then(Value::as_u64);
        let Some(requests) = draft
            .get("cstoaRequests")
            .and_then(|raw| serde_json::from_value::<Vec<BillingRequest>>(raw.clone()).ok())
        else {
            continue;
        };
        for req in requests {
            let Some(request_id) = req.request_id.filter(|id| !id.is_empty()) else {
                continue;
            };
            let model_authoritative = req.model_authoritative
                && req
                    .model
                    .as_deref()
                    .is_some_and(|m| !is_placeholder_model_name(m));
            let timestamp_authoritative =
                req.timestamp_authoritative && req.timestamp.is_some_and(|ts| ts > 0);
            merge_ledger_entry(
                &mut merged,
                BillingLedgerEntry {
                    session_id: session_id.clone(),
                    request_id,
                    model: req.model,
                    timestamp: req.timestamp.filter(|ts| *ts > 0).or(fallback_ts),
                    quota_points: req.quota_points,
                    model_authoritative,
                    timestamp_authoritative,
                },
            );
        }
    }
    Some(merged)
}

/// 读取 `data/telemetry/billing-ledger*.jsonl` 与未封存 `drafts/*.json` 中的 CSTOA 请求扣点记录，按 `request_id` 去重合并。
/// 支持传入 `CancellationToken` 在文件遍历、重试和等待文件锁期间及时中止（M3-P2-03）。
pub fn read_billing_ledger_cancellable(
    data_dir: &Path,
    cancel: &CancellationToken,
) -> Option<Vec<BillingLedgerEntry>> {
    if cancel.is_cancelled() {
        return None;
    }
    let tel_dir = data_dir.join("telemetry");
    let mut merged: BTreeMap<String, BillingLedgerEntry> = BTreeMap::new();
    let mut stable = false;

    for _attempt in 0..4 {
        if cancel.is_cancelled() {
            return None;
        }
        let before = telemetry_snapshot_fingerprint(&tel_dir);
        let pass_merged = read_snapshot_once_cancellable(&before.0, &before.1, cancel)?;
        if cancel.is_cancelled() {
            return None;
        }
        let after = telemetry_snapshot_fingerprint(&tel_dir);
        merged = pass_merged;
        if before == after {
            stable = true;
            break;
        }
    }

    if !stable
        && !cancel.is_cancelled()
        && let Some(kit_root) = data_dir.parent()
        && let Ok(owner) = super::owner::Owner::global()
    {
        let ledger_path = tel_dir.join(BILLING_LEDGER_FILE);
        if let Ok(_lock) =
            super::file_lock::FileLock::acquire(kit_root, &ledger_path, &owner.proof(), cancel)
        {
            if cancel.is_cancelled() {
                return None;
            }
            let snap = telemetry_snapshot_fingerprint(&tel_dir);
            merged = read_snapshot_once_cancellable(&snap.0, &snap.1, cancel)?;
        } else if cancel.is_cancelled() {
            return None;
        }
    }

    if cancel.is_cancelled() {
        return None;
    }
    Some(merged.into_values().collect())
}

/// 读取 `data/telemetry/billing-ledger*.jsonl` 与未封存 `drafts/*.json` 中的 CSTOA 请求扣点记录，按 `request_id` 去重合并。
/// 将台账与草稿纳入同一次快照指纹校验；若多次并发轮转/迁账仍不稳定，则在事务锁下重取一次确保零漏计（R2-P1-04）。
pub fn read_billing_ledger(data_dir: &Path) -> Vec<BillingLedgerEntry> {
    let cancel = CancellationToken::new();
    read_billing_ledger_cancellable(data_dir, &cancel).unwrap_or_default()
}
