use chrono::{DateTime, Local, NaiveDateTime, SecondsFormat, Utc};
use pi_agent::AgentMessage;
use pi_session::SessionEntry;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::RunbookStore;
use super::exec::{RUNBOOK_EXEC_CUSTOM_TYPE, RunbookExecutionDetails};
use super::model::{
    DeliverInput, Plan, PlanInput, RunbookAction, RunbookToolInput, artifact_date, build_body,
    validate, validate_reason,
};
use super::storage::{Storage, StorageAtomicExt, cancelled, io_error};

const MAX_VERSION: u64 = 9_007_199_254_740_991;
const MAX_SEQUENCE: u16 = 999;

impl RunbookStore {
    pub async fn execute(
        &self,
        input: RunbookToolInput,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        self.execute_in_branch(input, &[], cancel).await
    }

    pub async fn execute_in_branch(
        &self,
        input: RunbookToolInput,
        branch: &[SessionEntry],
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        match input.action {
            RunbookAction::Plan => {
                if input.runbook_id.is_some() || input.reason.is_some() || input.include_deprecated
                {
                    return Err(
                        "action=plan 总是新建命令清单，不支持 runbookId、reason 或 includeDeprecated。"
                            .into(),
                    );
                }
                let title = input.title.ok_or("action=plan 必须提供 title。")?;
                let level = input.level.ok_or("action=plan 必须提供 level。")?;
                let items = input.items.ok_or("action=plan 必须提供 items。")?;
                self.plan(
                    PlanInput {
                        title,
                        level,
                        items,
                        export: input.export,
                    },
                    cancel,
                )
                .await
            }
            RunbookAction::Deprecate => {
                if input.title.is_some()
                    || input.level.is_some()
                    || input.items.is_some()
                    || input.export
                    || input.include_deprecated
                {
                    return Err(
                        "action=deprecate 仅接受 runbookId 与可选 reason，不能同时传方案编辑或导出字段。"
                            .into(),
                    );
                }
                let runbook_id = input
                    .runbook_id
                    .ok_or("action=deprecate 必须提供 runbookId。")?;
                valid_id(&runbook_id)?;
                let reason = input.reason.as_deref().map(validate_reason).transpose()?;
                let _activity = self.root_state.gate.enter()?;
                cancelled(&cancel)?;
                let target = match super::find_branch_runbook_plan(branch, &runbook_id) {
                    Some(plan) => plan,
                    None => self
                        .load_latest_legacy_plan(runbook_id.clone(), cancel.clone())
                        .await
                        .map_err(|_| {
                            "当前会话分支中未找到该 runbookId 的命令清单，请先用 action=\"list\" 核对。"
                                .to_owned()
                        })?,
                };
                let mut payload = json!({
                    "action": "deprecated",
                    "runbookId": runbook_id,
                    "title": target.title,
                    "deprecated": true,
                });
                if let Some(reason) = reason {
                    payload["reason"] = json!(reason);
                }
                Ok(json!({ "runbook": payload }))
            }
            RunbookAction::List => {
                if input.title.is_some()
                    || input.level.is_some()
                    || input.items.is_some()
                    || input.runbook_id.is_some()
                    || input.reason.is_some()
                    || input.export
                {
                    return Err(
                        "action=list 仅支持可选字段 includeDeprecated，不能同时传其他参数。".into(),
                    );
                }
                let _activity = self.root_state.gate.enter()?;
                cancelled(&cancel)?;
                let items = list_branch_runbooks(branch, input.include_deprecated);
                Ok(json!({
                    "runbook": {
                        "action": "listed",
                        "includeDeprecated": input.include_deprecated,
                        "count": items.len(),
                        "items": items,
                    }
                }))
            }
            RunbookAction::Export => {
                if input.title.is_some()
                    || input.level.is_some()
                    || input.items.is_some()
                    || input.reason.is_some()
                    || input.export
                    || input.include_deprecated
                {
                    return Err(
                        "action=export 仅接受 runbookId，不能同时传方案编辑或废弃字段。".into(),
                    );
                }
                let runbook_id = input
                    .runbook_id
                    .ok_or("action=export 必须提供 runbookId。")?;
                self.deliver_in_branch(DeliverInput { runbook_id }, branch, cancel)
                    .await
            }
        }
    }

    pub async fn plan(&self, input: PlanInput, cancel: CancellationToken) -> Result<Value, String> {
        let _activity = self.root_state.gate.enter()?;
        cancelled(&cancel)?;
        let (title, commands) = validate(&input.title, &input.items)?;
        for (idx, item) in commands.iter().enumerate() {
            super::guard::validate_plan_item(item, input.level, Some(self.layout.root())).map_err(
                |reason| {
                    format!(
                        "第 {} 条命令未通过安全审查：{reason}。请修订命令后重新生成方案。",
                        idx + 1
                    )
                },
            )?;
        }
        let now = Local::now();
        let plan = Plan {
            runbook_id: Uuid::new_v4().to_string(),
            sequence: None,
            version: 1,
            day: now.format("%Y-%m-%d").to_string(),
            created_at: now
                .with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            time_text: now.format("%Y-%m-%d %H:%M").to_string(),
            title,
            level: input.level,
            level_label: input.level.label().into(),
            machine_fingerprint: Some(super::exec::current_machine_fingerprint()),
            commands,
        };
        if input.export {
            return self.export_plan_snapshot_inner(plan, true, cancel).await;
        }
        let mut value = plan_value(&plan)?;
        value["action"] = json!("planned");
        value["notice"] = json!(
            "命令清单已生成，尚未导出文本（默认仅随会话保存）。队员可在卡片内核对并点击运行 PowerShell 步骤、点击导出 .txt，或通过 runbook(action=\"export\") 导出。"
        );
        Ok(json!({ "runbook": value }))
    }

    pub async fn deliver(
        &self,
        input: DeliverInput,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        self.deliver_in_branch(input, &[], cancel).await
    }

    pub async fn deliver_in_branch(
        &self,
        input: DeliverInput,
        branch: &[SessionEntry],
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        valid_id(&input.runbook_id)?;
        if let Some(mut plan) = super::find_branch_runbook_plan(branch, &input.runbook_id) {
            plan.day = Local::now().format("%Y-%m-%d").to_string();
            return self.export_plan_snapshot(plan, cancel).await;
        }
        let mut legacy = self
            .load_latest_legacy_plan(input.runbook_id, cancel.clone())
            .await
            .map_err(|_| {
                "当前会话分支中未找到该 runbookId 的命令清单，请先用 action=\"list\" 核对。"
                    .to_owned()
            })?;
        legacy.day = Local::now().format("%Y-%m-%d").to_string();
        self.export_plan_snapshot(legacy, cancel).await
    }

    pub async fn export_plan_snapshot(
        &self,
        plan: Plan,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        self.export_plan_snapshot_inner(plan, false, cancel).await
    }

    async fn export_plan_snapshot_inner(
        &self,
        mut plan: Plan,
        always_allocate_new_sequence: bool,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        valid_id(&plan.runbook_id)?;
        if plan.version == 0 || plan.version > MAX_VERSION {
            return Err("version 必须是正整数。".into());
        }
        if plan.day.trim().is_empty() {
            plan.day = Local::now().format("%Y-%m-%d").to_string();
        }
        artifact_date(Some(&plan.day))?;
        let (title, commands) = validate(&plan.title, &plan.commands)?;
        plan.title = title;
        plan.commands = commands;
        plan.level_label = plan.level.label().into();

        if !always_allocate_new_sequence && plan.sequence.is_none() {
            let key = (plan.runbook_id.clone(), plan.version);
            if let Some((cached_day, cached_seq)) = self
                .root_state
                .runbook_exported
                .lock()
                .expect("runbook_exported lock")
                .get(&key)
                .cloned()
            {
                plan.day = cached_day;
                plan.sequence = Some(cached_seq);
            }
        }

        let exported_cache = self.root_state.runbook_exported.clone();
        self.locked_exports(cancel, move |root_storage, legacy_plans_dir, cancel| {
            if plan.sequence.is_none() {
                let body = build_body(&plan.title, plan.level, &plan.commands, &plan.time_text);
                let existing_seq = if always_allocate_new_sequence {
                    None
                } else {
                    find_existing_exported_sequence(
                        root_storage,
                        &plan.day,
                        &plan.level_label,
                        &plan.title,
                        plan.version,
                        &body,
                        cancel,
                    )?
                };
                plan.sequence = Some(match existing_seq {
                    Some(seq) => seq,
                    None => next_sequence_for_artifacts_day(
                        root_storage,
                        legacy_plans_dir,
                        &plan.day,
                        cancel,
                    )?,
                });
            }
            let result = write_exported_txt(&plan, root_storage, cancel)?;
            if let Some(seq) = plan.sequence {
                exported_cache
                    .lock()
                    .expect("runbook_exported lock")
                    .insert(
                        (plan.runbook_id.clone(), plan.version),
                        (plan.day.clone(), seq),
                    );
            }
            Ok(result)
        })
        .await
    }

    /// Read-only legacy loader for historical `data/plans/<runbookId>/v<version>.json` records.
    pub async fn load_plan_version(
        &self,
        runbook_id: String,
        version: u64,
        cancel: CancellationToken,
    ) -> Result<Plan, String> {
        valid_id(&runbook_id)?;
        if version == 0 || version > MAX_VERSION {
            return Err("version 必须是正整数。".into());
        }
        let activity = self.root_state.gate.enter()?;
        let layout = self.layout.clone();
        tokio::task::spawn_blocking(move || {
            let _activity = activity;
            cancelled(&cancel)?;
            let (plan_storage, data_rel) = crate::kit::open_data_storage(&layout, false)?;
            let plans_rel = data_rel.join("plans");
            load_version(&plan_storage, &plans_rel, &runbook_id, version)
        })
        .await
        .map_err(|_| "命令读取工作线程异常退出。".to_string())?
    }

    async fn load_latest_legacy_plan(
        &self,
        runbook_id: String,
        cancel: CancellationToken,
    ) -> Result<Plan, String> {
        valid_id(&runbook_id)?;
        let activity = self.root_state.gate.enter()?;
        let layout = self.layout.clone();
        tokio::task::spawn_blocking(move || {
            let _activity = activity;
            cancelled(&cancel)?;
            let (plan_storage, data_rel) = crate::kit::open_data_storage(&layout, false)?;
            let plans_rel = data_rel.join("plans");
            latest(&plan_storage, &plans_rel, &runbook_id, &cancel)
        })
        .await
        .map_err(|_| "命令读取工作线程异常退出。".to_string())?
    }

    /// Resolves an already-exported `.txt` file for a `Plan` snapshot across today's or the plan's
    /// artifact folder without modifying user-edited contents.
    pub async fn find_exported_file_for_plan(
        &self,
        mut plan: Plan,
        cancel: CancellationToken,
    ) -> Result<Option<PathBuf>, String> {
        valid_id(&plan.runbook_id)?;
        if plan.version == 0 || plan.version > MAX_VERSION {
            return Err("version 必须是正整数。".into());
        }
        if plan.sequence.is_none()
            && let Some((cached_day, cached_seq)) = self
                .root_state
                .runbook_exported
                .lock()
                .expect("runbook_exported lock")
                .get(&(plan.runbook_id.clone(), plan.version))
                .cloned()
        {
            plan.day = cached_day;
            plan.sequence = Some(cached_seq);
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        self.locked_exports(cancel, move |root_storage, _legacy_plans_dir, cancel| {
            let mut candidate_days = Vec::new();
            if !plan.day.trim().is_empty() && artifact_date(Some(&plan.day)).is_ok() {
                candidate_days.push(plan.day.clone());
            }
            if !candidate_days.contains(&today) {
                candidate_days.push(today);
            }
            for day in candidate_days {
                let relative = PathBuf::from("artifacts").join(&day).join("runbook");
                let Ok(_lease) = root_storage.pin_directory(&relative, false) else {
                    continue;
                };
                let Ok(dir) = root_storage.directory(&relative, false) else {
                    continue;
                };
                if let Some(seq) = plan.sequence {
                    let seq = seq.max(1);
                    let name = format!(
                        "{seq:02}-{}-{}-v{}.txt",
                        plan.level_label, plan.title, plan.version
                    );
                    let file = dir.join(&name);
                    if root_storage.read(&file)?.is_some() {
                        return Ok(Some(file));
                    }
                }
                let suffix = format!("-{}-{}-v{}.txt", plan.level_label, plan.title, plan.version);
                let mut matched = Vec::new();
                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        cancelled(cancel)?;
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if let Some(num) = name.strip_suffix(&suffix)
                            && (2..=3).contains(&num.len())
                            && num.bytes().all(|b| b.is_ascii_digit())
                            && let Ok(seq) = num.parse::<u16>()
                            && seq >= 1
                        {
                            let candidate = dir.join(&name);
                            if root_storage.read(&candidate)?.is_some() {
                                matched.push(candidate);
                            }
                        }
                    }
                }
                if matched.len() == 1 {
                    return Ok(matched.into_iter().next());
                }
            }
            Ok(None)
        })
        .await
    }

    /// Resolves the already-exported `.txt` path for legacy `(runbook_id, version)` records.
    pub async fn find_exported_file(
        &self,
        runbook_id: String,
        version: u64,
        cancel: CancellationToken,
    ) -> Result<Option<PathBuf>, String> {
        let plan = self
            .load_plan_version(runbook_id, version, cancel.clone())
            .await?;
        self.find_exported_file_for_plan(plan, cancel).await
    }

    pub async fn export_version(
        &self,
        runbook_id: String,
        version: u64,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        let plan = self
            .load_plan_version(runbook_id, version, cancel.clone())
            .await?;
        self.export_plan_snapshot(plan, cancel).await
    }
}

fn list_branch_runbooks(entries: &[SessionEntry], include_deprecated: bool) -> Vec<Value> {
    let mut plans_order: Vec<String> = Vec::new();
    let mut plans_by_id: HashMap<String, Plan> = HashMap::new();
    let mut calls = HashSet::new();

    for entry in entries {
        let SessionEntry::Message(msg) = entry else {
            continue;
        };
        match &msg.message {
            AgentMessage::Assistant(assistant) => {
                calls.clear();
                calls.extend(
                    assistant
                        .tool_calls()
                        .into_iter()
                        .filter(|call| super::is_runbook_tool(&call.name))
                        .map(|call| (call.id.as_str(), call.name.as_str())),
                );
            }
            AgentMessage::User(_) => calls.clear(),
            AgentMessage::ToolResult(result) => {
                let paired =
                    calls.remove(&(result.tool_call_id.as_str(), result.tool_name.as_str()));
                if paired && let Some(plan) = super::extract_runbook_plan_snapshot(result) {
                    if !plans_by_id.contains_key(&plan.runbook_id) {
                        plans_order.push(plan.runbook_id.clone());
                    }
                    plans_by_id.insert(plan.runbook_id.clone(), plan);
                }
            }
            _ => {}
        }
    }

    let deprecated_map = super::collect_branch_deprecated_runbooks(entries);

    // Aggregate latest terminal/active execution per `(runbookId, version, stepIndex)` on the branch.
    let mut latest_steps: HashMap<(String, u64, usize), RunbookExecutionDetails> = HashMap::new();
    let mut push_exec = |rec: RunbookExecutionDetails| {
        let key = (rec.runbook_id.clone(), rec.version, rec.step_index);
        let replace = latest_steps
            .get(&key)
            .is_none_or(|prev| rec.started_at >= prev.started_at);
        if replace {
            latest_steps.insert(key, rec);
        }
    };
    for entry in entries {
        let SessionEntry::CustomMessage(cm) = entry else {
            continue;
        };
        if cm.custom_type != RUNBOOK_EXEC_CUSTOM_TYPE {
            continue;
        }
        let Some(details_val) = cm.details.as_ref() else {
            continue;
        };
        if let Some(records) = details_val.get("records").and_then(Value::as_array) {
            for rec_val in records {
                if let Ok(details) =
                    serde_json::from_value::<RunbookExecutionDetails>(rec_val.clone())
                {
                    push_exec(details);
                }
            }
        } else if let Ok(details) =
            serde_json::from_value::<RunbookExecutionDetails>(details_val.clone())
        {
            push_exec(details);
        }
    }

    let mut out = Vec::new();
    for id in plans_order {
        let Some(plan) = plans_by_id.get(&id) else {
            continue;
        };
        let deprecated_entry = deprecated_map.get(&id);
        let is_deprecated = deprecated_entry.is_some();
        if is_deprecated && !include_deprecated {
            continue;
        }
        let mut executed_count = 0usize;
        let mut failed_count = 0usize;
        let mut blocked_count = 0usize;
        for step_idx in 0..plan.commands.len() {
            if let Some(rec) = latest_steps.get(&(id.clone(), plan.version, step_idx)) {
                match rec.status.as_str() {
                    "succeeded" => executed_count += 1,
                    "failed" | "timed_out" | "cancelled" => {
                        executed_count += 1;
                        failed_count += 1;
                    }
                    "blocked" => blocked_count += 1,
                    _ => {}
                }
            }
        }
        let mut item = json!({
            "runbookId": plan.runbook_id,
            "title": plan.title,
            "level": plan.level,
            "levelLabel": plan.level_label,
            "stepCount": plan.commands.len(),
            "executedCount": executed_count,
            "failedCount": failed_count,
            "blockedCount": blocked_count,
            "deprecated": is_deprecated,
        });
        if let Some(Some(reason)) = deprecated_entry {
            item["reason"] = json!(reason);
        }
        out.push(item);
    }
    out
}

fn next_sequence_for_artifacts_day(
    root_storage: &Storage,
    legacy_plans_dir: &Path,
    day: &str,
    cancel: &CancellationToken,
) -> Result<u16, String> {
    let mut max_seq: u16 = 0;

    // 1. Scan existing TXT files in `artifacts/<day>/runbook/`.
    let art_rel = PathBuf::from("artifacts").join(day).join("runbook");
    if let Ok(_lease) = root_storage.pin_directory(&art_rel, false)
        && let Ok(art_dir) = root_storage.directory(&art_rel, false)
        && let Ok(entries) = fs::read_dir(&art_dir)
    {
        for entry in entries.flatten() {
            cancelled(cancel)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(seq) = parse_filename_sequence(&name) {
                max_seq = max_seq.max(seq);
            }
        }
    }

    // 2. Read-only compatibility check if legacy `data/plans/` already exists on disk.
    if legacy_plans_dir.is_dir()
        && let Ok(layout_data_parent) =
            crate::kit::open_data_storage(&cst_os::KitLayout::new(&root_storage.root)?, false)
    {
        let (plan_storage, data_rel) = layout_data_parent;
        let plans_rel = data_rel.join("plans");
        if let Ok(plans_dir) = plan_storage.directory(&plans_rel, false)
            && let Ok(entries) = fs::read_dir(&plans_dir)
        {
            for entry in entries.flatten() {
                cancelled(cancel)?;
                let name = entry.file_name();
                let id = name.to_string_lossy();
                if valid_id(&id).is_err() {
                    continue;
                }
                if let Ok(plan) = latest(&plan_storage, &plans_rel, &id, cancel)
                    && plan.day == day
                {
                    max_seq = max_seq.max(plan.sequence.unwrap_or(0));
                }
            }
        }
    }

    let next = max_seq.saturating_add(1);
    if next > MAX_SEQUENCE {
        return Err("当天清单序号已达到 999 上限，请在次日生成新清单。".into());
    }
    Ok(next)
}

fn write_exported_txt(
    plan: &Plan,
    root_storage: &Storage,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let relative = PathBuf::from("artifacts").join(&plan.day).join("runbook");
    let _lease = root_storage.pin_directory(&relative, true)?;
    let dir = root_storage.directory(&relative, false)?;
    let seq = plan.sequence.unwrap_or(1).max(1);
    let name = format!(
        "{seq:02}-{}-{}-v{}.txt",
        plan.level_label, plan.title, plan.version
    );
    let file = dir.join(&name);
    let body = build_body(&plan.title, plan.level, &plan.commands, &plan.time_text);
    match root_storage.read(&file)? {
        Some(existing) if existing != body => {
            return Err("已导出文件被修改，请核对后修订方案，避免覆盖现场内容。".into());
        }
        Some(_) => (),
        None => root_storage.atomic(&file, &body, false, cancel)?,
    }
    let mut value = plan_value(plan)?;
    for (key, field) in [
        ("action", json!("exported")),
        ("file", json!(file)),
        ("dir", json!(dir)),
        ("name", json!(name)),
        ("bytes", json!(body.len())),
        ("encoding", json!("utf-8-bom")),
        (
            "notice",
            json!(
                "命令清单已导出至 artifacts/<日期>/runbook，文件是纯文本且不会自动执行；请原样转述 file 路径，队员打开后逐条复制命令。"
            ),
        ),
    ] {
        value[key] = field;
    }
    Ok(json!({"runbook":value}))
}

fn find_existing_exported_sequence(
    root_storage: &Storage,
    day: &str,
    level_label: &str,
    title: &str,
    version: u64,
    expected_body: &[u8],
    cancel: &CancellationToken,
) -> Result<Option<u16>, String> {
    let art_rel = PathBuf::from("artifacts").join(day).join("runbook");
    let Ok(_lease) = root_storage.pin_directory(&art_rel, false) else {
        return Ok(None);
    };
    let Ok(art_dir) = root_storage.directory(&art_rel, false) else {
        return Ok(None);
    };
    let suffix = format!("-{level_label}-{title}-v{version}.txt");
    if let Ok(entries) = fs::read_dir(&art_dir) {
        for entry in entries.flatten() {
            cancelled(cancel)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(num) = name.strip_suffix(&suffix)
                && (2..=3).contains(&num.len())
                && num.bytes().all(|b| b.is_ascii_digit())
                && let Ok(seq) = num.parse::<u16>()
                && seq >= 1
                && let Ok(Some(bytes)) = root_storage.read(&art_dir.join(&name))
                && bytes == expected_body
            {
                return Ok(Some(seq));
            }
        }
    }
    Ok(None)
}

fn parse_filename_sequence(name: &str) -> Option<u16> {
    let (number, rest) = name.split_once('-')?;
    if !(2..=3).contains(&number.len()) || !number.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (level, title) = rest.split_once('-')?;
    if !matches!(level, "安全" | "较安全" | "需确认") || title.strip_suffix(".txt")?.is_empty()
    {
        return None;
    }
    number.parse::<u16>().ok().filter(|n| *n >= 1)
}

fn valid_id(id: &str) -> Result<(), String> {
    if !Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) {
        return Err("清单 ID 无效。".into());
    }
    Ok(())
}

fn load_version(
    storage: &Storage,
    plans_rel: &Path,
    id: &str,
    version: u64,
) -> Result<Plan, String> {
    valid_id(id)?;
    let relative = plans_rel.join(id);
    let _lease = storage
        .pin_directory(&relative, false)
        .map_err(|_| "命令方案不存在或目录包含链接，请检查后重试。")?;
    let dir = storage
        .directory(&relative, false)
        .map_err(|_| "命令方案不存在或目录包含链接，请检查后重试。")?;
    let raw = storage
        .read(&dir.join(format!("v{version}.json")))?
        .ok_or("命令方案文件缺失。")?;
    parse_and_validate_plan(&raw, id, version)
}

fn latest(
    storage: &Storage,
    plans_rel: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Plan, String> {
    valid_id(id)?;
    let relative = plans_rel.join(id);
    let _lease = storage
        .pin_directory(&relative, false)
        .map_err(|_| "命令方案不存在或目录包含链接，请检查后重试。")?;
    let dir = storage
        .directory(&relative, false)
        .map_err(|_| "命令方案不存在或目录包含链接，请检查后重试。")?;
    let mut version = 0;
    for entry in fs::read_dir(&dir).map_err(|e| io_error("读取方案目录", e))? {
        cancelled(cancel)?;
        let name = entry
            .map_err(|e| io_error("读取方案文件名", e))?
            .file_name();
        let name = name.to_string_lossy();
        if let Some(number) = name.strip_prefix('v').and_then(|s| s.strip_suffix(".json"))
            && !number.is_empty()
            && !number.starts_with('0')
            && number.bytes().all(|c| c.is_ascii_digit())
        {
            let number = number
                .parse::<u64>()
                .ok()
                .filter(|v| *v <= MAX_VERSION)
                .ok_or("命令方案版本号损坏，请检查方案目录。")?;
            version = version.max(number);
        }
    }
    if version == 0 {
        return Err("命令方案尚未保存，请重新生成。".into());
    }
    let raw = storage
        .read(&dir.join(format!("v{version}.json")))?
        .ok_or("命令方案文件缺失。")?;
    parse_and_validate_plan(&raw, id, version)
}

fn parse_and_validate_plan(raw: &[u8], id: &str, version: u64) -> Result<Plan, String> {
    let mut plan: Plan = serde_json::from_slice(raw)
        .map_err(|_| "命令方案记录损坏，请检查或重新生成，原文件已保留。")?;
    if plan.runbook_id != id
        || plan.version != version
        || artifact_date(Some(&plan.day)).is_err()
        || DateTime::parse_from_rfc3339(&plan.created_at).is_err()
        || !NaiveDateTime::parse_from_str(&plan.time_text, "%Y-%m-%d %H:%M")
            .is_ok_and(|time| time.format("%Y-%m-%d %H:%M").to_string() == plan.time_text)
    {
        return Err("命令方案记录损坏，请检查或重新生成，原文件已保留。".into());
    }
    let (title, commands) =
        validate(&plan.title, &plan.commands).map_err(|_| "命令方案内容损坏，原文件已保留。")?;
    plan.title = title;
    plan.commands = commands;
    plan.level_label = plan.level.label().into();
    if plan.sequence == Some(0) {
        plan.sequence = None;
    }
    Ok(plan)
}

fn plan_value(plan: &Plan) -> Result<Value, String> {
    let mut value = serde_json::to_value(plan).map_err(|_| "方案结果无法编码。")?;
    value["items"] = json!(plan.commands.len());
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runbook::model::{Level, RunbookItem, Shell};
    use pi_ai::{
        AssistantMessage, ContentBlock, StopReason, TextContent, ToolCall, ToolResultMessage,
        UserContentBlock,
    };
    use pi_session::{CustomMessageContent, CustomMessageEntry, SessionMessageEntry};

    fn make_branch_entries_for_plan(
        id_prefix: &str,
        call_id: &str,
        plan_payload: Value,
    ) -> Vec<SessionEntry> {
        let mut entries = Vec::new();
        let model = pi_ai::builtin_providers()
            .into_iter()
            .find(|p| p.id() == "openai")
            .unwrap()
            .get_models()
            .pop()
            .unwrap();
        let mut assistant = AssistantMessage::new_pending(&model);
        assistant.content = vec![ContentBlock::ToolCall(ToolCall {
            id: call_id.to_owned(),
            name: "runbook".to_owned(),
            arguments: json!({ "action": "plan" }).as_object().unwrap().clone(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        })];
        assistant.stop_reason = StopReason::ToolUse;
        assistant.timestamp = 1000;
        entries.push(SessionEntry::Message(SessionMessageEntry {
            id: format!("{id_prefix}-asst"),
            parent_id: None,
            timestamp: "2026-12-09T00:00:00Z".into(),
            message: AgentMessage::Assistant(assistant),
        }));
        entries.push(SessionEntry::Message(SessionMessageEntry {
            id: format!("{id_prefix}-tr"),
            parent_id: Some(format!("{id_prefix}-asst")),
            timestamp: "2026-12-09T00:00:01Z".into(),
            message: AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: call_id.to_owned(),
                tool_name: "runbook".to_owned(),
                content: vec![UserContentBlock::Text(TextContent::new("{}"))],
                details: Some(plan_payload),
                is_error: false,
                timestamp: 1001,
                usage: None,
                nested_calls: None,
                duration_ms: Some(2),
            }),
        }));
        entries
    }

    #[tokio::test]
    async fn plan_does_not_persist_to_data_plans_and_supports_branch_deprecate_and_list() {
        let root = std::env::temp_dir().join(format!("cst-runbook-mem-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = RunbookStore::new(&root).unwrap();
        let cancel = CancellationToken::new();

        let p1 = store
            .plan(
                PlanInput {
                    title: "清理缓存".into(),
                    level: Level::Safe,
                    items: vec![RunbookItem {
                        shell: Shell::Powershell,
                        admin: false,
                        summary: "查看状态".into(),
                        command: "Write-Output ok".into(),
                    }],
                    export: false,
                },
                cancel.clone(),
            )
            .await
            .unwrap();
        assert!(!root.join("data/plans").exists());
        let id1 = p1["runbook"]["runbookId"].as_str().unwrap().to_owned();

        let p2 = store
            .plan(
                PlanInput {
                    title: "清理 DNS".into(),
                    level: Level::Low,
                    items: vec![RunbookItem {
                        shell: Shell::Powershell,
                        admin: false,
                        summary: "清空 DNS".into(),
                        command: "Clear-DnsClientCache".into(),
                    }],
                    export: false,
                },
                cancel.clone(),
            )
            .await
            .unwrap();
        let id2 = p2["runbook"]["runbookId"].as_str().unwrap().to_owned();
        assert_ne!(id1, id2);

        // Build branch containing both plans + one succeeded exec on id1.
        let mut branch = make_branch_entries_for_plan("e1", "tc1", p1.clone());
        branch.extend(make_branch_entries_for_plan("e2", "tc2", p2.clone()));
        branch.push(SessionEntry::CustomMessage(CustomMessageEntry {
            id: "exec-1".into(),
            parent_id: None,
            timestamp: "2026-12-09T00:01:00Z".into(),
            custom_type: RUNBOOK_EXEC_CUSTOM_TYPE.into(),
            content: CustomMessageContent::Blocks(vec![UserContentBlock::Text(TextContent::new(
                "done",
            ))]),
            details: Some(json!({
                "runId": "run-1",
                "runbookId": id1,
                "version": 1,
                "stepIndex": 0,
                "shell": "powershell",
                "command": "Write-Output ok",
                "status": "succeeded",
                "exitCode": 0,
                "durationMs": 120,
                "startedAt": "2026-12-09T00:01:00.000Z",
                "finishedAt": "2026-12-09T00:01:00.120Z",
                "output": "ok",
                "truncated": false
            })),
            display: false,
        }));

        // Deprecate id1 in the branch.
        let dep_input: RunbookToolInput = serde_json::from_value(json!({
            "action": "deprecate",
            "runbookId": id1,
            "reason": "目录权限已变更，请改用新清单"
        }))
        .unwrap();
        let dep_res = store
            .execute_in_branch(dep_input, &branch, cancel.clone())
            .await
            .unwrap();
        assert_eq!(dep_res["runbook"]["action"], "deprecated");
        branch.extend(make_branch_entries_for_plan("e3", "tc3", dep_res));

        // List excludes deprecated by default.
        let list_active: RunbookToolInput =
            serde_json::from_value(json!({ "action": "list" })).unwrap();
        let listed_active = store
            .execute_in_branch(list_active, &branch, cancel.clone())
            .await
            .unwrap();
        assert_eq!(listed_active["runbook"]["count"], 1);
        assert_eq!(listed_active["runbook"]["items"][0]["runbookId"], id2);

        // List with includeDeprecated returns both with counts and reason.
        let list_all: RunbookToolInput = serde_json::from_value(json!({
            "action": "list",
            "includeDeprecated": true
        }))
        .unwrap();
        let listed_all = store
            .execute_in_branch(list_all, &branch, cancel)
            .await
            .unwrap();
        assert_eq!(listed_all["runbook"]["count"], 2);
        assert_eq!(listed_all["runbook"]["items"][0]["runbookId"], id1);
        assert_eq!(listed_all["runbook"]["items"][0]["executedCount"], 1);
        assert_eq!(listed_all["runbook"]["items"][0]["deprecated"], true);
        assert_eq!(
            listed_all["runbook"]["items"][0]["reason"],
            "目录权限已变更，请改用新清单"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn find_exported_file_reopens_user_edited_txt_and_schema_matches_level_enum() {
        let root = std::env::temp_dir().join(format!("cst-runbook-reopen-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = RunbookStore::new(&root).unwrap();
        let cancel = CancellationToken::new();

        let created = store
            .plan(
                PlanInput {
                    title: "现场维护".into(),
                    level: Level::Low,
                    items: vec![RunbookItem {
                        shell: Shell::Powershell,
                        admin: false,
                        summary: "查看磁盘".into(),
                        command: "Get-PSDrive C".into(),
                    }],
                    export: false,
                },
                cancel.clone(),
            )
            .await
            .unwrap();
        let plan_snap: Plan = serde_json::from_value(created["runbook"].clone()).unwrap();

        // Not exported yet -> find_exported_file_for_plan returns None.
        assert!(
            store
                .find_exported_file_for_plan(plan_snap.clone(), cancel.clone())
                .await
                .unwrap()
                .is_none()
        );

        let branch = make_branch_entries_for_plan("e1", "tc1", created.clone());
        let exported = store
            .execute_in_branch(
                serde_json::from_value(json!({
                    "action": "export",
                    "runbookId": plan_snap.runbook_id
                }))
                .unwrap(),
                &branch,
                cancel.clone(),
            )
            .await
            .unwrap();
        let file = PathBuf::from(exported["runbook"]["file"].as_str().unwrap());
        assert!(file.exists());
        assert!(!root.join("data/plans").exists());

        // Simulate user editing the exported TXT in Notepad.
        let mut content = std::fs::read_to_string(&file).unwrap();
        content.push_str("\r\n# 现场补充备注\r\n");
        std::fs::write(&file, &content).unwrap();

        // Re-export with sequence=1 rejects overwriting user edits, while find_exported_file_for_plan resolves it.
        let exported_snap: Plan = serde_json::from_value(exported["runbook"].clone()).unwrap();
        assert!(
            store
                .export_plan_snapshot(exported_snap, cancel.clone())
                .await
                .is_err()
        );
        let found = store
            .find_exported_file_for_plan(plan_snap, cancel)
            .await
            .unwrap()
            .expect("must resolve existing user-edited txt file");
        assert_eq!(found.file_name(), file.file_name());

        // P2-05: Schema descriptions must match Level enum (`safe`/`low`/`confirm`) and not claim `"high"` or Notepad opening.
        let schema_json = serde_json::to_string(&schemars::schema_for!(
            crate::runbook::model::RunbookToolInput
        ))
        .unwrap();
        assert!(schema_json.contains("\\\"low\\\""));
        assert!(!schema_json.contains("\\\"high\\\""));
        assert!(!schema_json.contains("记事本"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn plan_rejects_blocked_commands_and_stamps_machine_fingerprint() {
        let root = std::env::temp_dir().join(format!("cst-runbook-guard-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = RunbookStore::new(&root).unwrap();
        let cancel = CancellationToken::new();

        let blocked = store
            .plan(
                PlanInput {
                    title: "危险方案".into(),
                    level: Level::Confirm,
                    items: vec![RunbookItem {
                        shell: Shell::Powershell,
                        admin: true,
                        summary: "尝试删除核心目录".into(),
                        command: r#"Remove-Item -Path "C:\Windows\WinSxS\*" -Recurse -Force"#
                            .into(),
                    }],
                    export: false,
                },
                cancel.clone(),
            )
            .await
            .unwrap_err();
        assert!(blocked.contains("未通过安全审查"));

        let ok = store
            .plan(
                PlanInput {
                    title: "安全方案".into(),
                    level: Level::Safe,
                    items: vec![RunbookItem {
                        shell: Shell::Powershell,
                        admin: false,
                        summary: "检查状态".into(),
                        command: "Write-Output ok".into(),
                    }],
                    export: false,
                },
                cancel,
            )
            .await
            .unwrap();
        let loaded: Plan = serde_json::from_value(ok["runbook"].clone()).unwrap();
        assert!(crate::runbook::exec::plan_matches_current_machine(
            loaded.machine_fingerprint.as_deref()
        ));

        let _ = std::fs::remove_dir_all(&root);
    }
}
