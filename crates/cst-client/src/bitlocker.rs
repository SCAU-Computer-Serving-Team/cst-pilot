//! Shared client projection of the service's pending BitLocker requests.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

pub const RECOVERY_PASSWORD_BYTES: usize = 55;

pub fn is_recovery_password_separator(index: usize) -> bool {
    index < RECOVERY_PASSWORD_BYTES && index % 7 == 6
}

pub fn is_recovery_password(bytes: &[u8]) -> bool {
    bytes.len() == RECOVERY_PASSWORD_BYTES
        && bytes.iter().enumerate().all(|(i, b)| {
            if is_recovery_password_separator(i) {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Accept a complete formatted password, or 48 digits that the caller will format.
pub fn is_recovery_password_paste(bytes: &[u8]) -> bool {
    is_recovery_password(bytes) || (bytes.len() == 48 && bytes.iter().all(u8::is_ascii_digit))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BitLockerRequestKind {
    Password,
    Parameter,
    Decrypt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBitLockerPrompt {
    pub request_id: String,
    pub tool_call_id: String,
    pub kind: BitLockerRequestKind,
    pub drive: String,
    pub volumes: Vec<String>,
    pub prompt: String,
    pub expires_at_ms: u64,
    pub recovery_key_id: Option<String>,
}

impl PendingBitLockerPrompt {
    pub fn is_expired(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        now >= u128::from(self.expires_at_ms)
    }
}

fn extract_recovery_key_id_from_request(chosen: &Value) -> Option<String> {
    if let Some(direct) = chosen
        .get("keyId")
        .or_else(|| chosen.get("recoveryKeyId"))
        .or_else(|| chosen.get("protectorId"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(direct.to_owned());
    }
    if let Some(targets) = chosen.get("targets").and_then(Value::as_array) {
        for vol in targets {
            if let Some(protectors) = vol.get("keyProtectors").and_then(Value::as_array) {
                if let Some(num_pw) = protectors.iter().find(|p| {
                    p.get("type").and_then(Value::as_u64) == Some(3)
                        && p.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                }) {
                    return num_pw.get("id").and_then(Value::as_str).map(str::to_owned);
                }
                if let Some(any_prot) = protectors.iter().find_map(|p| {
                    p.get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                }) {
                    return Some(any_prot.to_owned());
                }
            }
        }
    }
    None
}

pub fn pending_bitlocker_requests(
    snapshot: Option<&Value>,
) -> impl Iterator<Item = PendingBitLockerPrompt> + '_ {
    snapshot
        .and_then(|s| s.get("requests")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|request| {
            let request_id = request.get("requestId")?.as_str()?.to_owned();
            let tool_call_id = request.get("toolCallId")?.as_str()?.to_owned();
            if request_id.trim().is_empty() || tool_call_id.trim().is_empty() {
                return None;
            }
            let kind = BitLockerRequestKind::deserialize(request.get("kind")?).ok()?;
            let volumes: Vec<_> = request
                .get("targets")?
                .as_array()?
                .iter()
                .filter_map(|target| target.get("drive")?.as_str().map(str::to_owned))
                .collect();
            Some(PendingBitLockerPrompt {
                request_id,
                tool_call_id,
                kind,
                drive: volumes.first().cloned().unwrap_or_default(),
                volumes,
                prompt: request
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                expires_at_ms: request.get("expiresAt")?.as_u64()?,
                recovery_key_id: extract_recovery_key_id_from_request(request),
            })
        })
}
