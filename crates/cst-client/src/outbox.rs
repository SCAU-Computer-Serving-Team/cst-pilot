use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ClientError;
use crate::state::LifecycleReportDto;
use crate::workspace::{ComposerDraft, InlineToken, SendMode, SharedImageHandle};

/// Validates that `id` matches `^[a-zA-Z0-9_-]{1,128}$`.
pub fn is_valid_client_key(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn generate_client_message_id() -> String {
    format!("msg-{}", Uuid::now_v7().simple())
}

pub fn generate_creation_request_key() -> String {
    format!("create-{}", Uuid::now_v7().simple())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxItemState {
    CreatingSession {
        request_key: String,
    },
    Sending,
    Recovered,
    PausedStorageFull {
        message: String,
    },
    Uncertain {
        message: String,
    },
    Failed {
        code: String,
        message: String,
        credentials_required: bool,
    },
}

impl OutboxItemState {
    pub fn is_in_flight(&self) -> bool {
        matches!(self, Self::CreatingSession { .. } | Self::Sending)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    pub client_message_id: String,
    pub session_id: Option<String>,
    pub creation_request_key: Option<String>,
    pub text: String,
    pub skill: Option<String>,
    pub images: Vec<SharedImageHandle>,
    pub send_mode: SendMode,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub thinking_level: Option<String>,
    pub created_at_ms: u64,
    pub(crate) attempt_started_ms: u64,
    pub state: OutboxItemState,
    attempt: u64,
}

impl OutboxItem {
    pub fn from_draft(
        session_id: Option<String>,
        draft: &ComposerDraft,
        now_ms: u64,
    ) -> Result<Self, ClientError> {
        let client_message_id = generate_client_message_id();
        if !is_valid_client_key(&client_message_id) {
            return Err(ClientError::BadRequest {
                code: "invalid_message_id".into(),
                message: "生成的客户端消息标识无效。".into(),
            });
        }
        let creation_request_key = if session_id.is_none() {
            Some(generate_creation_request_key())
        } else {
            None
        };
        let state = match &creation_request_key {
            Some(req_key) => OutboxItemState::CreatingSession {
                request_key: req_key.clone(),
            },
            None => OutboxItemState::Sending,
        };
        Ok(Self {
            client_message_id,
            session_id,
            creation_request_key,
            text: draft.text.clone(),
            skill: draft.skill_name().map(str::to_owned),
            images: draft.images.clone(),
            send_mode: draft.send_mode,
            provider: draft.selected_provider.clone(),
            model_id: draft.selected_model_id.clone(),
            thinking_level: draft.selected_thinking_level.clone(),
            created_at_ms: now_ms,
            attempt_started_ms: now_ms,
            state,
            attempt: 0,
        })
    }

    fn begin_retry(&mut self) {
        self.attempt = self.attempt.wrapping_add(1);
        self.attempt_started_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
    }

    pub fn to_composer_draft(&self) -> ComposerDraft {
        let mut tokens = Vec::new();
        if let Some(ref skill) = self.skill {
            let cmd = format!("/skill:{skill}");
            tokens.push(InlineToken::Command {
                raw: cmd.clone(),
                name: cmd,
            });
        }
        let cursor_char_offset = self.text.chars().count();
        ComposerDraft {
            text: self.text.clone(),
            tokens,
            images: self.images.clone(),
            send_mode: self.send_mode,
            cursor_char_offset,
            selected_provider: self.provider.clone(),
            selected_model_id: self.model_id.clone(),
            selected_thinking_level: self.thinking_level.clone(),
        }
    }

    pub fn is_unresolved(&self) -> bool {
        true
    }

    fn matches_uncertain_attempt(&self, previous: &Self) -> bool {
        self.client_message_id == previous.client_message_id
            && self.attempt == previous.attempt
            && matches!(self.state, OutboxItemState::Uncertain { .. })
    }
}

/// Process-local optimistic outbox state machine (never persists secrets or files to disk).
#[derive(Debug, Default)]
pub struct SessionOutbox {
    home_pending: Option<OutboxItem>,
    by_session: BTreeMap<String, Vec<OutboxItem>>,
    paused_sessions: BTreeMap<String, String>,
    /// Bridges the gap between outbox acceptance (`HTTP 200` / `entry_appended`) and SSE
    /// `agent_start`, keeping the local `"工作中"` timer anchored to the original send timestamp.
    accepted_turn_starts: BTreeMap<String, (u64, std::time::Instant)>,
}

const ACCEPTED_TURN_BRIDGE_TTL: std::time::Duration = std::time::Duration::from_secs(15);

impl SessionOutbox {
    pub fn home_item(&self) -> Option<&OutboxItem> {
        self.home_pending.as_ref()
    }

    pub fn session_items(&self, session_id: &str) -> &[OutboxItem] {
        self.by_session
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Records the original send timestamp when an in-flight outbox message is accepted by the
    /// server so the UI continues local `"工作中"` timing seamlessly until SSE `agent_start`.
    pub fn record_accepted_turn_start(&mut self, session_id: &str, started_ms: u64) {
        self.accepted_turn_starts
            .retain(|_, (_, time)| time.elapsed() < ACCEPTED_TURN_BRIDGE_TTL);
        let now = std::time::Instant::now();
        match self.accepted_turn_starts.get_mut(session_id) {
            Some((existing_ms, recorded_at))
                if recorded_at.elapsed() < ACCEPTED_TURN_BRIDGE_TTL =>
            {
                *existing_ms = (*existing_ms).min(started_ms);
                *recorded_at = now;
            }
            _ => {
                self.accepted_turn_starts
                    .insert(session_id.to_owned(), (started_ms, now));
            }
        }
    }

    /// Returns the earliest local send timestamp (`epoch ms`) for an in-flight or freshly accepted
    /// turn in `session_id` so the UI renders `"工作中 1s"` immediately on submit.
    pub fn optimistic_turn_started_ms(&self, session_id: &str) -> Option<u64> {
        let in_flight = self
            .by_session
            .get(session_id)
            .into_iter()
            .flatten()
            .filter(|item| item.state.is_in_flight())
            .map(|item| item.attempt_started_ms)
            .min();
        let accepted =
            self.accepted_turn_starts
                .get(session_id)
                .and_then(|&(started_ms, recorded_at)| {
                    (recorded_at.elapsed() < ACCEPTED_TURN_BRIDGE_TTL).then_some(started_ms)
                });
        match (in_flight, accepted) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Consumes any bridged send timestamp once SSE `agent_start` / `turn_start` arrives, falling
    /// back to an in-flight outbox item's timestamp if SSE arrived ahead of the HTTP response.
    pub fn take_accepted_turn_start(&mut self, session_id: &str) -> Option<u64> {
        let accepted =
            self.accepted_turn_starts
                .remove(session_id)
                .and_then(|(started_ms, recorded_at)| {
                    (recorded_at.elapsed() < ACCEPTED_TURN_BRIDGE_TTL).then_some(started_ms)
                });
        let in_flight = self
            .by_session
            .get(session_id)
            .into_iter()
            .flatten()
            .filter(|item| item.state.is_in_flight())
            .map(|item| item.attempt_started_ms)
            .min();
        match (in_flight, accepted) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Clears any bridged turn start timestamp once the turn settles or terminates.
    pub fn clear_accepted_turn_start(&mut self, session_id: &str) {
        self.accepted_turn_starts.remove(session_id);
    }

    pub fn is_session_paused(&self, session_id: &str) -> bool {
        self.paused_sessions.contains_key(session_id)
    }

    pub fn has_unresolved_for_session(&self, session_id: &str) -> bool {
        self.by_session
            .get(session_id)
            .is_some_and(|items| !items.is_empty())
    }

    pub fn total_unresolved_count(&self) -> usize {
        usize::from(self.home_pending.is_some())
            + self.by_session.values().map(Vec::len).sum::<usize>()
    }

    pub fn enqueue_home(&mut self, item: OutboxItem) -> Result<(), ClientError> {
        if self.home_pending.is_some() {
            return Err(ClientError::Conflict {
                code: "home_send_in_progress".into(),
                message: "正在创建新对话，请稍候。".into(),
            });
        }
        self.home_pending = Some(item);
        Ok(())
    }

    pub fn bind_home_to_session(&mut self, session_id: &str) -> Option<OutboxItem> {
        let mut item = self.home_pending.take()?;
        item.session_id = Some(session_id.to_owned());
        item.state = OutboxItemState::Sending;
        self.by_session
            .entry(session_id.to_owned())
            .or_default()
            .push(item.clone());
        Some(item)
    }

    pub fn clear_home(&mut self) -> Option<OutboxItem> {
        self.home_pending.take()
    }

    pub fn mark_home_uncertain(&mut self, message: String) {
        if let Some(item) = &mut self.home_pending {
            item.state = OutboxItemState::Uncertain { message };
        }
    }

    pub fn mark_home_failed(&mut self, error: &ClientError) {
        if let Some(item) = &mut self.home_pending {
            item.state = OutboxItemState::Failed {
                code: error.code().to_owned(),
                message: error.to_string(),
                credentials_required: error.is_credentials_required(),
            };
        }
    }

    pub(crate) fn is_home_uncertain(&self, previous: &OutboxItem) -> bool {
        self.home_pending
            .as_ref()
            .is_some_and(|item| item.matches_uncertain_attempt(previous))
    }

    pub(crate) fn reconcile_home_bound(
        &mut self,
        previous: &OutboxItem,
        session_id: &str,
        already_accepted: bool,
        not_delivered_error: &ClientError,
    ) -> bool {
        if !self.is_home_uncertain(previous) {
            return false;
        }
        self.bind_home_to_session(session_id);
        if already_accepted {
            self.mark_accepted(session_id, &previous.client_message_id);
        } else {
            self.mark_session_error(session_id, &previous.client_message_id, not_delivered_error);
        }
        true
    }

    pub(crate) fn reconcile_home_missing(
        &mut self,
        previous: &OutboxItem,
        restored: bool,
        not_created_error: &ClientError,
    ) -> bool {
        if !self.is_home_uncertain(previous) {
            return false;
        }
        if restored {
            self.clear_home();
        } else {
            self.mark_home_failed(not_created_error);
        }
        true
    }

    pub(crate) fn reconcile_session_uncertain(
        &mut self,
        session_id: &str,
        previous: &OutboxItem,
        accepted: bool,
        error: Option<&ClientError>,
    ) -> bool {
        let still_uncertain = self.by_session.get(session_id).is_some_and(|list| {
            list.iter()
                .any(|item| item.matches_uncertain_attempt(previous))
        });
        let client_message_id = &previous.client_message_id;
        if !still_uncertain {
            return false;
        }
        if accepted {
            self.mark_accepted(session_id, client_message_id);
        } else if let Some(err) = error {
            self.mark_session_error(session_id, client_message_id, err);
        }
        true
    }

    pub fn restore_home_failed_item(&mut self, mut item: OutboxItem, error: &ClientError) {
        item.state = OutboxItemState::Failed {
            code: error.code().to_owned(),
            message: error.to_string(),
            credentials_required: error.is_credentials_required(),
        };
        if self.home_pending.is_none() {
            self.home_pending = Some(item);
        }
    }

    pub fn enqueue_session(&mut self, session_id: &str, mut item: OutboxItem) {
        item.session_id = Some(session_id.to_owned());
        if let Some(reason) = self.paused_sessions.get(session_id) {
            item.state = OutboxItemState::PausedStorageFull {
                message: reason.clone(),
            };
        } else {
            item.state = OutboxItemState::Sending;
        }
        self.by_session
            .entry(session_id.to_owned())
            .or_default()
            .push(item);
    }

    /// Removes the outbox item (releasing its `SharedImageHandle` references!) once accepted by `cst-server`
    /// either via `202 Accepted` or by observing its `client_message_id` in SSE `queue` / `session`.
    pub fn mark_accepted(&mut self, session_id: &str, client_message_id: &str) -> bool {
        let mut removed = false;
        if let Some(list) = self.by_session.get_mut(session_id) {
            let before = list.len();
            list.retain(|item| item.client_message_id != client_message_id);
            removed = list.len() != before;
            if list.is_empty() {
                self.by_session.remove(session_id);
            }
        }
        removed
    }

    /// Reconciles against a server `InboxSnapshot` JSON (`items[*].id`).
    pub fn reconcile_server_inbox_ids(&mut self, session_id: &str, server_ids: &[String]) -> bool {
        let Some(list) = self.by_session.get_mut(session_id) else {
            return false;
        };
        let before = list.len();
        list.retain(|item| !server_ids.iter().any(|sid| sid == &item.client_message_id));
        let changed = list.len() != before;
        if list.is_empty() {
            self.by_session.remove(session_id);
        }
        changed
    }

    pub fn mark_session_error(
        &mut self,
        session_id: &str,
        client_message_id: &str,
        error: &ClientError,
    ) {
        if error.is_storage_full() {
            let msg = error.to_string();
            self.paused_sessions
                .insert(session_id.to_owned(), msg.clone());
            if let Some(list) = self.by_session.get_mut(session_id) {
                for item in list.iter_mut() {
                    if item.client_message_id == client_message_id
                        || matches!(item.state, OutboxItemState::Sending)
                    {
                        item.state = OutboxItemState::PausedStorageFull {
                            message: msg.clone(),
                        };
                    }
                }
            }
            return;
        }

        if error.is_disconnected() {
            if let Some(list) = self.by_session.get_mut(session_id)
                && let Some(item) = list
                    .iter_mut()
                    .find(|i| i.client_message_id == client_message_id)
            {
                item.state = OutboxItemState::Uncertain {
                    message: error.to_string(),
                };
            }
            return;
        }

        if let Some(list) = self.by_session.get_mut(session_id)
            && let Some(item) = list
                .iter_mut()
                .find(|i| i.client_message_id == client_message_id)
        {
            item.state = OutboxItemState::Failed {
                code: error.code().to_owned(),
                message: error.to_string(),
                credentials_required: error.is_credentials_required(),
            };
        }
    }

    /// Transitions a failed/uncertain home item back into `CreatingSession` for retry.
    /// Returns `(item, was_uncertain)` so the caller checks the existing creation receipt before creating a new session.
    pub fn prepare_home_retry(
        &mut self,
        client_message_id: &str,
    ) -> Result<(OutboxItem, bool), ClientError> {
        let Some(item) = &mut self.home_pending else {
            return Err(ClientError::NotFound {
                code: "outbox_item_not_found".into(),
                message: "未找到待重试的主页发送项。".into(),
            });
        };
        if item.client_message_id != client_message_id {
            return Err(ClientError::NotFound {
                code: "outbox_item_not_found".into(),
                message: "待重试的消息标识不匹配。".into(),
            });
        }
        if item.state.is_in_flight() {
            return Err(ClientError::Conflict {
                code: "item_in_flight".into(),
                message: "该消息正在提交中，请勿重复重试。".into(),
            });
        }
        let was_uncertain = matches!(item.state, OutboxItemState::Uncertain { .. });
        let req_key = if was_uncertain {
            item.creation_request_key
                .clone()
                .unwrap_or_else(generate_creation_request_key)
        } else {
            generate_creation_request_key()
        };
        item.creation_request_key = Some(req_key.clone());
        item.begin_retry();
        item.state = OutboxItemState::CreatingSession {
            request_key: req_key,
        };
        Ok((item.clone(), was_uncertain))
    }

    pub(crate) fn retain_recovered(&mut self, session_id: &str, mut item: OutboxItem) {
        item.state = OutboxItemState::Recovered;
        self.by_session
            .entry(session_id.to_owned())
            .or_default()
            .push(item);
    }

    pub fn prepare_session_retry(
        &mut self,
        session_id: &str,
        client_message_id: &str,
    ) -> Result<(OutboxItem, bool), ClientError> {
        let Some(list) = self.by_session.get_mut(session_id) else {
            return Err(ClientError::NotFound {
                code: "outbox_item_not_found".into(),
                message: "未找到待重试的消息。".into(),
            });
        };
        let Some(item) = list
            .iter_mut()
            .find(|i| i.client_message_id == client_message_id)
        else {
            return Err(ClientError::NotFound {
                code: "outbox_item_not_found".into(),
                message: "未找到待重试的消息。".into(),
            });
        };
        if item.state.is_in_flight() {
            return Err(ClientError::Conflict {
                code: "item_in_flight".into(),
                message: "该消息正在发送中，请勿重复提交。".into(),
            });
        }
        if item.state == OutboxItemState::Recovered {
            return Err(ClientError::Conflict {
                code: "outbox_recovered".into(),
                message: "请先编辑已取回的消息，再发送。".into(),
            });
        }
        let was_uncertain = matches!(item.state, OutboxItemState::Uncertain { .. });
        self.paused_sessions.remove(session_id);
        self.accepted_turn_starts.remove(session_id);
        item.begin_retry();
        item.state = OutboxItemState::Sending;
        Ok((item.clone(), was_uncertain))
    }

    pub fn prepare_retry(
        &mut self,
        session_id: &str,
        client_message_id: &str,
    ) -> Option<OutboxItem> {
        self.prepare_session_retry(session_id, client_message_id)
            .ok()
            .map(|(item, _)| item)
    }

    pub fn remove_item(&mut self, session_id: &str, client_message_id: &str) -> Option<OutboxItem> {
        let list = self.by_session.get_mut(session_id)?;
        let idx = list
            .iter()
            .position(|i| i.client_message_id == client_message_id)?;
        let removed = list.remove(idx);
        if list.is_empty() {
            self.by_session.remove(session_id);
            self.paused_sessions.remove(session_id);
        }
        Some(removed)
    }

    /// Removes a settled (non-in-flight) outbox item from either Home (`None`) or a specific session (`Some(sid)`).
    pub fn take_settled_item(
        &mut self,
        session_id: Option<&str>,
        client_message_id: &str,
    ) -> Result<OutboxItem, ClientError> {
        match session_id {
            None => {
                let Some(home) = &self.home_pending else {
                    return Err(ClientError::NotFound {
                        code: "outbox_item_not_found".into(),
                        message: "未找到指定的主页待发项。".into(),
                    });
                };
                if home.client_message_id != client_message_id {
                    return Err(ClientError::NotFound {
                        code: "outbox_item_not_found".into(),
                        message: "未找到指定的主页待发项。".into(),
                    });
                }
                if home.state.is_in_flight() {
                    return Err(ClientError::Conflict {
                        code: "item_in_flight".into(),
                        message: "消息正在提交中，暂不可编辑或移除。".into(),
                    });
                }
                Ok(self.home_pending.take().expect("checked Some"))
            }
            Some(sid) => {
                let Some(list) = self.by_session.get_mut(sid) else {
                    return Err(ClientError::NotFound {
                        code: "outbox_item_not_found".into(),
                        message: "未找到指定的待发消息。".into(),
                    });
                };
                let Some(idx) = list
                    .iter()
                    .position(|i| i.client_message_id == client_message_id)
                else {
                    return Err(ClientError::NotFound {
                        code: "outbox_item_not_found".into(),
                        message: "未找到指定的待发消息。".into(),
                    });
                };
                if list[idx].state.is_in_flight() {
                    return Err(ClientError::Conflict {
                        code: "item_in_flight".into(),
                        message: "消息正在发送中，暂不可编辑或移除。".into(),
                    });
                }
                let removed = list.remove(idx);
                if list.is_empty() {
                    self.by_session.remove(sid);
                    self.paused_sessions.remove(sid);
                } else if !list
                    .iter()
                    .any(|i| matches!(i.state, OutboxItemState::PausedStorageFull { .. }))
                {
                    self.paused_sessions.remove(sid);
                }
                Ok(removed)
            }
        }
    }

    pub fn uncertain_items(&self) -> Vec<(Option<String>, OutboxItem)> {
        let mut out = Vec::new();
        if let Some(home) = &self.home_pending
            && matches!(home.state, OutboxItemState::Uncertain { .. })
        {
            out.push((None, home.clone()));
        }
        for (sid, items) in &self.by_session {
            for item in items {
                if matches!(item.state, OutboxItemState::Uncertain { .. }) {
                    out.push((Some(sid.clone()), item.clone()));
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitCheckReport {
    pub running_sessions: usize,
    pub pending_server_inbox: usize,
    pub active_exports: usize,
    #[serde(default)]
    pub active_runbook_runs: usize,
    #[serde(default)]
    pub active_shells: usize,
    pub unresolved_local_outbox: usize,
    pub unsent_drafts: usize,
}

#[test]
fn an_active_shell_alone_requires_exit_confirmation() {
    let lifecycle: LifecycleReportDto = serde_json::from_str(r#"{"activeShells":1}"#).unwrap();
    assert!(ExitCheckReport::from_sources(&lifecycle, 0, 0).requires_confirmation());
    let legacy: LifecycleReportDto = serde_json::from_str("{}").unwrap();
    assert!(!ExitCheckReport::from_sources(&legacy, 0, 0).requires_confirmation());
}

impl ExitCheckReport {
    pub fn from_sources(
        lifecycle: &LifecycleReportDto,
        unresolved_local_outbox: usize,
        unsent_drafts: usize,
    ) -> Self {
        let running_sessions = lifecycle.sessions.iter().filter(|s| s.running).count();
        let pending_server_inbox = lifecycle
            .sessions
            .iter()
            .map(|s| s.pending_inbox_count)
            .sum();
        let session_runbooks: usize = lifecycle
            .sessions
            .iter()
            .map(|s| s.active_runbook_runs)
            .sum();
        Self {
            running_sessions,
            pending_server_inbox,
            active_exports: lifecycle.active_exports,
            active_runbook_runs: lifecycle.active_runbook_runs.max(session_runbooks),
            active_shells: lifecycle.active_shells,
            unresolved_local_outbox,
            unsent_drafts,
        }
    }

    pub fn requires_confirmation(&self) -> bool {
        self.running_sessions > 0
            || self.pending_server_inbox > 0
            || self.active_exports > 0
            || self.active_runbook_runs > 0
            || self.active_shells > 0
            || self.unresolved_local_outbox > 0
            || self.unsent_drafts > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSwitchCheck {
    pub unresolved_local_outbox: usize,
    pub unsent_drafts: usize,
}

impl WebSwitchCheck {
    pub fn requires_confirmation(&self) -> bool {
        self.unresolved_local_outbox > 0 || self.unsent_drafts > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconciliation_does_not_apply_to_a_new_uncertain_attempt() {
        let mut outbox = SessionOutbox::default();
        let offline = ClientError::Disconnected("offline".into());
        let missing = ClientError::NotFound {
            code: "missing".into(),
            message: "missing".into(),
        };

        let home = OutboxItem::from_draft(None, &ComposerDraft::default(), 0).unwrap();
        outbox.enqueue_home(home.clone()).unwrap();
        outbox.mark_home_uncertain(offline.to_string());
        let before_retry = outbox.uncertain_items().pop().unwrap().1;
        outbox.prepare_home_retry(&home.client_message_id).unwrap();
        outbox.mark_home_uncertain(offline.to_string());
        assert!(!outbox.reconcile_home_missing(&before_retry, true, &missing));
        assert!(!outbox.reconcile_home_bound(&before_retry, "session", false, &missing));
        assert!(matches!(
            outbox.home_item().unwrap().state,
            OutboxItemState::Uncertain { .. }
        ));

        let item =
            OutboxItem::from_draft(Some("session".into()), &ComposerDraft::default(), 0).unwrap();
        let id = item.client_message_id.clone();
        outbox.enqueue_session("session", item);
        outbox.mark_session_error("session", &id, &offline);
        let before_retry = outbox.uncertain_items().pop().unwrap().1;
        outbox.prepare_session_retry("session", &id).unwrap();
        outbox.mark_session_error("session", &id, &offline);
        assert!(!outbox.reconcile_session_uncertain(
            "session",
            &before_retry,
            false,
            Some(&missing)
        ));
        let current = outbox.uncertain_items().pop().unwrap().1;
        assert!(outbox.reconcile_session_uncertain("session", &current, true, None));
        assert!(outbox.session_items("session").is_empty());
    }

    #[test]
    fn retry_timing_keeps_message_time_but_restarts_the_clock() {
        let mut outbox = SessionOutbox::default();
        let item =
            OutboxItem::from_draft(Some("s1".into()), &ComposerDraft::default(), 50).unwrap();
        let id = item.client_message_id.clone();
        outbox.enqueue_session("s1", item);
        outbox.mark_session_error(
            "s1",
            &id,
            &ClientError::BadRequest {
                code: "invalid".into(),
                message: "rejected".into(),
            },
        );
        assert_eq!(outbox.optimistic_turn_started_ms("s1"), None);
        let (retry, _) = outbox.prepare_session_retry("s1", &id).unwrap();
        assert_eq!(retry.created_at_ms, 50);
        assert!(retry.attempt_started_ms > retry.created_at_ms);
        assert_eq!(
            outbox.optimistic_turn_started_ms("s1"),
            Some(retry.attempt_started_ms)
        );
    }

    #[test]
    fn expired_accepted_bridge_does_not_restart_the_timer() {
        let mut outbox = SessionOutbox::default();
        outbox.accepted_turn_starts.insert(
            "s1".into(),
            (5_000, std::time::Instant::now() - ACCEPTED_TURN_BRIDGE_TTL),
        );
        assert_eq!(outbox.optimistic_turn_started_ms("s1"), None);
        assert_eq!(outbox.take_accepted_turn_start("s1"), None);
        assert!(!outbox.accepted_turn_starts.contains_key("s1"));
    }

    #[test]
    fn optimistic_turn_start_bridges_in_flight_accept_and_agent_start() {
        let mut outbox = SessionOutbox::default();
        let item =
            OutboxItem::from_draft(Some("s1".into()), &ComposerDraft::default(), 5_000).unwrap();
        let cid = item.client_message_id.clone();
        outbox.enqueue_session("s1", item);
        assert_eq!(outbox.optimistic_turn_started_ms("s1"), Some(5_000));

        // Removing on HTTP accept + bridging preserves the exact local submit timestamp
        let removed = outbox.remove_item("s1", &cid).unwrap();
        outbox.record_accepted_turn_start("s1", removed.created_at_ms);
        assert!(outbox.session_items("s1").is_empty());
        assert_eq!(outbox.optimistic_turn_started_ms("s1"), Some(5_000));

        // Consuming once SSE `agent_start` arrives hands over the timestamp and clears the bridge
        assert_eq!(outbox.take_accepted_turn_start("s1"), Some(5_000));
        assert_eq!(outbox.optimistic_turn_started_ms("s1"), None);

        // Explicit clear on `agent_end` / `agent_settled` removes any stale bridge
        outbox.record_accepted_turn_start("s1", 9_000);
        outbox.clear_accepted_turn_start("s1");
        assert_eq!(outbox.optimistic_turn_started_ms("s1"), None);
    }
}
