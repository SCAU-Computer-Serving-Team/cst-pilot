//! Shared client projection of the service's pending BitLocker requests.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use crate::tool_presenter::{SpecialVolumeView, conversion_label, lock_label};

pub use cst_os::bitlocker_password::{
    RECOVERY_PASSWORD_BYTES, is_recovery_password, is_recovery_password_paste,
    is_recovery_password_separator,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BitLockerRequestKind {
    Password,
    Parameter,
    Decrypt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBitLockerTarget {
    pub volume_id: String,
    pub drive: String,
    pub conversion_status: Option<i64>,
    pub lock_status: Option<i64>,
    pub encryption_percentage_x100: Option<u32>,
}

impl PendingBitLockerTarget {
    pub fn to_volume_view(&self) -> SpecialVolumeView {
        let reason = match self.conversion_status {
            Some(2 | 4) => "将转为解密".to_owned(),
            _ => String::new(),
        };
        SpecialVolumeView {
            id: if self.volume_id.is_empty() {
                self.drive.clone()
            } else {
                self.volume_id.clone()
            },
            drive: self.drive.clone(),
            conversion: conversion_label(self.conversion_status),
            conversion_code: self.conversion_status,
            lock: lock_label(self.lock_status).to_owned(),
            percentage: self
                .encryption_percentage_x100
                .map(|v| f64::from(v) / 100.0),
            operation: String::new(),
            reason,
            errors: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBitLockerPrompt {
    pub request_id: String,
    pub tool_call_id: String,
    pub entry_id: Option<String>,
    pub kind: BitLockerRequestKind,
    pub drive: String,
    pub volumes: Vec<String>,
    pub targets: Vec<PendingBitLockerTarget>,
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
            let entry_id = request
                .get("entryId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let raw_targets = request.get("targets")?.as_array()?;
            let targets: Vec<PendingBitLockerTarget> = raw_targets
                .iter()
                .filter_map(|target| {
                    let volume_id = target
                        .get("volumeId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let drive = target
                        .get("drive")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                        .or_else(|| (!volume_id.trim().is_empty()).then(|| volume_id.clone()))?;
                    let conversion_status = target.get("conversionStatus").and_then(Value::as_i64);
                    let lock_status = target.get("lockStatus").and_then(Value::as_i64);
                    let encryption_percentage_x100 = target
                        .get("encryptionPercentage")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .map(|v| (v.clamp(0.0, 100.0) * 100.0).round() as u32);
                    Some(PendingBitLockerTarget {
                        volume_id,
                        drive,
                        conversion_status,
                        lock_status,
                        encryption_percentage_x100,
                    })
                })
                .collect();
            let volumes: Vec<String> = targets.iter().map(|t| t.drive.clone()).collect();
            Some(PendingBitLockerPrompt {
                request_id,
                tool_call_id,
                entry_id,
                kind,
                drive: volumes.first().cloned().unwrap_or_default(),
                volumes,
                targets,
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn pending_bitlocker_requests_parse_entry_id_and_targets() {
        let snap = json!({
            "epoch": "ep-2",
            "revision": 1,
            "requests": [{
                "requestId": "req-1",
                "toolCallId": "call-1",
                "entryId": "entry-9",
                "kind": "decrypt",
                "expiresAt": 4_000_000_000_000u64,
                "targets": [{
                    "volumeId": "\\\\?\\Volume{abc}\\",
                    "drive": "D:",
                    "conversionStatus": 2,
                    "lockStatus": 0,
                    "encryptionPercentage": 45
                }]
            }]
        });
        let parsed: Vec<_> = pending_bitlocker_requests(Some(&snap)).collect();
        assert_eq!(parsed.len(), 1);
        let p = &parsed[0];
        assert_eq!(p.entry_id.as_deref(), Some("entry-9"));
        assert_eq!(p.drive, "D:");
        assert_eq!(p.targets.len(), 1);
        let view = p.targets[0].to_volume_view();
        assert_eq!(view.drive, "D:");
        assert_eq!(view.conversion, "加密中");
        assert_eq!(view.lock, "已解锁");
        assert_eq!(view.reason, "将转为解密");
        assert_eq!(view.percentage, Some(45.0));
    }
}
