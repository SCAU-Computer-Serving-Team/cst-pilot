use crate::diagnostics::win_native::NativeError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Status,
    Unlock,
    Decrypt,
}
impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Unlock => "unlock",
            Self::Decrypt => "decrypt",
        }
    }
}
// No Debug implementation: tool parameters may contain a credential.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Input {
    /// 操作范围："status" 只读查询全部卷状态（默认）；"unlock" 使用恢复密码解锁锁定卷；"decrypt" 对已解锁卷发起不可撤回解密。
    #[serde(default)]
    pub scope: Scope,
    /// 目标卷盘符（如 "C" 或 "C:"，不可带斜杠）；unlock 必填；decrypt 省略时针对全部已解锁卷批量操作；status 省略时查询全部卷。
    pub drive: Option<String>,
    /// 48 位数字恢复密码，仅 unlock 模式使用；优先引导用户通过界面加密输入框提交。
    pub recovery_password: Option<String>,
}
#[derive(Clone, Default, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Protector {
    pub id: String,
    pub r#type: Option<u32>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    pub status: String,
    pub reason: String,
    pub return_code: Option<u32>,
    pub error: Option<NativeError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_source: Option<String>,
}
impl Operation {
    pub fn new(status: &str, reason: &str) -> Self {
        Self {
            status: status.into(),
            reason: reason.into(),
            return_code: None,
            error: None,
            credential_source: None,
        }
    }
    pub fn code(scope: Scope, code: u32) -> Self {
        let method = if scope == Scope::Unlock {
            "UnlockWithNumericalPassword"
        } else {
            "Decrypt"
        };
        Self {
            return_code: Some(code),
            error: (code != 0).then(|| NativeError {
                source: method.into(),
                code: Some(code),
                message: describe_bitlocker_code(code, "Windows 操作返回失败"),
            }),
            ..Self::new(
                if code == 0 { "accepted" } else { "rejected" },
                if code == 0 {
                    "Windows 已接受请求"
                } else {
                    "Windows 拒绝请求"
                },
            )
        }
    }
}

pub(crate) fn describe_bitlocker_code(code: u32, fallback: &str) -> String {
    match code {
        0x8031_0027 => "恢复密码校验失败（0x80310027），请核对 48 位密钥及密钥 ID".into(),
        0x8031_0008 => "卷未启用 BitLocker 加密（0x80310008）".into(),
        0x8031_0000 => "卷处于锁定状态（0x80310000），请先解锁".into(),
        0x8031_0017 => "当前计算机未配置此数据卷的自动解锁（0x80310017）".into(),
        0x8007_0005 | 5 => format!("访问被拒绝（0x{code:08X}），请检查管理员权限"),
        0x8007_06BA => "RPC 服务不可用（0x800706BA），请检查系统服务状态".into(),
        0x8004_1003 => "WMI 访问被拒绝（0x80041003），需要管理员权限".into(),
        _ => format!("{fallback}（0x{code:08X}）"),
    }
}
#[derive(Clone, Default, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Volume {
    pub volume_id: String,
    pub drive: Option<String>,
    pub volume_type: Option<u32>,
    pub conversion_status: Option<u32>,
    pub encryption_percentage: Option<u32>,
    pub encryption_method: Option<u32>,
    pub protection_status: Option<u32>,
    pub lock_status: Option<u32>,
    pub auto_unlock_enabled: Option<bool>,
    pub auto_unlock_keys_stored: Option<bool>,
    pub key_protectors: Vec<Protector>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collection_errors: Vec<NativeError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<Operation>,
}
impl Volume {
    pub fn unavailable(&self) -> Self {
        Self {
            volume_id: self.volume_id.clone(),
            drive: self.drive.clone(),
            volume_type: self.volume_type,
            collection_errors: vec![NativeError {
                source: "postOperation".into(),
                code: None,
                message: "操作后未获取目标卷状态，请重新查询。".into(),
            }],
            ..Self::default()
        }
    }
    pub fn reason(&self, scope: Scope) -> Option<Operation> {
        let reason = match scope {
            Scope::Status => return None,
            Scope::Unlock => match self.lock_status {
                Some(0) => ("skipped", "卷已解锁"),
                Some(1) => return None,
                _ => ("rejected", "锁定状态采集失败"),
            },
            Scope::Decrypt => match (self.conversion_status, self.lock_status) {
                (Some(0), _) => ("skipped", "卷已完全解密"),
                (Some(3), _) => ("skipped", "卷正在解密"),
                (_, Some(1)) => (
                    "rejected",
                    "卷已锁定，请先执行 scope: \"unlock\" 解锁后再解密",
                ),
                (Some(1 | 2 | 4 | 5), Some(0)) => return None,
                _ => (
                    "rejected",
                    "卷当前加密或锁定状态未知（请先检查 collectionErrors 并用 status 复查）",
                ),
            },
        };
        Some(Operation::new(reason.0, reason.1))
    }
}
#[derive(Clone, Default, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub collected_at: String,
    pub admin: bool,
    pub volumes: Vec<Volume>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collection_errors: Vec<NativeError>,
}
pub fn normalize_id(id: &str) -> Result<String, String> {
    let id = id.trim().trim_end_matches(['\\', '/']).to_uppercase();
    if id.is_empty() || id.len() > 1024 || id.chars().any(char::is_control) {
        return Err("目标卷身份无效。".into());
    }
    Ok(id)
}
pub fn normalize_drive(drive: Option<&str>) -> Result<Option<String>, String> {
    drive
        .map(|d| {
            let bytes = d.as_bytes();
            if (bytes.len() == 1 || bytes.len() == 2 && bytes[1] == b':')
                && bytes[0].is_ascii_alphabetic()
            {
                Ok(format!("{}:", char::from(bytes[0].to_ascii_uppercase())))
            } else {
                Err("drive 必须为盘符，如 C 或 C:。".into())
            }
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::describe_bitlocker_code;

    #[test]
    fn bitlocker_error_descriptions_match_native_codes() {
        assert_eq!(
            describe_bitlocker_code(0x8031_0017, "失败"),
            "当前计算机未配置此数据卷的自动解锁（0x80310017）"
        );
        assert!(describe_bitlocker_code(0x8031_0027, "失败").contains("恢复密码校验失败"));
        assert!(describe_bitlocker_code(5, "失败").contains("0x00000005"));
        assert_eq!(
            describe_bitlocker_code(0x1234, "失败"),
            "失败（0x00001234）"
        );
    }
}
