use chrono::{Local, SecondsFormat, Utc};
use pi_session::SessionEntry;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::exec::{RUNBOOK_EXEC_CUSTOM_TYPE, RunbookExecutionDetails};
use super::model::{
    DeliverInput, Plan, PlanInput, RunbookAction, RunbookToolInput, artifact_date, build_body,
    validate, validate_reason,
};
use super::storage::{Storage, StorageAtomicExt, cancelled};
use super::{
    DirectoryLock, RunbookStore, extract_runbook_plan_ref, extract_runbook_plan_snapshot,
    paired_runbook_results,
};

const MAX_VERSION: u64 = 9_007_199_254_740_991;
const MAX_SEQUENCE: u16 = 999;

fn resolve_branch_plan(branch: &[SessionEntry], runbook_id: &str) -> Result<Plan, String> {
    valid_id(runbook_id)?;
    let result = branch_plan_results(branch)
        .filter(|candidate| {
            extract_runbook_plan_ref(candidate).is_some_and(|(id, _)| id == runbook_id)
        })
        .last()
        .ok_or("当前会话分支中未找到该 runbookId 的命令清单，请先用 action=\"list\" 核对。")?;
    extract_runbook_plan_snapshot(result)
        .ok_or_else(|| "命令方案快照缺失或损坏，请重新生成。".to_owned())
}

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
                if input.runbook_id.is_some()
                    || input.reason.is_some()
                    || input.include_deprecated.is_some()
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
                        export: input.export.unwrap_or_default(),
                    },
                    cancel,
                )
                .await
            }
            RunbookAction::Deprecate => {
                if input.title.is_some()
                    || input.level.is_some()
                    || input.items.is_some()
                    || input.export.is_some()
                    || input.include_deprecated.is_some()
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
                let target = resolve_branch_plan(branch, &runbook_id)?;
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
                    || input.export.is_some()
                {
                    return Err(
                        "action=list 仅支持可选字段 includeDeprecated，不能同时传其他参数。".into(),
                    );
                }
                let _activity = self.root_state.gate.enter()?;
                cancelled(&cancel)?;
                let mut plans = Vec::new();
                for result in branch_plan_results(branch) {
                    cancelled(&cancel)?;
                    if let Some(plan) = extract_runbook_plan_snapshot(result) {
                        plans.push(plan);
                    }
                }
                let include_deprecated = input.include_deprecated.unwrap_or_default();
                let items = list_branch_runbooks(branch, plans, include_deprecated);
                Ok(json!({
                    "runbook": {
                        "action": "listed",
                        "includeDeprecated": include_deprecated,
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
                    || input.export.is_some()
                    || input.include_deprecated.is_some()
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
            super::guard::validate_plan_item(item, input.level, Some(&self.storage.root)).map_err(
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
            engine: Some(super::model::BUNDLED_PWSH7_ENGINE.to_owned()),
            commands,
        };
        if input.export {
            return self.export_plan_snapshot(plan, cancel).await;
        }
        let mut value = plan_value(&plan)?;
        value["action"] = json!("planned");
        value["notice"] = if super::exec::runbook_exec_available_for_root(&self.storage.root) {
            json!(
                "命令清单已生成（内置 PowerShell 7），尚未导出文本（默认仅随会话保存）。队员可在桌面或网页卡片内核对并直接点击运行步骤，确需手动调试时请打开内置 PowerShell 终端。"
            )
        } else if cst_os::runbook_exec_opt_out() {
            json!(
                "命令清单已生成，尚未导出文本（默认仅随会话保存）。当前已通过配置禁用卡片运行，队员可打开内置 PowerShell 终端或点击导出 .txt。"
            )
        } else {
            json!(
                "命令清单已生成，尚未导出文本（默认仅随会话保存）。当前内置 PowerShell 7 运行时不可用，暂禁用卡片运行，请核对程序区完整性或点击导出 .txt。"
            )
        };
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
        let plan = resolve_branch_plan(branch, &input.runbook_id)?;
        if let Some(reason) =
            super::collect_branch_deprecated_runbooks(branch).get(&plan.runbook_id)
        {
            return Err(match reason {
                Some(r) if !r.trim().is_empty() => {
                    format!("该命令清单已废弃（{r}），不可再导出。")
                }
                _ => "该命令清单已废弃，仅支持查看和复制，不可再导出。".to_owned(),
            });
        }
        self.export_plan_today(plan, cancel).await
    }

    pub async fn export_plan_today(
        &self,
        mut plan: Plan,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        let today = artifact_date(None)?;
        if plan.day != today {
            plan.day = today;
            plan.sequence = None;
        }
        self.export_plan_snapshot(plan, cancel).await
    }

    pub async fn export_plan_snapshot(
        &self,
        mut plan: Plan,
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

        let exported_cache = self.root_state.runbook_exported.clone();
        self.locked_exports(cancel, move |root_storage, cancel| {
            let relative = artifact_directory(&plan.day);
            let _lease = root_storage.pin_directory(&relative, true)?;
            let dir = root_storage.directory(&relative, false)?;
            let _directory_lock = DirectoryLock::acquire(&dir)?;
            let key = (plan.runbook_id.clone(), plan.version, plan.day.clone());
            if plan.sequence.is_none() {
                plan.sequence = exported_cache
                    .lock()
                    .expect("runbook_exported lock")
                    .get(&key)
                    .copied();
            }
            if plan.sequence.is_none() {
                plan.sequence = Some(
                    match find_existing_exported_sequence(root_storage, &dir, &plan, cancel)? {
                        Some(seq) => seq,
                        None => next_sequence_for_artifacts_day(root_storage, &plan.day, cancel)?,
                    },
                );
            }
            let result = write_exported_txt(&plan, root_storage, &dir, cancel)?;
            if let Some(seq) = plan.sequence {
                exported_cache
                    .lock()
                    .expect("runbook_exported lock")
                    .insert(key, seq);
            }
            Ok(result)
        })
        .await
    }

    /// Resolves an already-exported `.txt` without modifying user-edited contents.
    pub async fn find_exported_file_for_plan(
        &self,
        mut plan: Plan,
        cancel: CancellationToken,
    ) -> Result<Option<PathBuf>, String> {
        valid_id(&plan.runbook_id)?;
        if plan.version == 0 || plan.version > MAX_VERSION {
            return Err("version 必须是正整数。".into());
        }
        (plan.title, plan.commands) = validate(&plan.title, &plan.commands)?;
        plan.level_label = plan.level.label().into();
        let cache = self.root_state.runbook_exported.clone();
        self.locked_exports(cancel, move |root_storage, cancel| {
            let today = artifact_date(None)?;
            let mut candidate_days = vec![today];
            if artifact_date(Some(&plan.day)).is_ok() {
                candidate_days.push(plan.day.clone());
            }
            if let Ok(artifacts) = root_storage.directory(Path::new("artifacts"), false)
                && let Ok(entries) = fs::read_dir(artifacts)
            {
                for entry in entries.flatten() {
                    cancelled(cancel)?;
                    if let Some(name) = entry.file_name().to_str()
                        && let Ok(day) = artifact_date(Some(name))
                    {
                        candidate_days.push(day);
                    }
                }
            }
            candidate_days.sort_unstable_by(|a, b| b.cmp(a));
            candidate_days.dedup();
            for day in candidate_days {
                cancelled(cancel)?;
                let relative = artifact_directory(&day);
                let Ok(_lease) = root_storage.pin_directory(&relative, false) else {
                    continue;
                };
                let Ok(dir) = root_storage.directory(&relative, false) else {
                    continue;
                };
                let known_seq = (day == plan.day)
                    .then_some(plan.sequence)
                    .flatten()
                    .or_else(|| {
                        cache
                            .lock()
                            .expect("runbook_exported lock")
                            .get(&(plan.runbook_id.clone(), plan.version, day))
                            .copied()
                    });
                if let Some(seq) = known_seq {
                    let candidate = dir.join(export_name(&plan, seq));
                    if root_storage.read(&candidate)?.is_some() {
                        return Ok(Some(candidate));
                    }
                }
                if let Some(seq) =
                    find_existing_exported_sequence(root_storage, &dir, &plan, cancel)?
                {
                    return Ok(Some(dir.join(export_name(&plan, seq))));
                }
            }
            Ok(None)
        })
        .await
    }
}

fn branch_plan_results(
    entries: &[SessionEntry],
) -> impl Iterator<Item = &pi_ai::ToolResultMessage> {
    paired_runbook_results(entries)
        .filter(|(call, _)| super::is_branch_runbook_reference(call))
        .map(|(_, result)| result)
}

fn artifact_directory(day: &str) -> PathBuf {
    PathBuf::from("artifacts").join(day).join("runbook")
}

fn list_branch_runbooks(
    entries: &[SessionEntry],
    plans: Vec<Plan>,
    include_deprecated: bool,
) -> Vec<Value> {
    let mut plans_order: Vec<String> = Vec::new();
    let mut plans_by_id: HashMap<String, Plan> = HashMap::new();
    for plan in plans {
        if !plans_by_id.contains_key(&plan.runbook_id) {
            plans_order.push(plan.runbook_id.clone());
        }
        plans_by_id.insert(plan.runbook_id.clone(), plan);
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
    day: &str,
    cancel: &CancellationToken,
) -> Result<u16, String> {
    let mut max_seq: u16 = 0;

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

    let next = max_seq.saturating_add(1);
    if next > MAX_SEQUENCE {
        return Err("当天清单序号已达到 999 上限，请在次日生成新清单。".into());
    }
    Ok(next)
}

fn export_name(plan: &Plan, sequence: u16) -> String {
    format!(
        "{sequence:02}-{}-{}-v{}.txt",
        plan.level_label, plan.title, plan.version
    )
}

fn export_marker(plan: &Plan) -> String {
    format!("清单 ID：{}\r\n", plan.runbook_id)
}

fn write_exported_txt(
    plan: &Plan,
    root_storage: &Storage,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    cancelled(cancel)?;
    let seq = plan
        .sequence
        .filter(|seq| (1..=MAX_SEQUENCE).contains(seq))
        .ok_or("命令清单序号无效。")?;
    let name = export_name(plan, seq);
    let file = dir.join(&name);
    let mut body = build_body(&plan.title, plan.level, &plan.commands, &plan.time_text);
    let insert_at = body
        .windows(2)
        .position(|pair| pair == b"\r\n")
        .map_or(body.len(), |i| i + 2);
    // Keep line 2 (`清单 ID：...`) unchanged for `find_existing_exported_sequence`.
    // Legacy plans (`engine: None`) preserve exact historical bytes so same-day re-export never triggers false modification errors.
    let mut header_insert = export_marker(plan);
    if plan.engine.as_deref() == Some(super::model::BUNDLED_PWSH7_ENGINE) {
        header_insert.push_str(
            "运行环境：请在 CST Pilot 命令清单卡片运行，或打开内置 PowerShell 终端运行（勿粘贴到系统自带终端）\r\n",
        );
    }
    body.splice(insert_at..insert_at, header_insert.bytes());
    let bytes = match root_storage.read(&file)? {
        Some(existing) if existing != body => {
            return Err("已导出文件被修改，请核对后重新生成清单，避免覆盖现场内容。".into());
        }
        Some(existing) => existing.len(),
        None => {
            root_storage.atomic(&file, &body, false, cancel)?;
            body.len()
        }
    };
    let mut value = plan_value(plan)?;
    let export_notice = if plan.engine.as_deref() == Some(super::model::BUNDLED_PWSH7_ENGINE) {
        "命令清单已导出至 artifacts/<日期>/runbook，文件是纯文本且不会自动执行；请原样转述 file 路径，建议优先在卡片或内置 PowerShell 终端运行，避免粘贴到系统自带终端。"
    } else {
        "命令清单已导出至 artifacts/<日期>/runbook，文件是纯文本且不会自动执行；请原样转述 file 路径。"
    };
    for (key, field) in [
        ("action", json!("exported")),
        ("file", json!(file)),
        ("dir", json!(dir)),
        ("name", json!(name)),
        ("bytes", json!(bytes)),
        ("encoding", json!("utf-8-bom")),
        ("notice", json!(export_notice)),
    ] {
        value[key] = field;
    }
    Ok(json!({"runbook":value}))
}

fn find_existing_exported_sequence(
    root_storage: &Storage,
    dir: &Path,
    plan: &Plan,
    cancel: &CancellationToken,
) -> Result<Option<u16>, String> {
    let marker = export_marker(plan);
    let mut sequence = None;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            cancelled(cancel)?;
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if let Some(seq) = parse_filename_sequence(&name)
                && name == export_name(plan, seq)
                && let Ok(Some(bytes)) = root_storage.read(&dir.join(file_name))
                && let Ok(text) = std::str::from_utf8(&bytes)
                && text.lines().nth(1) == Some(marker.trim_end())
            {
                sequence = Some(sequence.map_or(seq, |previous: u16| previous.min(seq)));
            }
        }
    }
    Ok(sequence)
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
        return Err(
            "runbookId 格式无效（须为 action=\"list\" 或 plan 返回的标准小写 UUID）。".into(),
        );
    }
    Ok(())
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
    use pi_agent::AgentMessage;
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
            arguments: json!({ "action": if plan_payload["runbook"]["action"] == "deprecated" { "deprecate" } else { "plan" } }).as_object().unwrap().clone(),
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

        let schema = schemars::schema_for!(RunbookToolInput).to_value();
        assert_eq!(
            schema["$defs"]["Level"]["enum"],
            json!(["safe", "low", "confirm"])
        );
        assert_eq!(
            schema["$defs"]["RunbookAction"]["enum"],
            json!(["plan", "deprecate", "list", "export"])
        );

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

    #[tokio::test]
    async fn deliver_in_branch_rejects_deprecated_runbook() {
        let root = std::env::temp_dir().join(format!("cst-runbook-dep-exp-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = RunbookStore::new(&root).unwrap();
        let cancel = CancellationToken::new();

        let planned = store
            .plan(
                PlanInput {
                    title: "旧清理方案".into(),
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
        let runbook_id = planned["runbook"]["runbookId"].as_str().unwrap().to_owned();
        let mut branch = make_branch_entries_for_plan("p1", "call-plan-1", planned);

        let deprecated = store
            .execute_in_branch(
                RunbookToolInput {
                    action: RunbookAction::Deprecate,
                    title: None,
                    level: None,
                    items: None,
                    export: None,
                    runbook_id: Some(runbook_id.clone()),
                    reason: Some("已由新方案替代".into()),
                    include_deprecated: None,
                },
                &branch,
                cancel.clone(),
            )
            .await
            .unwrap();
        branch.extend(make_branch_entries_for_plan(
            "dep1",
            "call-dep-1",
            deprecated,
        ));

        let err = store
            .execute_in_branch(
                RunbookToolInput {
                    action: RunbookAction::Export,
                    title: None,
                    level: None,
                    items: None,
                    export: None,
                    runbook_id: Some(runbook_id),
                    reason: None,
                    include_deprecated: None,
                },
                &branch,
                cancel,
            )
            .await
            .unwrap_err();
        assert!(err.contains("已废弃") && err.contains("已由新方案替代"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
