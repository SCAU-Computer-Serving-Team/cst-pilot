//! Verification and metadata contract for the bundled PowerShell 7.6 LTS runtime
//! located under `app/tools/pwsh/`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use cst_os::is_reparse_or_symlink;
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::manifest::{MAX_COMPILED_PUBLIC_KEY_BYTES, OFFICIAL_PUBLIC_KEY_B64, ReleaseKey};

/// Relative directory of the bundled PowerShell 7 runtime inside the kit root.
pub const PWSH_RUNTIME_DIR: &str = "app/tools/pwsh";
/// Relative path of the unified C# PowerShell 7 host binary inside the kit root.
pub const PWSH_EXE_REL_PATH: &str = "app/tools/pwsh/cst-pwsh.exe";
/// Relative path of the fixed PowerShell configuration file inside the kit root.
pub const PWSH_CONFIG_REL_PATH: &str = "app/tools/pwsh/powershell.config.json";
/// Relative path of the Ed25519-signed runtime directory manifest inside the kit root.
pub const PWSH_MANIFEST_REL_PATH: &str = "app/tools/pwsh/runtime-manifest.json";

/// Dedicated Ed25519 signature domain isolating PowerShell runtime manifests from app releases.
pub const PWSH_RUNTIME_DOMAIN: &[u8] = b"cst-pilot-pwsh-runtime-v1\n";
/// Current host <-> Rust sandbox NDJSON protocol version.
pub const PWSH_PROTOCOL_VERSION: u32 = 1;
/// Supported platform identifier for the bundled runtime.
pub const PWSH_RUNTIME_PLATFORM: &str = "win-x64";

/// Delimited `.rdata` marker prefix compiled into `cst-server.exe` for static pairing inspection.
pub const PWSH_RUNTIME_MARKER_PREFIX: &[u8] = b"CST_PWSH_RUNTIME_V1\n";
/// Fixed line delimiter terminating the compiled `.rdata` runtime marker.
pub const PWSH_RUNTIME_MARKER_END: &[u8] = b"\nEND_CST_PWSH_RUNTIME_V1\n";

/// Built-in official runtime Ed25519 verifying key (independent of OTA enable/disable settings).
pub const OFFICIAL_RUNTIME_PUBLIC_KEY_B64: &str = OFFICIAL_PUBLIC_KEY_B64;

pub const MAX_RUNTIME_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_RUNTIME_FILES: usize = 512;
pub const MAX_RUNTIME_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_RUNTIME_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_RUNTIME_DIR_DEPTH: usize = 6;

const REQUIRED_RUNTIME_FILES: &[&str] = &["cst-pwsh.exe", "powershell.config.json"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedRuntimeManifest {
    pub payload: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeFileEntry {
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeManifestPayload {
    pub schema_version: u32,
    pub runtime_version: String,
    pub platform: String,
    pub protocol_version: u32,
    pub trim_profile: String,
    pub files: BTreeMap<String, RuntimeFileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPwshRuntime {
    pub root_dir: PathBuf,
    pub exe_path: PathBuf,
    pub runtime_version: String,
    pub protocol_version: u32,
    pub trim_profile: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub unsigned_dev: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledRuntimeMarker {
    pub key_fingerprint: String,
    pub platform: String,
    pub protocol_version: u32,
    pub dev_exempt: bool,
}

/// Resolves the runtime Ed25519 verifying key from `CST_PWSH_RUNTIME_PUBLIC_KEY`,
/// falling back to [`OFFICIAL_RUNTIME_PUBLIC_KEY_B64`] independently of OTA settings.
pub fn compiled_runtime_key_from_opt(public_key_env: Option<&str>) -> Result<ReleaseKey, String> {
    if let Some(raw) = public_key_env.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.len() > MAX_COMPILED_PUBLIC_KEY_BYTES
            || !raw.bytes().all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err("构建中的 PowerShell 运行时公钥长度或字符无效。".into());
        }
        let bytes = STANDARD
            .decode(raw)
            .map_err(|_| "构建中的 PowerShell 运行时公钥无效。")?;
        if STANDARD.encode(&bytes) != raw {
            return Err("构建中的 PowerShell 运行时公钥必须为标准 Base64 编码。".into());
        }
        return ReleaseKey::from_bytes(
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| "构建中的 PowerShell 运行时公钥无效。")?,
        );
    }
    let bytes = STANDARD
        .decode(OFFICIAL_RUNTIME_PUBLIC_KEY_B64)
        .map_err(|_| "内置官方 PowerShell 运行时公钥无效。")?;
    ReleaseKey::from_bytes(
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| "内置官方 PowerShell 运行时公钥无效。")?,
    )
}

pub fn compiled_runtime_key() -> Result<ReleaseKey, String> {
    compiled_runtime_key_from_opt(option_env!("CST_PWSH_RUNTIME_PUBLIC_KEY"))
}

pub const fn compiled_allow_unsigned_dev() -> bool {
    cfg!(debug_assertions)
        || matches!(option_env!("CST_PWSH_ALLOW_UNSIGNED_DEV"), Some(v) if matches!(v.as_bytes(), b"1"))
}

/// Formats the canonical `.rdata` runtime pairing marker embedded into `cst-server.exe`.
pub fn format_runtime_marker(
    key_fingerprint: &str,
    platform: &str,
    protocol_version: u32,
    dev_exempt: bool,
) -> Vec<u8> {
    let dev = if dev_exempt { 1 } else { 0 };
    format!(
        "{}key_fingerprint={key_fingerprint}\nplatform={platform}\nprotocol={protocol_version}\ndev_exempt={dev}{}",
        std::str::from_utf8(PWSH_RUNTIME_MARKER_PREFIX).unwrap(),
        std::str::from_utf8(PWSH_RUNTIME_MARKER_END).unwrap(),
    )
    .into_bytes()
}

/// Signs a validated [`RuntimeManifestPayload`] with `PWSH_RUNTIME_DOMAIN`, returning formatted JSON bytes.
pub fn build_signed_runtime_manifest(
    payload: &RuntimeManifestPayload,
    signing_key: &SigningKey,
) -> Result<Vec<u8>, String> {
    validate_manifest_payload(payload, payload.protocol_version)?;
    let payload_str =
        serde_json::to_string(payload).map_err(|_| "运行时清单载荷序列化失败。".to_owned())?;
    let mut message = Vec::with_capacity(PWSH_RUNTIME_DOMAIN.len() + payload_str.len());
    message.extend_from_slice(PWSH_RUNTIME_DOMAIN);
    message.extend_from_slice(payload_str.as_bytes());
    let sig = signing_key.sign(&message);
    let envelope = SignedRuntimeManifest {
        payload: payload_str,
        signature: STANDARD.encode(sig.to_bytes()),
    };
    let mut bytes = serde_json::to_vec_pretty(&envelope)
        .map_err(|_| "运行时签名清单序列化失败。".to_owned())?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Builds a minimal valid set of `app/tools/pwsh/*` files (with signed `runtime-manifest.json`)
/// for synthetic update-package integration tests.
pub fn synthetic_pwsh_runtime_files(
    exe_bytes: Vec<u8>,
    signing_key: &SigningKey,
) -> BTreeMap<String, Vec<u8>> {
    let config_bytes = br#"{"DisableImplicitWinCompat":true}
"#
    .to_vec();
    let mod_bytes = b"@{ ModuleVersion = '1.0.0' }\n".to_vec();
    let raw = BTreeMap::from([
        ("cst-pwsh.exe".to_owned(), exe_bytes),
        ("powershell.config.json".to_owned(), config_bytes),
        ("Modules/CimCmdlets/CimCmdlets.psd1".to_owned(), mod_bytes),
    ]);
    let manifest_files: BTreeMap<String, RuntimeFileEntry> = raw
        .iter()
        .map(|(rel, bytes)| {
            (
                rel.clone(),
                RuntimeFileEntry {
                    bytes: bytes.len() as u64,
                    sha256: format!("{:x}", Sha256::digest(bytes)),
                },
            )
        })
        .collect();
    let payload = RuntimeManifestPayload {
        schema_version: 1,
        runtime_version: "7.6.11-test".to_owned(),
        platform: PWSH_RUNTIME_PLATFORM.to_owned(),
        protocol_version: PWSH_PROTOCOL_VERSION,
        trim_profile: "balanced".to_owned(),
        files: manifest_files,
    };
    let manifest_bytes =
        build_signed_runtime_manifest(&payload, signing_key).expect("sign synthetic runtime");
    let mut out = BTreeMap::new();
    for (rel, bytes) in raw {
        out.insert(format!("{PWSH_RUNTIME_DIR}/{rel}"), bytes);
    }
    out.insert(PWSH_MANIFEST_REL_PATH.to_owned(), manifest_bytes);
    out
}

/// Parses a `CST_PWSH_RUNTIME_V1` `.rdata` marker payload (excluding prefix and end delimiter).
pub fn parse_runtime_marker_body(body: &str) -> Result<CompiledRuntimeMarker, String> {
    let mut key_fingerprint = None;
    let mut platform = None;
    let mut protocol_version = None;
    let mut dev_exempt = None;
    let mut fields = BTreeSet::new();

    for line in body.lines() {
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("运行时编译期标记格式无效：{line}"));
        };
        if !fields.insert(k) {
            return Err(format!("运行时编译期标记包含重复字段：{k}"));
        }
        match k {
            "key_fingerprint" => key_fingerprint = Some(v.to_owned()),
            "platform" => platform = Some(v.to_owned()),
            "protocol" => {
                let parsed = v
                    .parse::<u32>()
                    .map_err(|_| format!("运行时协议版本号无效：{v}"))?;
                protocol_version = Some(parsed);
            }
            "dev_exempt" => match v {
                "0" => dev_exempt = Some(false),
                "1" => dev_exempt = Some(true),
                _ => return Err(format!("运行时开发豁免标记无效：{v}")),
            },
            _ => return Err(format!("运行时编译期标记包含未知字段：{k}")),
        }
    }

    let key_fingerprint = key_fingerprint.ok_or("运行时编译期标记缺少 key_fingerprint。")?;
    if key_fingerprint.len() != 16 || !key_fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("运行时编译期标记 key_fingerprint 无效。".into());
    }
    Ok(CompiledRuntimeMarker {
        key_fingerprint,
        platform: platform.ok_or("运行时编译期标记缺少 platform。")?,
        protocol_version: protocol_version.ok_or("运行时编译期标记缺少 protocol。")?,
        dev_exempt: dev_exempt.ok_or("运行时编译期标记缺少 dev_exempt。")?,
    })
}

/// Extracts and parses the single `CST_PWSH_RUNTIME_V1` marker from binary bytes or `.rdata` ranges.
pub fn extract_single_runtime_marker(slices: &[&[u8]]) -> Result<CompiledRuntimeMarker, String> {
    let mut found = Vec::new();
    for slice in slices {
        let mut offset = 0usize;
        while let Some(pos) = find_subslice(&slice[offset..], PWSH_RUNTIME_MARKER_PREFIX) {
            let start = offset + pos + PWSH_RUNTIME_MARKER_PREFIX.len();
            let rest = &slice[start..];
            if let Some(end_rel) = find_subslice(rest, PWSH_RUNTIME_MARKER_END) {
                let body = std::str::from_utf8(&rest[..end_rel])
                    .map_err(|_| "运行时编译期标记不是有效 UTF-8。")?;
                found.push(parse_runtime_marker_body(body)?);
                offset = start + end_rel + PWSH_RUNTIME_MARKER_END.len();
            } else {
                break;
            }
        }
    }
    match found.len() {
        0 => Err("服务端缺少编译期 PowerShell 运行时配对标记（CST_PWSH_RUNTIME_V1）。".into()),
        1 => Ok(found.remove(0)),
        _ => Err("服务端包含多处 PowerShell 运行时配对标记。".into()),
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Verifies `app/tools/pwsh/` against the compiled-in runtime Ed25519 trust root and protocol version.
pub fn verify_pwsh_runtime(kit_root: &Path) -> Result<VerifiedPwshRuntime, String> {
    let key = compiled_runtime_key()?;
    verify_pwsh_runtime_with_options(
        kit_root,
        &key,
        PWSH_PROTOCOL_VERSION,
        compiled_allow_unsigned_dev(),
    )
}

fn path_is_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| is_reparse_or_symlink(&meta))
}

/// Verifies `app/tools/pwsh/` with explicit key, expected protocol version, and dev-exemption flag.
pub fn verify_pwsh_runtime_with_options(
    kit_root: &Path,
    key: &ReleaseKey,
    expected_protocol: u32,
    allow_unsigned_dev: bool,
) -> Result<VerifiedPwshRuntime, String> {
    let app_dir = kit_root.join("app");
    let tools_dir = app_dir.join("tools");
    let runtime_dir = kit_root.join(PWSH_RUNTIME_DIR);

    for ancestor in [&app_dir, &tools_dir, &runtime_dir] {
        if path_is_reparse(ancestor) {
            return Err(format!(
                "内置 PowerShell 运行时路径包含符号链接或目录重解析点：{}。",
                ancestor.display()
            ));
        }
    }
    if !runtime_dir.is_dir() {
        return Err("工具包缺少内置 PowerShell 7 运行时目录（app/tools/pwsh）。".into());
    }

    let manifest_path = kit_root.join(PWSH_MANIFEST_REL_PATH);
    if path_is_reparse(&manifest_path) {
        return Err("内置 PowerShell 运行时签名清单为非法链接。".into());
    }

    let has_manifest = manifest_path
        .try_exists()
        .map_err(|e| format!("无法检查 PowerShell 运行时签名清单：{e}"))?;
    if !has_manifest {
        if !allow_unsigned_dev {
            return Err(
                "内置 PowerShell 运行时缺少签名清单（app/tools/pwsh/runtime-manifest.json）。"
                    .into(),
            );
        }
        return verify_unsigned_dev_runtime(&runtime_dir, expected_protocol);
    }

    let manifest_bytes = read_bounded_file(&manifest_path, MAX_RUNTIME_MANIFEST_BYTES as u64)?;
    let signed: SignedRuntimeManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| "内置 PowerShell 运行时签名清单格式无效。".to_owned())?;
    key.verify_domain_signature(
        PWSH_RUNTIME_DOMAIN,
        signed.payload.as_bytes(),
        &signed.signature,
    )
    .map_err(|_| "内置 PowerShell 运行时 Ed25519 签名验证失败。".to_owned())?;

    let payload = parse_manifest_payload(&signed.payload, expected_protocol)?;

    let actual_files = scan_runtime_files(&runtime_dir)?;
    if actual_files.len() != payload.files.len() {
        let missing: Vec<&str> = payload
            .files
            .keys()
            .filter(|k| !actual_files.contains_key(*k))
            .map(String::as_str)
            .collect();
        let extra: Vec<&str> = actual_files
            .keys()
            .filter(|k| !payload.files.contains_key(*k))
            .map(String::as_str)
            .collect();
        return Err(format!(
            "内置 PowerShell 运行时文件集合与签名清单不一致（缺失 {} 项，多余 {} 项）。",
            missing.len(),
            extra.len()
        ));
    }

    let mut total_bytes = 0u64;
    for (rel, expected) in &payload.files {
        let Some(actual) = actual_files.get(rel) else {
            return Err(format!("内置 PowerShell 运行时缺少受签名文件：{rel}。"));
        };
        if actual.bytes != expected.bytes || actual.sha256 != expected.sha256 {
            return Err(format!("内置 PowerShell 运行时文件完整性校验失败：{rel}。"));
        }
        total_bytes = total_bytes.saturating_add(actual.bytes);
    }

    Ok(VerifiedPwshRuntime {
        exe_path: runtime_dir.join("cst-pwsh.exe"),
        root_dir: runtime_dir,
        runtime_version: payload.runtime_version,
        protocol_version: payload.protocol_version,
        trim_profile: payload.trim_profile,
        file_count: actual_files.len(),
        total_bytes,
        unsigned_dev: false,
    })
}

fn verify_unsigned_dev_runtime(
    runtime_dir: &Path,
    expected_protocol: u32,
) -> Result<VerifiedPwshRuntime, String> {
    let actual_files = scan_runtime_files(runtime_dir)?;
    for req in REQUIRED_RUNTIME_FILES {
        if !actual_files.contains_key(*req) {
            return Err(format!("开发态内置 PowerShell 运行时缺少必需文件：{req}。"));
        }
    }
    if !actual_files.keys().any(|k| k.starts_with("Modules/")) {
        return Err("开发态内置 PowerShell 运行时缺少 Modules 目录。".into());
    }
    let total_bytes = actual_files.values().map(|e| e.bytes).sum();
    Ok(VerifiedPwshRuntime {
        exe_path: runtime_dir.join("cst-pwsh.exe"),
        root_dir: runtime_dir.to_path_buf(),
        runtime_version: "dev-unsigned".to_owned(),
        protocol_version: expected_protocol,
        trim_profile: "balanced".to_owned(),
        file_count: actual_files.len(),
        total_bytes,
        unsigned_dev: true,
    })
}

pub fn parse_manifest_payload(
    raw: &str,
    expected_protocol: u32,
) -> Result<RuntimeManifestPayload, String> {
    let payload = serde_json::from_value(cst_os::parse_strict_json(raw.as_bytes())?)
        .map_err(|_| "内置 PowerShell 运行时清单载荷字段无效。".to_owned())?;
    validate_manifest_payload(&payload, expected_protocol)?;
    Ok(payload)
}

pub fn validate_manifest_payload(
    payload: &RuntimeManifestPayload,
    expected_protocol: u32,
) -> Result<(), String> {
    if payload.schema_version != 1 {
        return Err(format!(
            "不支持的 PowerShell 运行时清单版本：{}。",
            payload.schema_version
        ));
    }
    if payload.runtime_version.trim().is_empty() || payload.runtime_version.len() > 64 {
        return Err("PowerShell 运行时版本号无效。".into());
    }
    if payload.platform != PWSH_RUNTIME_PLATFORM {
        return Err(format!(
            "PowerShell 运行时平台不匹配（期望 {}，实际 {}）。",
            PWSH_RUNTIME_PLATFORM, payload.platform
        ));
    }
    if payload.protocol_version != expected_protocol {
        return Err(format!(
            "PowerShell 运行时宿主协议版本不兼容（服务端期望 {}，组件为 {}）。",
            expected_protocol, payload.protocol_version
        ));
    }
    if !matches!(payload.trim_profile.as_str(), "balanced" | "conservative") {
        return Err(format!(
            "PowerShell 运行时裁剪档位无效：{}。",
            payload.trim_profile
        ));
    }
    if payload.files.is_empty() || payload.files.len() > MAX_RUNTIME_FILES {
        return Err("PowerShell 运行时文件数量超出允许范围。".into());
    }
    for req in REQUIRED_RUNTIME_FILES {
        if !payload.files.contains_key(*req) {
            return Err(format!("PowerShell 运行时清单缺少必需文件：{req}。"));
        }
    }
    if !payload.files.keys().any(|p| p.starts_with("Modules/")) {
        return Err("PowerShell 运行时清单缺少 Modules 目录。".into());
    }
    let mut lower_seen = BTreeSet::new();
    let mut total_bytes = 0u64;
    for (rel, entry) in &payload.files {
        validate_relative_runtime_path(rel)?;
        if !lower_seen.insert(rel.to_lowercase()) {
            return Err(format!("PowerShell 运行时清单存在大小写冲突路径：{rel}。"));
        }
        if entry.bytes > MAX_RUNTIME_FILE_BYTES {
            return Err(format!("PowerShell 运行时文件体积超限：{rel}。"));
        }
        if entry.sha256.len() != 64
            || !entry
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(format!("PowerShell 运行时文件摘要格式无效：{rel}。"));
        }
        total_bytes = total_bytes.saturating_add(entry.bytes);
    }
    if total_bytes > MAX_RUNTIME_TOTAL_BYTES {
        return Err("PowerShell 运行时总大小超过上限。".into());
    }
    Ok(())
}

/// Recursively scans `runtime_dir`, computing exact byte size and lowercase SHA-256 for every
/// regular file (excluding `runtime-manifest.json`), while rejecting links, path traversal,
/// case collisions, and oversized files.
pub fn scan_runtime_files(
    runtime_dir: &Path,
) -> Result<BTreeMap<String, RuntimeFileEntry>, String> {
    if path_is_reparse(runtime_dir) || !runtime_dir.is_dir() {
        return Err("PowerShell 运行时目录无效或包含重解析点。".into());
    }
    let mut out = BTreeMap::new();
    let mut lower_seen = BTreeSet::new();
    let mut total_bytes = 0u64;
    walk_runtime_dir(
        runtime_dir,
        runtime_dir,
        0,
        &mut out,
        &mut lower_seen,
        &mut total_bytes,
    )?;
    Ok(out)
}

fn walk_runtime_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut BTreeMap<String, RuntimeFileEntry>,
    lower_seen: &mut BTreeSet<String>,
    total_bytes: &mut u64,
) -> Result<(), String> {
    if depth > MAX_RUNTIME_DIR_DEPTH {
        return Err("PowerShell 运行时目录嵌套层级超限。".into());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("无法遍历 PowerShell 运行时目录 {}：{e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取运行时目录项失败：{e}"))?;
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("读取运行时文件元数据失败：{e}"))?;
        if is_reparse_or_symlink(&meta) {
            return Err(format!(
                "PowerShell 运行时目录包含禁止的符号链接或重解析点：{}。",
                path.display()
            ));
        }
        if meta.is_dir() {
            walk_runtime_dir(root, &path, depth + 1, out, lower_seen, total_bytes)?;
            continue;
        }
        if !meta.is_file() {
            return Err(format!(
                "PowerShell 运行时包含非普通文件：{}。",
                path.display()
            ));
        }

        let rel = path
            .strip_prefix(root)
            .map_err(|_| "运行时文件路径越界。".to_owned())?
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "runtime-manifest.json" {
            continue;
        }
        validate_relative_runtime_path(&rel)?;
        if !lower_seen.insert(rel.to_lowercase()) {
            return Err(format!("PowerShell 运行时存在大小写冲突文件：{rel}。"));
        }
        if out.len() >= MAX_RUNTIME_FILES {
            return Err("PowerShell 运行时文件总数超过上限。".into());
        }
        let len = meta.len();
        if len > MAX_RUNTIME_FILE_BYTES {
            return Err(format!("PowerShell 运行时单文件超限：{rel}。"));
        }
        *total_bytes = total_bytes.saturating_add(len);
        if *total_bytes > MAX_RUNTIME_TOTAL_BYTES {
            return Err("PowerShell 运行时目录总大小超过上限。".into());
        }
        let sha256 = hash_regular_file(&path, len)?;
        out.insert(rel, RuntimeFileEntry { bytes: len, sha256 });
    }
    Ok(())
}

fn validate_relative_runtime_path(rel: &str) -> Result<(), String> {
    if rel.eq_ignore_ascii_case("runtime-manifest.json")
        || rel.matches('/').count() > MAX_RUNTIME_DIR_DEPTH
        || crate::layout::classify(&format!("{PWSH_RUNTIME_DIR}/{rel}")).is_err()
    {
        return Err(format!("PowerShell 运行时相对路径非法：{rel}。"));
    }
    Ok(())
}

fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("无法读取文件 {}：{e}", path.display()))?;
    if !meta.is_file() || meta.len() > max_bytes {
        return Err(format!("文件 {} 不存在或超过大小上限。", path.display()));
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .map_err(|e| format!("无法打开文件 {}：{e}", path.display()))?
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取文件 {} 失败：{e}", path.display()))?;
    if buf.len() as u64 > max_bytes {
        return Err(format!("文件 {} 超过大小上限。", path.display()));
    }
    Ok(buf)
}

fn hash_regular_file(path: &Path, expected_len: u64) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|e| format!("无法打开运行时文件 {}：{e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut read_total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取运行时文件 {} 失败：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        read_total = read_total.saturating_add(n as u64);
        if read_total > MAX_RUNTIME_FILE_BYTES {
            return Err(format!("运行时文件 {} 超出允许大小。", path.display()));
        }
        hasher.update(&buf[..n]);
    }
    if read_total != expected_len {
        return Err(format!(
            "运行时文件 {} 在校验期间发生变化。",
            path.display()
        ));
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_keypair(seed: u8) -> (SigningKey, ReleaseKey) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let rk = ReleaseKey::from_bytes(&sk.verifying_key().to_bytes()).unwrap();
        (sk, rk)
    }

    fn sign_dir(dir: &Path, sk: &SigningKey, protocol: u32) {
        let files = scan_runtime_files(dir).unwrap();
        let payload = RuntimeManifestPayload {
            schema_version: 1,
            runtime_version: "7.6.11-cst.1".to_owned(),
            platform: PWSH_RUNTIME_PLATFORM.to_owned(),
            protocol_version: protocol,
            trim_profile: "balanced".to_owned(),
            files,
        };
        let payload_str = serde_json::to_string(&payload).unwrap();
        let mut msg = PWSH_RUNTIME_DOMAIN.to_vec();
        msg.extend_from_slice(payload_str.as_bytes());
        let sig = sk.sign(&msg);
        let env = SignedRuntimeManifest {
            payload: payload_str,
            signature: STANDARD.encode(sig.to_bytes()),
        };
        fs::write(
            dir.join("runtime-manifest.json"),
            serde_json::to_vec_pretty(&env).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn signed_runtime_verifies_and_rejects_tamper_extra_wrong_key_and_protocol() {
        let root = std::env::temp_dir().join(format!("cst-pwsh-rt-{}", uuid::Uuid::new_v4()));
        let rt_dir = root.join(PWSH_RUNTIME_DIR);
        fs::create_dir_all(rt_dir.join("Modules/CimCmdlets")).unwrap();
        fs::write(rt_dir.join("cst-pwsh.exe"), b"MZ-fake-host").unwrap();
        fs::write(rt_dir.join("powershell.config.json"), b"{}").unwrap();
        fs::write(rt_dir.join("Modules/CimCmdlets/CimCmdlets.psd1"), b"@{}").unwrap();

        let (sk, rk) = test_keypair(7);
        let (_, wrong_rk) = test_keypair(9);

        // Unsigned fails when allow_unsigned_dev = false, succeeds when true
        assert!(verify_pwsh_runtime_with_options(&root, &rk, 1, false).is_err());
        let dev_ok = verify_pwsh_runtime_with_options(&root, &rk, 1, true).unwrap();
        assert!(dev_ok.unsigned_dev);

        // Signed verifies cleanly
        sign_dir(&rt_dir, &sk, 1);
        let verified = verify_pwsh_runtime_with_options(&root, &rk, 1, false).unwrap();
        assert!(!verified.unsigned_dev);
        assert_eq!(verified.file_count, 3);
        assert_eq!(verified.protocol_version, 1);

        // Wrong key fails even with allow_unsigned_dev = true
        assert!(verify_pwsh_runtime_with_options(&root, &wrong_rk, 1, true).is_err());

        // Protocol mismatch fails
        assert!(verify_pwsh_runtime_with_options(&root, &rk, 2, false).is_err());

        // Extra file fails
        fs::write(rt_dir.join("extra.dll"), b"evil").unwrap();
        assert!(verify_pwsh_runtime_with_options(&root, &rk, 1, false).is_err());
        fs::remove_file(rt_dir.join("extra.dll")).unwrap();

        // Tampered file fails even when allow_unsigned_dev = true
        fs::write(rt_dir.join("cst-pwsh.exe"), b"MZ-tampered").unwrap();
        assert!(verify_pwsh_runtime_with_options(&root, &rk, 1, true).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_file_paths_use_the_same_rules_as_release_packages() {
        for invalid in [
            "Modules/../a",
            "Modules/AUX.txt",
            "Modules/module. ",
            "Modules/名.",
            "runtime-MANIFEST.json",
            "a/b/c/d/e/f/g/h",
            "Modules/ab:cd",
        ] {
            assert!(
                validate_relative_runtime_path(invalid).is_err(),
                "{invalid}"
            );
        }
        assert!(validate_relative_runtime_path("Modules/PSReadLine/.signature.p7s").is_ok());
        assert!(
            parse_manifest_payload(r#"{"files":{"a":1,"a":2}}"#, 1)
                .unwrap_err()
                .contains("重复")
        );
    }

    #[test]
    fn runtime_marker_roundtrips_and_rejects_duplicates() {
        assert!(parse_runtime_marker_body(
            "key_fingerprint=146afb5bf759af97\nplatform=win-x64\nprotocol=1\ndev_exempt=1\ndev_exempt=0"
        ).is_err());
        let marker = format!(
            "{}key_fingerprint=146afb5bf759af97\nplatform=win-x64\nprotocol=1\ndev_exempt=0{}",
            std::str::from_utf8(PWSH_RUNTIME_MARKER_PREFIX).unwrap(),
            std::str::from_utf8(PWSH_RUNTIME_MARKER_END).unwrap(),
        );
        let parsed = extract_single_runtime_marker(&[marker.as_bytes()]).unwrap();
        assert_eq!(parsed.key_fingerprint, "146afb5bf759af97");
        assert_eq!(parsed.platform, "win-x64");
        assert_eq!(parsed.protocol_version, 1);
        assert!(!parsed.dev_exempt);

        let doubled = format!("{marker}{marker}");
        assert!(extract_single_runtime_marker(&[doubled.as_bytes()]).is_err());
    }
}
