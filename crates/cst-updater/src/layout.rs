use std::collections::BTreeMap;
use std::path::Path;

use cst_os::Storage;
use serde_json::Value;

use crate::manifest::version;
use crate::pwsh_runtime::{
    PWSH_CONFIG_REL_PATH, PWSH_EXE_REL_PATH, PWSH_MANIFEST_REL_PATH, PWSH_PROTOCOL_VERSION,
    PWSH_RUNTIME_DIR, RuntimeManifestPayload, SignedRuntimeManifest, validate_manifest_payload,
};

pub const SHA256SUMS_PATH: &str = "app/SHA256SUMS";
pub const BUILD_INFO_PATH: &str = "app/BUILD-INFO.json";
pub const SERVER_EXE_PATH: &str = "app/cst-server.exe";
pub const UPDATER_EXE_PATH: &str = "app/cst-updater.exe";
pub const PWSH_BOOTSTRAP_PATH: &str = "app/tools/pwsh-bootstrap.ps1";
pub const DOCS_DIR: &str = "docs";
pub const LICENSE_PATH: &str = "docs/LICENSE";
pub const THIRD_PARTY_NOTICES_PATH: &str = "docs/THIRD-PARTY-NOTICES.md";

pub use cst_os::{LEGACY_SYSTEM_PROMPT_REL_PATH, REQUIRED_SKILL_NAMES, SYSTEM_PROMPT_REL_PATH};

pub const REQUIRED_FONT_FILES: &[&str] = &[
    "app/fonts/SourceHanSansCN-VF.otf",
    "app/fonts/LICENSE.txt",
    // The installed updater validates the new package before handing it off.
    "app/fonts/JetBrainsMono-Regular.ttf",
    "app/fonts/JetBrainsMono-Medium.ttf",
    "app/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf",
    "app/fonts/JetBrainsMonoNLNerdFontMono-Medium.ttf",
    "app/fonts/JetBrainsMono-OFL.txt",
];

pub const REQUIRED_APP_LICENSES: &[&str] = &[
    "app/licenses/ntfs-ng-LICENSE.txt",
    "app/licenses/pi-LICENSE.txt",
    "app/licenses/puppeteer-LICENSE.txt",
    "app/licenses/powershell-LICENSE.txt",
    "app/licenses/dotnet-LICENSE.txt",
    "app/licenses/psreadline-LICENSE.txt",
];

pub const DEFAULT_CONFIG_FILES: &[&str] = &[
    "app/defaults/models-store.json",
    "app/defaults/telemetry.json",
    "app/defaults/web-search.json",
    "app/defaults/settings.json",
];

pub const MERGE_FILES: &[&str] = &[
    "data/config/models-store.json",
    "data/config/telemetry.json",
    "data/config/web-search.json",
    "data/config/settings.json",
];

pub const DEFAULT_MERGE_TARGETS: &[(&str, &str)] = &[
    (
        "app/defaults/models-store.json",
        "data/config/models-store.json",
    ),
    ("app/defaults/telemetry.json", "data/config/telemetry.json"),
    (
        "app/defaults/web-search.json",
        "data/config/web-search.json",
    ),
    ("app/defaults/settings.json", "data/config/settings.json"),
];

pub fn validate_sfnt_font_bytes(bytes: &[u8], expected_magic: &[u8; 4]) -> Result<(), String> {
    if bytes.len() < 28 || &bytes[..4] != expected_magic {
        return Err("随包字体格式无效或头部损坏。".into());
    }
    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let dir_end = 12usize
        .checked_add(num_tables.saturating_mul(16))
        .ok_or("随包字体表目录溢出。")?;
    if num_tables == 0 || bytes.len() < dir_end {
        return Err("随包字体表目录损坏。".into());
    }
    let mut has_cmap = false;
    let mut has_name = false;
    for i in 0..num_tables {
        let entry = 12 + i * 16;
        let tag = &bytes[entry..entry + 4];
        let offset = u32::from_be_bytes(bytes[entry + 8..entry + 12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(bytes[entry + 12..entry + 16].try_into().unwrap()) as usize;
        if offset.checked_add(len).is_none_or(|end| end > bytes.len()) {
            return Err("随包字体表数据越界。".into());
        }
        if tag == b"cmap" {
            has_cmap = true;
        } else if tag == b"name" {
            has_name = true;
        }
    }
    if !has_cmap || !has_name {
        return Err("随包字体缺少必需字符映射或名称表。".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Program,
    Merge,
}

/// ZIP and SHA256SUMS use one portable, Windows-safe spelling for each path.
pub fn safe_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.encode_utf16().count() > 240
        || path.contains('\\')
        || path
            .chars()
            .any(|c| c.is_control() || ":*?\"<>|".contains(c))
    {
        return Err("升级包路径无效。".into());
    }
    for part in path.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.trim() != part
            || part.ends_with('.')
            || device
        {
            return Err("升级包路径含保留名称或越界组件。".into());
        }
    }
    Ok(())
}

pub fn classify(path: &str) -> Result<Area, String> {
    safe_path(path)?;
    let lower = path.to_lowercase();
    let parts: Vec<_> = lower.split('/').collect();
    if parts.iter().any(|p| {
        matches!(
            *p,
            ".state"
                | ".git"
                | ".cache"
                | "node-compile-cache"
                | "target"
                | "src"
                | "test"
                | "tests"
                | "obj"
                | "sessions"
                | "logs"
                | "plans"
                | "inbox"
                | "exports"
                | "artifacts"
                | "outbox"
                | "session-exports"
                | "command-plans"
                | "fff"
                | "npm"
                | ".env"
                | "auth.json"
                | "models.json"
                | "mcp-auth.json"
                | "device.json"
                | "web.json"
                | "web-settings.json"
                | "desktop.json"
                | "desktop-settings.json"
                | "tui.json"
                | "identity.json"
        ) || p.starts_with(".env.")
            || (*p == "agents.md" && path != SYSTEM_PROMPT_REL_PATH)
            || is_runtime_log_filename(p)
    }) || (lower.ends_with(".otf") && path != "app/fonts/SourceHanSansCN-VF.otf")
    {
        return Err("升级包包含运行状态或开发文件。".into());
    }
    if MERGE_FILES.contains(&path) {
        return Ok(Area::Merge);
    }
    let root_file = matches!(path, "cst-pilot.exe" | "VERSION");
    let docs_allowed = matches!(
        path,
        "docs/README.md" | "docs/CHANGELOG.md" | "docs/LICENSE" | "docs/THIRD-PARTY-NOTICES.md"
    );
    let app_allowed = if let Some(rest) = path.strip_prefix("app/") {
        !rest.contains('/')
            || matches!(
                path,
                "app/telemetry/timserver_1.crt" | "app/telemetry/currency.json"
            )
            || matches!(
                rest.split('/').next().unwrap_or(""),
                "defaults" | "docs" | "fonts" | "licenses" | "prompts" | "skills" | "tools"
            )
    } else {
        false
    };
    if root_file || docs_allowed || app_allowed || (!path.contains('/') && lower.ends_with(".dll"))
    {
        Ok(Area::Program)
    } else {
        Err("升级包含程序白名单外的路径，用户数据不可随包替换。".into())
    }
}

fn is_runtime_log_filename(lower_component: &str) -> bool {
    lower_component.ends_with(".jsonl")
        && (lower_component.starts_with("desktop-")
            || lower_component.starts_with("server-")
            || lower_component.starts_with("updater-")
            || lower_component.starts_with("web-")
            || lower_component.starts_with("crash-"))
}

pub(crate) fn validate_release_dir_path(path: &str) -> Result<(), String> {
    safe_path(path)?;
    let lower = path.to_lowercase();
    if lower.split('/').any(|p| {
        matches!(
            p,
            ".state"
                | ".git"
                | ".cache"
                | "node-compile-cache"
                | "target"
                | "src"
                | "test"
                | "tests"
                | "obj"
                | "sessions"
                | "logs"
                | "plans"
                | "inbox"
                | "exports"
                | "artifacts"
                | "outbox"
                | "session-exports"
                | "command-plans"
                | "fff"
                | "npm"
                | ".env"
                | "agents.md"
        ) || p.starts_with(".env.")
    }) {
        return Err("发行目录包含运行状态或开发路径。".into());
    }
    let allowed = path == "app"
        || path == DOCS_DIR
        || path == "app/telemetry"
        || path.strip_prefix("app/").is_some_and(|rest| {
            matches!(
                rest.split('/').next().unwrap_or(""),
                "defaults" | "docs" | "fonts" | "licenses" | "prompts" | "skills" | "tools"
            )
        });
    if !allowed {
        return Err("发行目录包含程序白名单外的子目录。".into());
    }
    Ok(())
}

pub(crate) fn classify_release(path: &str) -> Result<Area, String> {
    classify(path)
}

/// Arrays are user choices and remain intact. Models-store merges by stable model id.
pub fn merge_defaults(
    path: &str,
    current: Option<&[u8]>,
    defaults: &[u8],
) -> Result<Vec<u8>, String> {
    if !MERGE_FILES.contains(&path)
        || defaults.len() > 8 * 1024 * 1024
        || current.is_some_and(|v| v.len() > 8 * 1024 * 1024)
    {
        return Err("预置配置路径或大小无效。".into());
    }
    let parse = |bytes: &[u8]| -> Result<Value, String> {
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let value = crate::json::parse(bytes)?;
        if !value.is_object() {
            return Err("升级配置必须为 JSON 对象，原文件已保留。".into());
        }
        Ok(value)
    };
    let next = parse(defaults)?;
    let Some(current) = current else {
        let mut bytes = serde_json::to_vec_pretty(&next).map_err(|_| "配置无法编码。")?;
        bytes.push(b'\n');
        return Ok(bytes);
    };
    let mut old = crate::json::parse_local(path, current)?;
    if !old.is_object() {
        return Err("升级配置必须为 JSON 对象，原文件已保留。".into());
    }
    if path.ends_with("models-store.json") {
        merge_catalog(&mut old, &next);
    } else {
        merge_object(&mut old, &next);
    }
    let mut bytes = serde_json::to_vec_pretty(&old).map_err(|_| "配置无法编码。")?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn merge_object(old: &mut Value, next: &Value) {
    if let (Some(old), Some(next)) = (old.as_object_mut(), next.as_object()) {
        for (key, value) in next {
            if let Some(existing) = old.get_mut(key) {
                merge_object(existing, value);
            } else {
                old.insert(key.clone(), value.clone());
            }
        }
    }
}

fn merge_catalog(old: &mut Value, next: &Value) {
    let (Some(old), Some(next)) = (old.as_object_mut(), next.as_object()) else {
        return;
    };
    for (provider, value) in next {
        let Some(existing) = old.get_mut(provider) else {
            old.insert(provider.clone(), value.clone());
            continue;
        };
        if existing.get("etag").is_some() {
            continue;
        }
        let replace_existing_models = value
            .get("lastModified")
            .and_then(Value::as_u64)
            .is_some_and(|next_lm| {
                let existing_ts = existing
                    .get("lastModified")
                    .and_then(Value::as_u64)
                    .into_iter()
                    .chain(existing.get("checkedAt").and_then(Value::as_u64))
                    .max()
                    .unwrap_or(0);
                next_lm > existing_ts
            });
        if let (Some(models), Some(extra)) = (
            existing.get_mut("models").and_then(Value::as_array_mut),
            value.get("models").and_then(Value::as_array),
        ) {
            for model in extra {
                if let Some(id) = model.get("id").and_then(Value::as_str) {
                    if let Some(slot) = models
                        .iter_mut()
                        .find(|m| m.get("id").and_then(Value::as_str) == Some(id))
                    {
                        if replace_existing_models {
                            *slot = model.clone();
                        }
                    } else {
                        models.push(model.clone());
                    }
                }
            }
        }
        if replace_existing_models
            && let Some(next_lm) = value.get("lastModified").cloned()
            && let Some(obj) = existing.as_object_mut()
        {
            obj.insert("lastModified".to_owned(), next_lm);
        }
        merge_object(existing, value);
    }
}

pub fn read_version(root: &Path) -> Result<String, String> {
    let storage = Storage::new(root)?;
    let _pin = storage.pin_directory(Path::new(""), false)?;
    let bytes = storage
        .read_limited(&storage.root.join("VERSION"), 128)?
        .ok_or("缺少工具包 VERSION。")?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "VERSION 编码无效。")?;
    let value = text
        .lines()
        .find_map(|line| line.strip_prefix("cst-pilot "))
        .ok_or("VERSION 缺少工具包版本。")?;
    version(value)?;
    Ok(value.into())
}

pub fn validate_metadata(
    files: &BTreeMap<String, String>,
    root: &Path,
    target: &str,
) -> Result<(), String> {
    for path in [
        "cst-pilot.exe",
        SERVER_EXE_PATH,
        UPDATER_EXE_PATH,
        "VERSION",
        BUILD_INFO_PATH,
        LICENSE_PATH,
        THIRD_PARTY_NOTICES_PATH,
        PWSH_BOOTSTRAP_PATH,
        PWSH_EXE_REL_PATH,
        PWSH_CONFIG_REL_PATH,
        PWSH_MANIFEST_REL_PATH,
        "app/telemetry/timserver_1.crt",
        "app/telemetry/currency.json",
    ] {
        if !files.contains_key(path) {
            return Err("升级包缺少必需的程序、版本或许可文件。".into());
        }
    }
    if !files
        .keys()
        .any(|p| p.starts_with(&format!("{PWSH_RUNTIME_DIR}/Modules/")))
    {
        return Err("升级包缺少内置 PowerShell 7 运行时模块目录。".into());
    }
    if !files.contains_key(SYSTEM_PROMPT_REL_PATH)
        && !files.contains_key(LEGACY_SYSTEM_PROMPT_REL_PATH)
    {
        return Err("升级包缺少必需的程序、版本或许可文件。".into());
    }
    for default_cfg in DEFAULT_CONFIG_FILES {
        if !files.contains_key(*default_cfg) {
            return Err("升级包缺少必需的默认配置模板。".into());
        }
    }
    for font in REQUIRED_FONT_FILES {
        if !files.contains_key(*font) {
            return Err("升级包缺少必需的随包字体或许可文件。".into());
        }
    }
    for skill in REQUIRED_SKILL_NAMES {
        if !files.contains_key(&format!("app/skills/{skill}/SKILL.md")) {
            return Err("升级包缺少维护技能。".into());
        }
    }
    for req_lic in REQUIRED_APP_LICENSES {
        if !files.contains_key(*req_lic) {
            return Err("升级包缺少必需的第三方许可文件。".into());
        }
    }
    if read_version(root)? != target {
        return Err("升级包 VERSION 与签名清单不一致。".into());
    }
    let storage = Storage::new(root)?;
    let _pin = storage.pin_directory(Path::new("app"), false)?;
    let _docs_pin = storage.pin_directory(Path::new(DOCS_DIR), false)?;
    for non_empty_lic in [
        LICENSE_PATH,
        THIRD_PARTY_NOTICES_PATH,
        "app/fonts/LICENSE.txt",
        "app/fonts/JetBrainsMono-OFL.txt",
    ] {
        let lic_bytes = storage
            .read_limited(&root.join(non_empty_lic), 512 * 1024)?
            .ok_or("升级包缺少开源许可文件。")?;
        if lic_bytes.is_empty() {
            return Err("升级包开源许可文件不能为空。".into());
        }
    }
    for (lic_path, _) in files.iter().filter(|(p, _)| p.starts_with("app/licenses/")) {
        let lic_bytes = storage
            .read_limited(&root.join(lic_path), 512 * 1024)?
            .ok_or("升级包缺少第三方许可文件。")?;
        if lic_bytes.is_empty() {
            return Err("升级包第三方许可文件不能为空。".into());
        }
    }
    let _tools_pin = storage.pin_directory(Path::new("app/tools"), false)?;
    let pwsh_bytes = storage
        .read_limited(&root.join(PWSH_BOOTSTRAP_PATH), 512 * 1024)?
        .ok_or("升级包缺少只读 PowerShell 过渡占位脚本。")?;
    if pwsh_bytes.is_empty() {
        return Err("升级包只读 PowerShell 过渡占位脚本不能为空。".into());
    }
    let _pwsh_rt_pin = storage.pin_directory(Path::new(PWSH_RUNTIME_DIR), false)?;
    let cfg_bytes = storage
        .read_limited(&root.join(PWSH_CONFIG_REL_PATH), 64 * 1024)?
        .ok_or("升级包缺少内置 PowerShell 配置文件。")?;
    let cfg_val = crate::json::parse(&cfg_bytes)?;
    if cfg_val
        .get("DisableImplicitWinCompat")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Err("升级包内置 PowerShell 配置缺少 DisableImplicitWinCompat=true。".into());
    }
    let rt_manifest_bytes = storage
        .read_limited(&root.join(PWSH_MANIFEST_REL_PATH), 256 * 1024)?
        .ok_or("升级包缺少内置 PowerShell 运行时签名清单。")?;
    let signed_rt: SignedRuntimeManifest = serde_json::from_slice(&rt_manifest_bytes)
        .map_err(|_| "升级包内置 PowerShell 运行时签名清单格式无效。")?;
    if signed_rt.signature.trim().is_empty() {
        return Err("升级包内置 PowerShell 运行时签名清单缺少签名字段。".into());
    }
    let rt_payload: RuntimeManifestPayload = serde_json::from_str(&signed_rt.payload)
        .map_err(|_| "升级包内置 PowerShell 运行时清单载荷无效。")?;
    validate_manifest_payload(&rt_payload, PWSH_PROTOCOL_VERSION)?;
    let rt_prefix = format!("{PWSH_RUNTIME_DIR}/");
    let mut rt_files_in_sums = BTreeMap::new();
    for (rel, hash) in files {
        if let Some(sub) = rel.strip_prefix(&rt_prefix)
            && sub != "runtime-manifest.json"
        {
            rt_files_in_sums.insert(sub.to_owned(), hash.clone());
        }
    }
    if rt_files_in_sums.len() != rt_payload.files.len()
        || rt_payload
            .files
            .iter()
            .any(|(sub, entry)| rt_files_in_sums.get(sub) != Some(&entry.sha256))
    {
        return Err(
            "升级包内置 PowerShell 运行时文件集合或摘要与 runtime-manifest.json 不一致。".into(),
        );
    }
    let _defaults_pin = storage.pin_directory(Path::new("app/defaults"), false)?;
    for default_cfg in DEFAULT_CONFIG_FILES {
        let cfg_bytes = storage
            .read_limited(&root.join(default_cfg), 8 * 1024 * 1024)?
            .ok_or("升级包缺少默认配置模板。")?;
        let trimmed = cfg_bytes
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(&cfg_bytes);
        let parsed = crate::json::parse(trimmed)?;
        if !parsed.is_object() {
            return Err("升级包默认配置模板必须为 JSON 对象。".into());
        }
    }
    let bytes = storage
        .read_limited(&root.join(BUILD_INFO_PATH), 64 * 1024)?
        .ok_or("升级包缺少构建信息。")?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "升级构建信息无效。")?;
    if value.get("version").and_then(Value::as_str) != Some(target) {
        return Err("升级构建信息的版本不一致。".into());
    }
    let _fonts_pin = storage.pin_directory(Path::new("app/fonts"), false)?;
    for &rel in REQUIRED_FONT_FILES {
        let magic = if rel.ends_with(".ttf") {
            &[0, 1, 0, 0]
        } else if rel.ends_with(".otf") {
            b"OTTO"
        } else {
            continue;
        };
        let font_bytes = storage
            .read_limited(&root.join(rel), 32 * 1024 * 1024)?
            .ok_or("升级包缺少随包字体。")?;
        validate_sfnt_font_bytes(&font_bytes, magic)?;
    }
    Ok(())
}

pub fn available_space(root: &Path) -> Result<u64, String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::PCWSTR};
        let path: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
        let mut available = 0;
        // SAFETY: The path is NUL-terminated and `available` is writable; the other outputs are optional.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut available), None, None) }
            .map_err(|_| "无法读取升级目录所在卷的剩余空间。")?;
        Ok(available)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Err("软件内升级仅支持 Windows。".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_allows_only_canonical_agents_prompt_and_legacy_prompt() {
        assert_eq!(classify(SYSTEM_PROMPT_REL_PATH), Ok(Area::Program));
        assert_eq!(classify(LEGACY_SYSTEM_PROMPT_REL_PATH), Ok(Area::Program));
        assert!(classify("AGENTS.md").is_err());
        assert!(classify("app/AGENTS.md").is_err());
        assert!(classify("docs/AGENTS.md").is_err());
        assert!(classify("app/prompts/agents.md").is_err());
    }

    #[test]
    fn classify_accepts_all_locked_pwsh7_runtime_paths() {
        let lock_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/cst-pwsh/runtime.lock.json");
        let lock: Value =
            serde_json::from_slice(&std::fs::read(&lock_path).expect("read runtime.lock.json"))
                .expect("parse runtime.lock.json");
        for root_file in lock["expectedRootFiles"].as_array().unwrap() {
            let rel = format!(
                "{PWSH_RUNTIME_DIR}/{}",
                root_file.as_str().expect("root file str")
            );
            assert_eq!(classify(&rel), Ok(Area::Program), "classify {rel}");
        }
        for mod_file in lock["moduleFiles"].as_array().unwrap() {
            let sub = mod_file["path"].as_str().expect("module file path");
            let rel = format!("{PWSH_RUNTIME_DIR}/{sub}");
            assert_eq!(classify(&rel), Ok(Area::Program), "classify {rel}");
            let mut parent = Path::new(&rel).parent();
            while let Some(dir) = parent {
                let s = dir.to_string_lossy().replace('\\', "/");
                if s.is_empty() {
                    break;
                }
                assert!(
                    validate_release_dir_path(&s).is_ok(),
                    "validate_release_dir_path {s}"
                );
                parent = dir.parent();
            }
        }
        assert_eq!(classify(PWSH_MANIFEST_REL_PATH), Ok(Area::Program));
    }
}
