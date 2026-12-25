use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
use std::process::Command;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use cst_updater::layout::{
    BUILD_INFO_PATH, LICENSE_PATH, PWSH_BOOTSTRAP_PATH, REQUIRED_APP_LICENSES, REQUIRED_FONT_FILES,
    SERVER_EXE_PATH, SHA256SUMS_PATH, THIRD_PARTY_NOTICES_PATH, UPDATER_EXE_PATH,
};
use cst_updater::manifest::{
    Archive, MANIFEST_DOMAIN, OFFICIAL_BETA_MANIFEST_URL, OFFICIAL_MANIFEST_URL,
    OFFICIAL_PUBLIC_KEY_B64, ReleaseKey, ReleaseManifest, SUMS_DOMAIN, SignedManifest,
    UPDATE_ROOT_MARKER_PREFIX, format_update_root_marker, is_disabled_update_sentinel,
    validate_release_url,
};
use cst_updater::pwsh_runtime::{
    MAX_RUNTIME_FILE_BYTES, MAX_RUNTIME_MANIFEST_BYTES, PWSH_CONFIG_REL_PATH, PWSH_EXE_REL_PATH,
    PWSH_MANIFEST_REL_PATH, PWSH_PROTOCOL_VERSION, PWSH_RUNTIME_DIR, PWSH_RUNTIME_DOMAIN,
    PWSH_RUNTIME_PLATFORM, RuntimeFileEntry, RuntimeManifestPayload, SignedRuntimeManifest,
    build_signed_runtime_manifest, compiled_runtime_key_from_opt, extract_single_runtime_marker,
    parse_manifest_payload, scan_runtime_files, verify_pwsh_runtime_with_options,
};
#[cfg(windows)]
use cst_updater::verify::VerifiedPackage;
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

pub const DEFAULT_PUBLIC_BASE_URL: &str = "https://www.cstoa.top/api/agent/releases";
pub const DEFAULT_SSH_REMOTE_PORT: u16 = 8787;
pub const ENV_MANIFEST_URL: &str = "CST_UPDATE_MANIFEST_URL";
pub const ENV_PUBLIC_KEY: &str = "CST_UPDATE_PUBLIC_KEY";
pub const ENV_PWSH_RUNTIME_PUBLIC_KEY: &str = "CST_PWSH_RUNTIME_PUBLIC_KEY";
pub const ENV_PRIVATE_KEY_FILE: &str = "CST_RELEASE_PRIVATE_KEY_FILE";
pub const ENV_ADMIN_TOKEN: &str = "CST_RELEASE_ADMIN_TOKEN";
const MAX_SERVER_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SHA256SUMS_BYTES: u64 = 6 * 1024 * 1024;
const MAX_ADMIN_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_PUBLIC_MANIFEST_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistChannel {
    Stable,
    Beta,
    Disabled,
}

impl DistChannel {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Self::Stable),
            "beta" => Ok(Self::Beta),
            "disabled" | "none" | "off" => Ok(Self::Disabled),
            other => Err(format!(
                "不支持的 --channel：{other}（仅允许 stable、beta 或 disabled）。"
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateBuildConfig {
    pub manifest_url: String,
    pub public_key_b64: String,
    pub public_key_fingerprint: String,
}

/// Trusted build provenance emitted by `xtask dist` on the keyless build host after compiling
/// and executing `cst-updater.exe --key-fingerprint` + `cst-server.exe --key-fingerprint`.
/// Consumed offline by `xtask sign-release` without executing any untrusted binary under the
/// signing account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildAttestation {
    pub schema_version: u32,
    pub version: String,
    pub platform: String,
    pub built_at: String,
    pub git_commit: String,
    pub update_enabled: bool,
    pub manifest_url: String,
    pub update_public_key_fingerprint: String,
    pub verified_key_probe: bool,
    pub archive_filename: String,
    pub archive_size: u64,
    pub archive_sha256: String,
    pub unpacked_size: u64,
    pub sha256_sums_sha256: String,
    pub updater_exe_sha256: String,
    pub server_exe_sha256: String,
}

fn is_lower_hex_len(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Writes the keyless build attestation JSON and returns its exact 64-char SHA-256 digest
/// for out-of-band pinning via `sign-release --expected-attestation-sha256`.
pub fn write_build_attestation(
    path: &Path,
    attestation: &BuildAttestation,
) -> Result<String, String> {
    if !is_lower_hex_len(&attestation.git_commit, 40) {
        return Err("构建证明 gitCommit 必须为 40 位小写十六进制提交哈希。".into());
    }
    let parsed_url = validate_release_url(&attestation.manifest_url)?;
    if parsed_url.query().is_some() || parsed_url.fragment().is_some() {
        return Err("构建证明 manifestUrl 不允许包含查询参数或片段。".into());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建构建证明目录 {}：{e}", parent.display()))?;
    }
    let mut bytes =
        serde_json::to_vec_pretty(attestation).map_err(|_| "构建证明序列化失败。".to_owned())?;
    bytes.push(b'\n');
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    fs::write(path, &bytes).map_err(|e| format!("无法写入构建证明 {}：{e}", path.display()))?;
    Ok(sha256)
}

fn read_and_verify_build_attestation(
    path: &Path,
    expected_sha256: &str,
) -> Result<BuildAttestation, String> {
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if !is_lower_hex_len(&expected, 64) {
        return Err("--expected-attestation-sha256 必须为 64 位小写十六进制 SHA-256 摘要。".into());
    }
    let bytes = read_bounded_regular_file(path, 256 * 1024, "构建证明")?;
    let actual = format!("{:x}", Sha256::digest(&bytes));
    if actual != expected {
        return Err(format!(
            "构建证明 SHA-256（{actual}）与命令行指定摘要（{expected}）不一致，拒绝信任该构建记录。"
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| "构建证明 JSON 格式或字段类型无效。".to_owned())
}

pub fn parse_canonical_public_key(raw_b64: &str) -> Result<(ReleaseKey, [u8; 32], String), String> {
    let trimmed = raw_b64.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("升级公钥不能为空且必须为 44 字符标准 Base64。".into());
    }
    let decoded = STANDARD
        .decode(trimmed)
        .map_err(|_| "升级公钥 Base64 解码失败。".to_owned())?;
    if STANDARD.encode(&decoded) != trimmed {
        return Err("升级公钥必须使用标准带填充 Base64 编码。".into());
    }
    let arr: [u8; 32] = decoded
        .as_slice()
        .try_into()
        .map_err(|_| "升级公钥必须为 32 字节 Ed25519 公钥。".to_owned())?;
    let key = ReleaseKey::from_bytes(&arr)?;
    let fp = public_key_fingerprint(&arr);
    Ok((key, arr, fp))
}

pub fn public_key_fingerprint(public_key_bytes: &[u8; 32]) -> String {
    let hex = format!("{:x}", Sha256::digest(public_key_bytes));
    hex[..16].to_owned()
}

#[cfg(any(windows, test))]
fn verify_probe_command(mut cmd: Command, label: &str, expected_fp: &str) -> Result<(), String> {
    let output = cmd
        .output()
        .map_err(|e| format!("无法执行 {label} --key-fingerprint：{e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{label} 公钥自检失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let actual_fp = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if actual_fp != expected_fp {
        return Err(format!(
            "{label} 实际编译内嵌公钥指纹（{actual_fp}）与预期（{expected_fp}）不一致，拒绝继续。"
        ));
    }
    Ok(())
}

/// Executes packaged `app/cst-updater.exe --key-fingerprint` and `app/cst-server.exe --key-fingerprint`
/// to prove both binaries actually verify updates with the expected compiled-in Ed25519 key.
pub fn verify_binaries_key_fingerprint(dist_dir: &Path, expected_fp: &str) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = (dist_dir, expected_fp);
        Err(
            "校验 windows-x86_64 发行二进制内嵌公钥必须在 Windows 环境运行 app/cst-updater.exe 与 app/cst-server.exe --key-fingerprint。"
                .into(),
        )
    }
    #[cfg(windows)]
    {
        for rel in [UPDATER_EXE_PATH, SERVER_EXE_PATH] {
            let mut cmd = isolated_probe_command(dist_dir, rel);
            cmd.arg("--key-fingerprint");
            verify_probe_command(cmd, rel, expected_fp)?;
        }
        Ok(())
    }
}

/// Verifies that a `--channel disabled` build genuinely compiled out online update capability in
/// both `app/cst-updater.exe` and `app/cst-server.exe` (both statically in `.rdata` and via
/// `--key-fingerprint` probe on Windows).
pub fn verify_binaries_update_disabled(dist_dir: &Path) -> Result<(), String> {
    let disabled_marker = format_update_root_marker("disabled", "disabled");
    for rel in [UPDATER_EXE_PATH, SERVER_EXE_PATH] {
        let bytes = read_bounded_regular_file(&dist_dir.join(rel), MAX_SERVER_ARCHIVE_BYTES, rel)?;
        verify_pe64_rdata_single_root_marker(&bytes, &disabled_marker, rel, "disabled")?;
    }
    #[cfg(not(windows))]
    {
        Err(
            "校验 windows-x86_64 禁用更新发行二进制必须在 Windows 环境执行 app/cst-updater.exe 与 app/cst-server.exe --key-fingerprint 探针。"
                .into(),
        )
    }
    #[cfg(windows)]
    {
        for rel in [UPDATER_EXE_PATH, SERVER_EXE_PATH] {
            let mut cmd = isolated_probe_command(dist_dir, rel);
            let out = cmd
                .arg("--key-fingerprint")
                .output()
                .map_err(|e| format!("无法执行 {rel} --key-fingerprint：{e}"))?;
            if out.status.success() {
                return Err(format!(
                    "{rel} 在禁用在线更新构建下仍返回了升级公钥指纹，拒绝继续。"
                ));
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !stderr.contains("未启用在线更新") {
                return Err(format!(
                    "{rel} --key-fingerprint 未返回预期的禁用诊断信息：{}",
                    stderr.trim()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn isolated_probe_command(dist_dir: &Path, rel: &str) -> Command {
    let mut cmd = Command::new(dist_dir.join(rel));
    cmd.env_clear();
    for key in [
        "SystemRoot",
        "WINDIR",
        "ComSpec",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "OS",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.current_dir(dist_dir);
    cmd
}

const CANONICAL_TELEMETRY_JSON: &[u8] = include_bytes!("../../../app/defaults/telemetry.json");
const CANONICAL_WEB_SEARCH_JSON: &[u8] = include_bytes!("../../../app/defaults/web-search.json");

/// Verifies clean-tree rules specific to official release assembly (`telemetry.json` and
/// `web-search.json` match canonical repository defaults, all third-party licenses are present,
/// and any bundled `.html`/`.css` files only reference existing in-tree local assets).
pub fn verify_canonical_release_defaults(kit_dir: &Path) -> Result<(), String> {
    for rel in [
        "app/defaults/settings.json",
        "app/defaults/models-store.json",
        "app/defaults/telemetry.json",
        "app/defaults/web-search.json",
    ] {
        let actual_raw = read_bounded_regular_file(&kit_dir.join(rel), 8 * 1024 * 1024, rel)?;
        let trimmed = actual_raw
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(&actual_raw);
        let actual_val = cst_os::parse_strict_json(trimmed)
            .map_err(|_| format!("{rel} 不是有效的严格 JSON。"))?;
        if !actual_val.is_object() {
            return Err(format!("{rel} 必须为 JSON 对象。"));
        }
        if let Some(expected_raw) = match rel {
            "app/defaults/telemetry.json" => Some(CANONICAL_TELEMETRY_JSON),
            "app/defaults/web-search.json" => Some(CANONICAL_WEB_SEARCH_JSON),
            _ => None,
        } {
            let expected_val: serde_json::Value = serde_json::from_slice(expected_raw)
                .expect("canonical repo default JSON must be valid");
            if actual_val != expected_val {
                return Err(format!(
                    "{rel} 与仓库标准预置配置不一致，禁止带入构建机本机配置。"
                ));
            }
        }
    }
    for rel in REQUIRED_APP_LICENSES.iter().copied().chain([
        LICENSE_PATH,
        THIRD_PARTY_NOTICES_PATH,
        "app/fonts/LICENSE.txt",
        "app/fonts/JetBrainsMono-OFL.txt",
    ]) {
        let bytes = read_bounded_regular_file(&kit_dir.join(rel), 512 * 1024, rel)?;
        if bytes.is_empty() {
            return Err(format!("缺少非空的开源许可文件：{rel}"));
        }
    }
    let fonts_dir = kit_dir.join("app/fonts");
    verify_html_css_references_with_fonts(
        kit_dir,
        fonts_dir.is_dir().then_some(fonts_dir.as_path()),
    )
}

/// Verifies that the built Web static directory (`src/web/frontend/build/client`) embedded into
/// `cst-server` via `embed-web` exists, contains `index.html`, has no symlinks/reparse points,
/// and all local HTML/CSS asset references resolve inside `web_dir` (with `/fonts/*` resolving
/// against the repository's shared font directory, matching `cst-server` runtime routing).
pub fn verify_embedded_web_build_dir(web_dir: &Path, repo_root: &Path) -> Result<(), String> {
    let (_pinned, _handles, _) = open_pinned_ancestor_chain(web_dir, false, "内嵌前端构建目录")?;
    if !is_regular_non_symlink_file(&web_dir.join("index.html"))? {
        return Err(format!(
            "内嵌前端构建目录缺少 index.html：{}",
            web_dir.display()
        ));
    }
    let fonts_dir = repo_root.join("assets/fonts");
    verify_html_css_references_with_fonts(web_dir, Some(&fonts_dir))
}

fn verify_non_symlink_descendant(
    canon_base: &Path,
    start_dir: &Path,
    rel_ref: &str,
) -> Result<(), &'static str> {
    if !start_dir.starts_with(canon_base) {
        return Err("静态资源起始目录越出根目录边界。");
    }
    let mut cur = start_dir.to_path_buf();
    for comp in Path::new(rel_ref).components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if cur == canon_base {
                    return Err("静态资源引用越出目录边界。");
                }
                if !cur.pop() || !cur.starts_with(canon_base) {
                    return Err("静态资源引用越出目录边界。");
                }
            }
            std::path::Component::Normal(seg) => {
                cur.push(seg);
                let meta = fs::symlink_metadata(&cur).map_err(|_| "静态资源引用目标缺失。")?;
                if cst_os::is_reparse_or_symlink(&meta) {
                    return Err("静态资源引用目标包含符号链接或重解析点。");
                }
            }
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                return Err("静态资源引用包含非法根路径或盘符前缀。");
            }
        }
    }
    let final_meta = fs::symlink_metadata(&cur).map_err(|_| "静态资源引用目标缺失。")?;
    if cst_os::is_reparse_or_symlink(&final_meta) || !final_meta.is_file() {
        return Err("静态资源引用目标不是普通文件。");
    }
    let resolved = fs::canonicalize(&cur).map_err(|_| "静态资源引用目标缺失。")?;
    if !resolved.starts_with(canon_base) {
        return Err("静态资源引用越出目录边界。");
    }
    Ok(())
}

fn verify_html_css_references_with_fonts(
    root_dir: &Path,
    shared_fonts_dir: Option<&Path>,
) -> Result<(), String> {
    let (pinned_root, _root_handles, _) =
        open_pinned_ancestor_chain(root_dir, false, "静态资源根目录")?;
    let canon_root = fs::canonicalize(&pinned_root).map_err(|_| "无法解析静态资源根目录。")?;
    let canon_fonts = match shared_fonts_dir {
        Some(fdir) => {
            let (pinned_f, _f_handles, _) =
                open_pinned_ancestor_chain(fdir, false, "共享字体目录")?;
            Some(fs::canonicalize(&pinned_f).map_err(|_| "无法解析共享字体目录。")?)
        }
        None => None,
    };
    let mut stack = vec![canon_root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("无法遍历目录：{e}"))? {
            let entry = entry.map_err(|e| format!("无法读取目录项：{e}"))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|_| "无法读取静态资源元数据。")?;
            if cst_os::is_reparse_or_symlink(&meta) {
                return Err("静态资源目录包含符号链接或重解析点。".into());
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            let is_html = match ext.as_deref() {
                Some("html") => true,
                Some("css") => false,
                _ => continue,
            };
            let text = std::str::from_utf8(&read_bounded_regular_file(
                &path,
                4 * 1024 * 1024,
                "静态前端资源",
            )?)
            .map_err(|_| "静态前端资源不是有效 UTF-8 文本。")?
            .to_owned();
            let base_dir = path.parent().unwrap_or(&canon_root);
            let refs = if is_html {
                extract_html_asset_refs(&text)
            } else {
                extract_css_asset_refs(&text)
            };
            for raw_ref in refs {
                let clean_ref = raw_ref.split(['?', '#']).next().unwrap_or("").trim();
                let lower_ref = clean_ref.to_ascii_lowercase();
                if clean_ref.is_empty()
                    || lower_ref.starts_with("http://")
                    || lower_ref.starts_with("https://")
                    || lower_ref.starts_with("data:")
                    || lower_ref.starts_with("mailto:")
                    || lower_ref.starts_with("javascript:")
                    || lower_ref.starts_with("blob:")
                    || lower_ref.starts_with("tel:")
                    || clean_ref.starts_with('#')
                {
                    continue;
                }
                if clean_ref.starts_with("//")
                    || clean_ref.contains('\\')
                    || clean_ref.contains(':')
                {
                    return Err("静态资源包含不允许的外部协议或盘符引用。".into());
                }
                let shared_font_name = clean_ref.strip_prefix("/fonts/").or_else(|| {
                    (base_dir.parent() == Some(canon_root.as_path()))
                        .then(|| clean_ref.strip_prefix("../fonts/"))
                        .flatten()
                });
                if let Some(font_rel) = shared_font_name
                    && let Some(ref f_root) = canon_fonts
                {
                    let is_packaged_font = !font_rel.contains('/')
                        && REQUIRED_FONT_FILES
                            .iter()
                            .any(|p| p.strip_prefix("app/fonts/") == Some(font_rel));
                    if !is_packaged_font {
                        return Err("静态资源引用了未列入发行打包清单的共享字体。".into());
                    }
                    verify_non_symlink_descendant(f_root, f_root, font_rel)
                        .map_err(str::to_owned)?;
                    continue;
                }
                if let Some(stripped) = clean_ref.strip_prefix('/') {
                    verify_non_symlink_descendant(&canon_root, &canon_root, stripped)
                        .map_err(str::to_owned)?;
                } else {
                    verify_non_symlink_descendant(&canon_root, base_dir, clean_ref)
                        .map_err(str::to_owned)?;
                }
            }
        }
    }
    Ok(())
}

fn split_srcset_urls(val: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let bytes = val.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let u_start = i;
        let is_data = bytes[u_start..].len() >= 5
            && bytes[u_start..u_start + 5].eq_ignore_ascii_case(b"data:");
        while i < len && !bytes[i].is_ascii_whitespace() && (is_data || bytes[i] != b',') {
            i += 1;
        }
        let mut u_end = i;
        let mut ended_with_comma = false;
        while u_end > u_start && bytes[u_end - 1] == b',' {
            u_end -= 1;
            ended_with_comma = true;
        }
        if u_end > u_start {
            urls.push(val[u_start..u_end].to_owned());
        }
        if ended_with_comma {
            continue;
        }
        // Skip optional descriptor up to next unparenthesized comma
        let mut paren_depth = 0usize;
        while i < len {
            if bytes[i] == b'(' {
                paren_depth += 1;
            } else if bytes[i] == b')' {
                paren_depth = paren_depth.saturating_sub(1);
            } else if bytes[i] == b',' && paren_depth == 0 {
                i += 1;
                break;
            }
            i += 1;
        }
    }
    urls
}

/// Replaces `/* ... */` CSS comments outside string literals with ASCII spaces so `@import` and
/// `url(...)` scanners cannot be bypassed by inline comments while preserving string contents.
fn strip_css_comments_preserving_strings(text: &str) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < len {
        if let Some(q) = quote {
            out.push(bytes[i]);
            if bytes[i] == b'\\' && i + 1 < len {
                out.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if bytes[i] == q || bytes[i] == b'\n' || bytes[i] == b'\r' {
                quote = None;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            quote = Some(bytes[i]);
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out.push(b' ');
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn read_css_quoted_string(css: &str, start_quote_idx: usize) -> (String, usize) {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let q = bytes[start_quote_idx];
    let mut cur = start_quote_idx + 1;
    let mut val = String::new();
    while cur < len && bytes[cur] != q && bytes[cur] != b'\n' && bytes[cur] != b'\r' {
        if bytes[cur] == b'\\' && cur + 1 < len {
            let next_ch = css[cur + 1..].chars().next().unwrap_or_default();
            if next_ch != '\n' && next_ch != '\r' {
                val.push(next_ch);
            }
            cur += 1 + next_ch.len_utf8().max(1);
        } else {
            let ch = css[cur..].chars().next().unwrap_or_default();
            val.push(ch);
            cur += ch.len_utf8().max(1);
        }
    }
    if cur < len && bytes[cur] == q {
        cur += 1;
    }
    (val, cur)
}

/// Extracts `@import "..."` and `url(...)` asset references from CSS while skipping arbitrary CSS
/// string literals (such as `content: "see url(fake.png)"`).
fn extract_css_asset_refs(css_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let cleaned = strip_css_comments_preserving_strings(css_text);
    let cbytes = cleaned.as_bytes();
    let clen = cbytes.len();
    let mut i = 0usize;

    while i < clen {
        if cbytes[i] == b'"' || cbytes[i] == b'\'' {
            let (_, next_i) = read_css_quoted_string(&cleaned, i);
            i = next_i;
            continue;
        }
        if cbytes[i] == b'@'
            && clen - i >= 7
            && cbytes[i..i + 7].eq_ignore_ascii_case(b"@import")
            && (i + 7 == clen
                || !(cbytes[i + 7].is_ascii_alphanumeric()
                    || cbytes[i + 7] == b'-'
                    || cbytes[i + 7] == b'_'))
        {
            let mut cur = i + 7;
            while cur < clen && cbytes[cur].is_ascii_whitespace() {
                cur += 1;
            }
            if cur < clen && (cbytes[cur] == b'"' || cbytes[cur] == b'\'') {
                let (val, next_i) = read_css_quoted_string(&cleaned, cur);
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                i = next_i;
                continue;
            }
            // If `@import url(...)`, let the `url(` branch handle `cur` on the next iteration.
            i = cur;
            continue;
        }
        if clen - i >= 4
            && cbytes[i..i + 4].eq_ignore_ascii_case(b"url(")
            && (i == 0
                || !(cbytes[i - 1].is_ascii_alphanumeric()
                    || cbytes[i - 1] == b'-'
                    || cbytes[i - 1] == b'_'))
        {
            let mut cur = i + 4;
            while cur < clen && cbytes[cur].is_ascii_whitespace() {
                cur += 1;
            }
            if cur < clen && (cbytes[cur] == b'"' || cbytes[cur] == b'\'') {
                let (val, mut next_i) = read_css_quoted_string(&cleaned, cur);
                while next_i < clen && cbytes[next_i] != b')' {
                    next_i += 1;
                }
                if next_i < clen {
                    next_i += 1;
                }
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                i = next_i;
                continue;
            }
            if let Some(end_rel) = cleaned[cur..].find(')') {
                let inner = cleaned[cur..cur + end_rel].trim();
                if !inner.is_empty() {
                    out.push(inner.to_owned());
                }
                i = cur + end_rel + 1;
                continue;
            }
            i = cur;
            continue;
        }
        i += 1;
    }
    out
}

fn extract_html_asset_refs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();

    // 1. HTML attributes (`src`, `href`, `poster`, `data`, `srcset`, and inline `style`) with
    //    optional whitespace around `=` and double-quoted, single-quoted, or unquoted values.
    let mut i = 0usize;
    while i < len {
        let prev_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'<';
        if prev_boundary && bytes[i].is_ascii_alphabetic() {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            let attr_name = &text[start..i];
            let is_srcset = attr_name.eq_ignore_ascii_case("srcset");
            let is_style_attr = attr_name.eq_ignore_ascii_case("style");
            let is_url_attr = is_srcset
                || is_style_attr
                || attr_name.eq_ignore_ascii_case("src")
                || attr_name.eq_ignore_ascii_case("href")
                || attr_name.eq_ignore_ascii_case("poster")
                || attr_name.eq_ignore_ascii_case("data");
            if is_url_attr {
                let mut cur = i;
                while cur < len && bytes[cur].is_ascii_whitespace() {
                    cur += 1;
                }
                if cur < len && bytes[cur] == b'=' {
                    cur += 1;
                    while cur < len && bytes[cur].is_ascii_whitespace() {
                        cur += 1;
                    }
                    if cur < len {
                        let raw_val = if bytes[cur] == b'"' || bytes[cur] == b'\'' {
                            let q = bytes[cur];
                            cur += 1;
                            let v_start = cur;
                            while cur < len && bytes[cur] != q {
                                cur += 1;
                            }
                            let val = &text[v_start..cur];
                            if cur < len {
                                cur += 1;
                            }
                            Some(val)
                        } else {
                            let v_start = cur;
                            while cur < len
                                && !bytes[cur].is_ascii_whitespace()
                                && bytes[cur] != b'>'
                            {
                                cur += 1;
                            }
                            let val = text[v_start..cur].trim_end_matches('/');
                            (!val.is_empty()).then_some(val)
                        };
                        if let Some(val) = raw_val {
                            if is_srcset {
                                out.extend(split_srcset_urls(val));
                            } else if is_style_attr {
                                out.extend(extract_css_asset_refs(val));
                            } else {
                                out.push(val.to_owned());
                            }
                        }
                        i = cur;
                        continue;
                    }
                }
            }
            continue;
        }
        i += 1;
    }

    // 2. `<style ...>...</style>` blocks scanned as CSS (so apostrophes in HTML prose never skew
    //    CSS string quoting, and CSS `content: "url(...)"` inside `<style>` is ignored).
    let mut pos = 0usize;
    while pos + 6 <= len {
        if bytes[pos] == b'<'
            && bytes[pos + 1..pos + 6].eq_ignore_ascii_case(b"style")
            && (pos + 6 == len
                || bytes[pos + 6].is_ascii_whitespace()
                || bytes[pos + 6] == b'>'
                || bytes[pos + 6] == b'/')
        {
            let mut tag_end = pos + 6;
            let mut in_quote: Option<u8> = None;
            while tag_end < len {
                if let Some(q) = in_quote {
                    if bytes[tag_end] == q {
                        in_quote = None;
                    }
                } else if bytes[tag_end] == b'"' || bytes[tag_end] == b'\'' {
                    in_quote = Some(bytes[tag_end]);
                } else if bytes[tag_end] == b'>' {
                    break;
                }
                tag_end += 1;
            }
            if tag_end >= len {
                break;
            }
            let body_start = tag_end + 1;
            let mut close_pos = body_start;
            while close_pos + 7 <= len {
                if bytes[close_pos] == b'<'
                    && bytes[close_pos + 1] == b'/'
                    && bytes[close_pos + 2..close_pos + 7].eq_ignore_ascii_case(b"style")
                {
                    break;
                }
                close_pos += 1;
            }
            let body_end = if close_pos + 7 <= len { close_pos } else { len };
            out.extend(extract_css_asset_refs(&text[body_start..body_end]));
            pos = (body_end + 7).min(len);
            continue;
        }
        pos += 1;
    }

    out
}

type PinnedAncestorChain = Vec<(PathBuf, fs::File, cst_os::FileIdentity)>;
type PinnedDirOpen = (PathBuf, PinnedAncestorChain, cst_os::FileIdentity);

fn open_pinned_ancestor_chain(
    dir_path: &Path,
    create_missing: bool,
    label: &str,
) -> Result<PinnedDirOpen, String> {
    let full = if dir_path.is_absolute() {
        dir_path.to_path_buf()
    } else {
        let cwd = env::current_dir().map_err(|e| format!("无法读取当前工作目录：{e}"))?;
        cwd.join(dir_path)
    };
    let mut acc = PathBuf::new();
    let mut chain: Vec<(PathBuf, fs::File, cst_os::FileIdentity)> = Vec::new();
    let mut root_pushed = false;

    for comp in full.components() {
        match comp {
            std::path::Component::Prefix(p) => {
                acc.push(p.as_os_str());
            }
            std::path::Component::RootDir => {
                acc.push(comp.as_os_str());
                let (h, id) = cst_os::pin_directory_handle(&acc)?;
                chain.push((acc.clone(), h, id));
                root_pushed = true;
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if chain.len() <= 1 {
                    return Err(format!(
                        "{label} 路径越出根目录边界：{}",
                        dir_path.display()
                    ));
                }
                chain.pop();
                acc.pop();
            }
            std::path::Component::Normal(part) => {
                if !root_pushed && !acc.as_os_str().is_empty() {
                    let (h, id) = cst_os::pin_directory_handle(&acc)?;
                    chain.push((acc.clone(), h, id));
                    root_pushed = true;
                }
                acc.push(part);
                let (h, id) = if let Some((_, parent_file, _)) = chain.last() {
                    cst_os::pin_child_directory_handle(parent_file, &acc, part, create_missing)
                        .map_err(|e| {
                            format!(
                                "{label} 路径或其上级目录无效或包含重解析点（{}）：{e}",
                                acc.display()
                            )
                        })?
                } else {
                    if create_missing {
                        match fs::create_dir(&acc) {
                            Ok(()) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                            Err(e) => {
                                return Err(format!(
                                    "无法创建 {label} 目录 {}：{e}",
                                    acc.display()
                                ));
                            }
                        }
                    }
                    cst_os::pin_directory_handle(&acc)?
                };
                chain.push((acc.clone(), h, id));
            }
        }
    }
    if chain.is_empty() {
        let (h, id) = cst_os::pin_directory_handle(&acc)?;
        chain.push((acc.clone(), h, id));
    }
    verify_ancestor_chain_unchanged(&chain, label)?;
    let leaf_id = cst_os::FileIdentity::from_file(&chain.last().unwrap().1)?;
    Ok((acc, chain, leaf_id))
}

fn verify_ancestor_chain_unchanged(
    chain: &[(PathBuf, fs::File, cst_os::FileIdentity)],
    label: &str,
) -> Result<(), String> {
    for (p, _f, expected_id) in chain {
        let lmeta = fs::symlink_metadata(p)
            .map_err(|e| format!("无法复核 {label} 祖先目录 {}：{e}", p.display()))?;
        if cst_os::is_reparse_or_symlink(&lmeta) || !lmeta.is_dir() {
            return Err(format!(
                "{label} 祖先目录在操作期间变为符号链接或非目录：{}",
                p.display()
            ));
        }
        let cur_id = cst_os::FileIdentity::from_path(p)?;
        if &cur_id != expected_id {
            return Err(format!(
                "{label} 祖先目录真实身份在操作期间发生变化：{}",
                p.display()
            ));
        }
    }
    Ok(())
}

pub fn ensure_no_reparse_ancestors(path: &Path, label: &str) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let (pinned_parent, chain, _) = open_pinned_ancestor_chain(parent, false, label)?;
    if let Some(name) = path.file_name() {
        let leaf = pinned_parent.join(name);
        if let Ok(meta) = fs::symlink_metadata(&leaf)
            && cst_os::is_reparse_or_symlink(&meta)
        {
            return Err(format!(
                "{label} 路径包含符号链接或重解析点：{}",
                leaf.display()
            ));
        }
    }
    verify_ancestor_chain_unchanged(&chain, label)
}

pub(crate) fn open_regular_file_pinned(
    path: &Path,
    label: &str,
) -> Result<(fs::File, cst_os::FileIdentity, u64), String> {
    let file_name = path
        .file_name()
        .ok_or_else(|| format!("{label} 文件名无效：{}", path.display()))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let (pinned_parent, chain, _) = open_pinned_ancestor_chain(parent, false, label)?;
    let target = pinned_parent.join(file_name);
    let leaf_dir = &chain.last().ok_or("缺少锁定父目录句柄。")?.1;
    let (file, opened_id, len) = cst_os::open_read_in_pinned_dir(leaf_dir, &target, file_name)
        .map_err(|e| format!("无法安全打开 {label}（{}）：{e}", path.display()))?;
    verify_ancestor_chain_unchanged(&chain, label)?;
    Ok((file, opened_id, len))
}

pub fn read_bounded_regular_file(
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    let (mut file, _id, len) = open_regular_file_pinned(path, label)?;
    if len == 0 || len > max_bytes {
        return Err(format!(
            "{label} 体积（{len} 字节）无效或超出上限（{max_bytes} 字节）。"
        ));
    }
    let mut buf = Vec::with_capacity(len.min(max_bytes) as usize);
    (&mut file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取 {label} 失败：{e}"))?;
    if buf.is_empty() || buf.len() as u64 > max_bytes {
        return Err(format!(
            "{label} 实际读取体积超出上限（{max_bytes} 字节）。"
        ));
    }
    Ok(buf)
}

/// Pure-Rust static PE32+ (`x86_64`) header, section table, non-overlapping sections, file-backed
/// executable entry point, and `IMAGE_SUBSYSTEM_WINDOWS_GUI == 2` verification, returning mapped
/// raw file byte ranges `(start, end)` of `.rdata` sections. Never executes any instruction.
pub fn verify_pe64_windows_gui_sections(
    bytes: &[u8],
    label: &str,
) -> Result<Vec<(usize, usize)>, String> {
    verify_pe64_windows_sections(bytes, label, 2)
}

fn verify_pe64_windows_sections(
    bytes: &[u8],
    label: &str,
    expected_subsystem: u16,
) -> Result<Vec<(usize, usize)>, String> {
    if bytes.len() < 0x180 || &bytes[0..2] != b"MZ" {
        return Err(format!("{label} 不是有效的 Windows PE 可执行文件。"));
    }
    let pe_offset =
        u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
    let Some(coff_offset) = pe_offset.checked_add(4) else {
        return Err(format!("{label} PE 头偏移溢出。"));
    };
    let Some(opt_offset) = coff_offset.checked_add(20) else {
        return Err(format!("{label} COFF 头偏移溢出。"));
    };
    if opt_offset.saturating_add(112) > bytes.len() || &bytes[pe_offset..coff_offset] != b"PE\0\0" {
        return Err(format!("{label} 缺少有效的 PE 签名头。"));
    }
    let machine = u16::from_le_bytes([bytes[coff_offset], bytes[coff_offset + 1]]);
    if machine != 0x8664 {
        return Err(format!(
            "{label} 目标架构不是 x86_64（Machine=0x{machine:04x}）。"
        ));
    }
    let num_sections =
        u16::from_le_bytes([bytes[coff_offset + 2], bytes[coff_offset + 3]]) as usize;
    if !(1..=96).contains(&num_sections) {
        return Err(format!("{label} PE 节数量异常（{num_sections}）。"));
    }
    let opt_size = u16::from_le_bytes([bytes[coff_offset + 16], bytes[coff_offset + 17]]) as usize;
    if !(112..=4096).contains(&opt_size) {
        return Err(format!("{label} OptionalHeader 长度无效。"));
    }
    let characteristics = u16::from_le_bytes([bytes[coff_offset + 18], bytes[coff_offset + 19]]);
    if (characteristics & 0x0002) == 0 || (characteristics & 0x2000) != 0 {
        return Err(format!(
            "{label} PE Characteristics 无效（必须为可执行 EXE 而非 DLL）。"
        ));
    }
    let sec_table_offset = opt_offset
        .checked_add(opt_size)
        .ok_or_else(|| format!("{label} 节表偏移溢出。"))?;
    let sec_table_end = sec_table_offset
        .checked_add(num_sections.saturating_mul(40))
        .ok_or_else(|| format!("{label} 节表长度溢出。"))?;
    if sec_table_end > bytes.len() {
        return Err(format!("{label} PE 节表越界。"));
    }

    let magic = u16::from_le_bytes([bytes[opt_offset], bytes[opt_offset + 1]]);
    if magic != 0x020b {
        return Err(format!(
            "{label} 不是 64 位 PE32+ 可执行文件（Magic=0x{magic:04x}）。"
        ));
    }
    let entry_rva = u32::from_le_bytes([
        bytes[opt_offset + 16],
        bytes[opt_offset + 17],
        bytes[opt_offset + 18],
        bytes[opt_offset + 19],
    ]);
    if entry_rva == 0 {
        return Err(format!("{label} PE 缺少有效入口点 AddressOfEntryPoint。"));
    }
    let section_alignment = u32::from_le_bytes([
        bytes[opt_offset + 32],
        bytes[opt_offset + 33],
        bytes[opt_offset + 34],
        bytes[opt_offset + 35],
    ]);
    let file_alignment = u32::from_le_bytes([
        bytes[opt_offset + 36],
        bytes[opt_offset + 37],
        bytes[opt_offset + 38],
        bytes[opt_offset + 39],
    ]);
    if !file_alignment.is_power_of_two()
        || !(0x200..=0x10000).contains(&file_alignment)
        || !section_alignment.is_power_of_two()
        || !(0x1000..=0x1000_0000).contains(&section_alignment)
        || section_alignment < file_alignment
    {
        return Err(format!(
            "{label} PE SectionAlignment 或 FileAlignment 无效。"
        ));
    }
    let align_up_u32 = |val: u32, align: u32| -> Option<u32> {
        let mask = align - 1;
        val.checked_add(mask).map(|v| v & !mask)
    };
    let size_of_image = u32::from_le_bytes([
        bytes[opt_offset + 56],
        bytes[opt_offset + 57],
        bytes[opt_offset + 58],
        bytes[opt_offset + 59],
    ]);
    let size_of_headers = u32::from_le_bytes([
        bytes[opt_offset + 60],
        bytes[opt_offset + 61],
        bytes[opt_offset + 62],
        bytes[opt_offset + 63],
    ]) as usize;
    if size_of_image == 0
        || !size_of_image.is_multiple_of(section_alignment)
        || size_of_headers < sec_table_end
        || size_of_headers > bytes.len()
        || !size_of_headers.is_multiple_of(file_alignment as usize)
    {
        return Err(format!(
            "{label} PE SizeOfImage 或 SizeOfHeaders 无效或未对齐。"
        ));
    }
    let min_sec_rva = align_up_u32(size_of_headers as u32, section_alignment)
        .filter(|&v| v <= size_of_image)
        .ok_or_else(|| format!("{label} PE 头对齐后超出 SizeOfImage。"))?;
    let subsystem = u16::from_le_bytes([bytes[opt_offset + 68], bytes[opt_offset + 69]]);
    if subsystem != expected_subsystem {
        let expected_name = match expected_subsystem {
            2 => "WINDOWS_GUI",
            3 => "WINDOWS_CUI",
            _ => "UNKNOWN",
        };
        return Err(format!(
            "{label} PE Subsystem 必须为 {expected_subsystem}（{expected_name}），实际为 {subsystem}。"
        ));
    }

    let mut entry_in_exec_section = false;
    let mut rodata_ranges = Vec::new();
    let mut raw_spans = Vec::with_capacity(num_sections);
    let mut virt_spans = Vec::with_capacity(num_sections);
    for idx in 0..num_sections {
        let sh = &bytes[sec_table_offset + idx * 40..sec_table_offset + (idx + 1) * 40];
        let sec_name = &sh[0..8];
        let virt_size = u32::from_le_bytes([sh[8], sh[9], sh[10], sh[11]]);
        let virt_addr = u32::from_le_bytes([sh[12], sh[13], sh[14], sh[15]]);
        let raw_size = u32::from_le_bytes([sh[16], sh[17], sh[18], sh[19]]) as usize;
        let raw_ptr = u32::from_le_bytes([sh[20], sh[21], sh[22], sh[23]]) as usize;
        let sec_chars = u32::from_le_bytes([sh[36], sh[37], sh[38], sh[39]]);

        if virt_size == 0 || virt_addr < min_sec_rva || !virt_addr.is_multiple_of(section_alignment)
        {
            return Err(format!(
                "{label} PE 节 VirtualSize 或 VirtualAddress 无效。"
            ));
        }
        let Some(virt_end) = virt_addr
            .checked_add(virt_size)
            .and_then(|end| align_up_u32(end, section_alignment))
        else {
            return Err(format!("{label} PE 节虚拟地址范围溢出。"));
        };
        if virt_end > size_of_image {
            return Err(format!("{label} PE 节对齐后虚拟范围超出 SizeOfImage。"));
        }
        virt_spans.push((virt_addr, virt_end));

        if raw_size == 0 {
            if raw_ptr != 0 {
                return Err(format!("{label} PE 空文件节 PointerToRawData 必须为 0。"));
            }
            continue;
        }
        let Some(raw_end) = raw_ptr.checked_add(raw_size) else {
            return Err(format!("{label} PE 节原始数据偏移溢出。"));
        };
        if raw_ptr < size_of_headers
            || raw_end > bytes.len()
            || !raw_ptr.is_multiple_of(file_alignment as usize)
            || !raw_size.is_multiple_of(file_alignment as usize)
        {
            return Err(format!(
                "{label} PE 节原始数据范围越界或未按 FileAlignment 对齐。"
            ));
        }
        raw_spans.push((raw_ptr, raw_end));

        let mapped_len = raw_size.min(virt_size as usize);
        const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
        const IMAGE_SCN_CNT_INITIALIZED_DATA: u32 = 0x0000_0040;
        const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
        const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
        const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
        if sec_name == b".rdata\0\0"
            && mapped_len > 0
            && (sec_chars & IMAGE_SCN_MEM_READ) != 0
            && (sec_chars & IMAGE_SCN_MEM_WRITE) == 0
            && (sec_chars & IMAGE_SCN_MEM_EXECUTE) == 0
            && (sec_chars & IMAGE_SCN_CNT_INITIALIZED_DATA) != 0
        {
            rodata_ranges.push((raw_ptr, raw_ptr + mapped_len));
        }

        if (sec_chars & IMAGE_SCN_MEM_EXECUTE) != 0
            && (sec_chars & IMAGE_SCN_CNT_CODE) != 0
            && mapped_len > 0
        {
            let Some(backed_end) = virt_addr.checked_add(mapped_len as u32) else {
                return Err(format!("{label} PE 代码节映射范围溢出。"));
            };
            if entry_rva >= virt_addr && entry_rva < backed_end {
                entry_in_exec_section = true;
            }
        }
    }
    raw_spans.sort_unstable_by_key(|&(s, _)| s);
    for pair in raw_spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(format!("{label} PE 节原始文件区间存在重叠。"));
        }
    }
    // PE spec: sections must appear in ascending VirtualAddress order, adjacent after
    // SectionAlignment rounding, starting at `min_sec_rva` and ending at `size_of_image`.
    let mut expected_next_rva = min_sec_rva;
    for &(v_start, v_end) in &virt_spans {
        if v_start != expected_next_rva {
            return Err(format!(
                "{label} PE 节虚拟映射区间存在重叠、逆序或未对齐空洞。"
            ));
        }
        expected_next_rva = v_end;
    }
    if expected_next_rva != size_of_image {
        return Err(format!("{label} PE 末尾节对齐后与 SizeOfImage 不一致。"));
    }
    if !entry_in_exec_section {
        return Err(format!(
            "{label} AddressOfEntryPoint（0x{entry_rva:x}）未落在有文件字节支撑的可执行代码节内。"
        ));
    }
    Ok(rodata_ranges)
}

pub fn verify_pe64_windows_gui_binary(bytes: &[u8], label: &str) -> Result<(), String> {
    verify_pe64_windows_gui_sections(bytes, label).map(|_| ())
}

pub fn verify_pe64_windows_cui_binary(bytes: &[u8], label: &str) -> Result<(), String> {
    verify_pe64_windows_sections(bytes, label, 3).map(|_| ())
}

const MAX_PWSH_BOOTSTRAP_PLACEHOLDER_BYTES: u64 = 1024;

fn verify_pwsh_bootstrap_placeholder(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() as u64 >= MAX_PWSH_BOOTSTRAP_PLACEHOLDER_BYTES {
        return Err(format!(
            "{PWSH_BOOTSTRAP_PATH} 过渡占位脚本必须非空且小于 {MAX_PWSH_BOOTSTRAP_PLACEHOLDER_BYTES} 字节。"
        ));
    }
    Ok(())
}

fn verify_pwsh_config_bytes(bytes: &[u8]) -> Result<(), String> {
    let val = cst_os::parse_strict_json(bytes)
        .map_err(|_| format!("{PWSH_CONFIG_REL_PATH} 不是有效的严格 JSON。"))?;
    if val
        .get("DisableImplicitWinCompat")
        .and_then(|v| v.as_bool())
        != Some(true)
    {
        return Err(format!(
            "{PWSH_CONFIG_REL_PATH} 必须包含 DisableImplicitWinCompat=true。"
        ));
    }
    Ok(())
}

fn extract_server_runtime_marker(
    server: &[u8],
) -> Result<cst_updater::pwsh_runtime::CompiledRuntimeMarker, String> {
    let sections = verify_pe64_windows_gui_sections(server, SERVER_EXE_PATH)?;
    let rodata_slices: Vec<&[u8]> = sections.into_iter().map(|(s, e)| &server[s..e]).collect();
    let marker = extract_single_runtime_marker(&rodata_slices)?;
    if marker.dev_exempt {
        return Err(
            "服务端编译期启用了未签名开发豁免（dev_exempt=1），禁止进入发行或验签产物。".into(),
        );
    }
    if marker.platform != PWSH_RUNTIME_PLATFORM {
        return Err(format!(
            "服务端内置 PowerShell 运行时平台不匹配（期望 {PWSH_RUNTIME_PLATFORM}，实际 {}）。",
            marker.platform
        ));
    }
    if marker.protocol_version != PWSH_PROTOCOL_VERSION {
        return Err(format!(
            "服务端内置 PowerShell 运行时协议版本不匹配（期望 {PWSH_PROTOCOL_VERSION}，实际 {}）。",
            marker.protocol_version
        ));
    }
    Ok(marker)
}

fn configured_runtime_key() -> Result<ReleaseKey, String> {
    #[cfg(not(test))]
    let configured = env::var(ENV_PWSH_RUNTIME_PUBLIC_KEY).ok();
    #[cfg(test)]
    let configured = Some(STANDARD.encode(tests::runtime_signer().verifying_key().as_bytes()));
    compiled_runtime_key_from_opt(configured.as_deref())
}

pub fn verify_pwsh_runtime_pair(kit_dir: &Path) -> Result<(), String> {
    let runtime_key = configured_runtime_key()?;
    verify_pwsh_runtime_pair_with_key(kit_dir, &runtime_key)
}

pub fn verify_pwsh_runtime_pair_with_key(
    kit_dir: &Path,
    runtime_key: &ReleaseKey,
) -> Result<(), String> {
    let server = read_bounded_regular_file(
        &kit_dir.join(SERVER_EXE_PATH),
        MAX_SERVER_ARCHIVE_BYTES,
        SERVER_EXE_PATH,
    )?;
    let placeholder = read_bounded_regular_file(
        &kit_dir.join(PWSH_BOOTSTRAP_PATH),
        MAX_PWSH_BOOTSTRAP_PLACEHOLDER_BYTES,
        PWSH_BOOTSTRAP_PATH,
    )?;
    verify_pwsh_bootstrap_placeholder(&placeholder)?;

    let marker = extract_server_runtime_marker(&server)?;
    let expected_fp = runtime_key.fingerprint();
    if marker.key_fingerprint != expected_fp {
        return Err(format!(
            "服务端内嵌 PowerShell 运行时公钥指纹（{}）与预期运行时公钥（{expected_fp}）不一致。",
            marker.key_fingerprint
        ));
    }

    let pwsh_exe = read_bounded_regular_file(
        &kit_dir.join(PWSH_EXE_REL_PATH),
        MAX_RUNTIME_FILE_BYTES,
        PWSH_EXE_REL_PATH,
    )?;
    verify_pe64_windows_cui_binary(&pwsh_exe, PWSH_EXE_REL_PATH)?;

    let pwsh_cfg = read_bounded_regular_file(
        &kit_dir.join(PWSH_CONFIG_REL_PATH),
        64 * 1024,
        PWSH_CONFIG_REL_PATH,
    )?;
    verify_pwsh_config_bytes(&pwsh_cfg)?;

    verify_pwsh_runtime_with_options(kit_dir, runtime_key, marker.protocol_version, false)?;
    Ok(())
}

fn verify_pwsh_runtime_in_zip(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    server_bin: &[u8],
) -> Result<(), String> {
    let marker = extract_server_runtime_marker(server_bin)?;
    let runtime_key = configured_runtime_key()?;
    if marker.key_fingerprint != runtime_key.fingerprint() {
        return Err(format!(
            "服务端内嵌 PowerShell 运行时公钥指纹不匹配，请检查 {ENV_PWSH_RUNTIME_PUBLIC_KEY}。"
        ));
    }

    let read_entry = |arch: &mut zip::ZipArchive<Cursor<&[u8]>>,
                      rel: &str,
                      limit: u64|
     -> Result<Vec<u8>, String> {
        let name = format!("cst-pilot/{rel}");
        let entry = arch
            .by_name(&name)
            .map_err(|_| format!("发行 ZIP 缺少必需文件 {name}。"))?;
        if entry.size() > limit {
            return Err(format!("发行 ZIP 内 {name} 超过体积上限。"));
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry
            .take(limit + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("读取发行 ZIP 内 {name} 失败：{e}"))?;
        if buf.len() as u64 > limit {
            return Err(format!("发行 ZIP 内 {name} 实际体积超出上限。"));
        }
        Ok(buf)
    };

    let placeholder = read_entry(
        archive,
        PWSH_BOOTSTRAP_PATH,
        MAX_PWSH_BOOTSTRAP_PLACEHOLDER_BYTES,
    )?;
    verify_pwsh_bootstrap_placeholder(&placeholder)?;

    let manifest_bytes = read_entry(
        archive,
        PWSH_MANIFEST_REL_PATH,
        MAX_RUNTIME_MANIFEST_BYTES as u64,
    )?;
    let signed: SignedRuntimeManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| "发行 ZIP 内 PowerShell 运行时签名清单格式无效。".to_owned())?;
    runtime_key
        .verify_domain_signature(
            PWSH_RUNTIME_DOMAIN,
            signed.payload.as_bytes(),
            &signed.signature,
        )
        .map_err(|_| "发行 ZIP 内 PowerShell 运行时 Ed25519 签名验证失败。".to_owned())?;
    let payload = parse_manifest_payload(&signed.payload, marker.protocol_version)?;

    let pwsh_exe = read_entry(archive, PWSH_EXE_REL_PATH, MAX_RUNTIME_FILE_BYTES)?;
    verify_pe64_windows_cui_binary(&pwsh_exe, PWSH_EXE_REL_PATH)?;

    let pwsh_cfg = read_entry(archive, PWSH_CONFIG_REL_PATH, 64 * 1024)?;
    verify_pwsh_config_bytes(&pwsh_cfg)?;

    let rt_zip_prefix = format!("cst-pilot/{PWSH_RUNTIME_DIR}/");
    let mut actual_files = std::collections::BTreeMap::new();
    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("读取发行 ZIP 条目失败：{e}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_owned();
        let Some(sub) = name.strip_prefix(&rt_zip_prefix) else {
            continue;
        };
        if sub == "runtime-manifest.json" {
            continue;
        }
        if payload
            .files
            .get(sub)
            .is_none_or(|f| f.bytes != entry.size())
        {
            return Err(format!(
                "发行 ZIP 内 PowerShell 运行时文件与签名清单不符：{sub}。"
            ));
        }
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut read_total = 0u64;
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|e| format!("读取发行 ZIP 内运行时文件 {sub} 失败：{e}"))?;
            if n == 0 {
                break;
            }
            read_total = read_total.saturating_add(n as u64);
            if read_total > entry.size() {
                return Err(format!("发行 ZIP 内 PowerShell 运行时文件超限：{sub}。"));
            }
            hasher.update(&buf[..n]);
        }
        let digest = format!("{:x}", hasher.finalize());
        if actual_files
            .insert(sub.to_owned(), (read_total, digest))
            .is_some()
        {
            return Err(format!(
                "发行 ZIP 内 PowerShell 运行时存在重复条目：{sub}。"
            ));
        }
    }

    if actual_files.len() != payload.files.len() {
        return Err(format!(
            "发行 ZIP 内 PowerShell 运行时文件数量（{}）与签名清单（{}）不一致。",
            actual_files.len(),
            payload.files.len()
        ));
    }
    for (sub, expected) in &payload.files {
        let Some((bytes, sha256)) = actual_files.get(sub) else {
            return Err(format!(
                "发行 ZIP 缺少受签名 PowerShell 运行时文件：{sub}。"
            ));
        };
        if *bytes != expected.bytes || sha256 != &expected.sha256 {
            return Err(format!(
                "发行 ZIP 内 PowerShell 运行时文件完整性校验失败：{sub}。"
            ));
        }
    }
    Ok(())
}

struct SignPwshRuntimeArgs {
    dir: PathBuf,
    runtime_version: String,
    trim_profile: String,
    protocol_version: u32,
    out_zip: Option<PathBuf>,
    private_key_file: PathBuf,
}

fn parse_sign_pwsh_runtime_args(
    mut args: impl Iterator<Item = String>,
) -> Result<SignPwshRuntimeArgs, String> {
    let mut dir: Option<PathBuf> = None;
    let mut runtime_version: Option<String> = None;
    let mut trim_profile = "balanced".to_owned();
    let mut protocol_version = PWSH_PROTOCOL_VERSION;
    let mut out_zip: Option<PathBuf> = None;
    let mut private_key_file: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" => {
                let raw = args
                    .next()
                    .ok_or("--dir 需要内置 PowerShell 运行时目录路径。")?;
                dir = Some(PathBuf::from(raw));
            }
            "--runtime-version" => {
                runtime_version = Some(
                    args.next()
                        .ok_or("--runtime-version 需要运行时版本号（例如 7.6.11-cst.1）。")?,
                );
            }
            "--trim-profile" => {
                trim_profile = args
                    .next()
                    .ok_or("--trim-profile 需要 balanced 或 conservative。")?;
                if !matches!(trim_profile.as_str(), "balanced" | "conservative") {
                    return Err(format!(
                        "不支持的 --trim-profile：{trim_profile}（仅允许 balanced 或 conservative）。"
                    ));
                }
            }
            "--protocol" => {
                let raw = args.next().ok_or("--protocol 需要正整数协议版本号。")?;
                protocol_version = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| format!("无效的 --protocol：{raw}"))?;
            }
            "--out-zip" => {
                let raw = args
                    .next()
                    .ok_or("--out-zip 需要预签发运行时归档输出路径。")?;
                out_zip = Some(PathBuf::from(raw));
            }
            "--private-key-file" => {
                let raw = args.next().ok_or("--private-key-file 需要私钥文件路径。")?;
                private_key_file = Some(PathBuf::from(raw));
            }
            other => return Err(format!("未知的 sign-pwsh-runtime 参数：{other}")),
        }
    }

    let dir = dir.ok_or("必须通过 --dir <path> 指定待签名的 PowerShell 运行时目录。")?;
    let runtime_version =
        runtime_version.ok_or("必须通过 --runtime-version <ver> 指定运行时版本号。")?;
    if runtime_version.trim().is_empty() || runtime_version.len() > 64 {
        return Err("无效的 --runtime-version。".into());
    }
    let private_key_file = resolve_private_key_path(private_key_file)?;
    Ok(SignPwshRuntimeArgs {
        dir,
        runtime_version,
        trim_profile,
        protocol_version,
        out_zip,
        private_key_file,
    })
}

fn verify_no_key_leak_in_dir(
    dir: &Path,
    files: &std::collections::BTreeMap<String, cst_updater::pwsh_runtime::RuntimeFileEntry>,
    seed: &[u8; 32],
    key_id: &cst_os::FileIdentity,
) -> Result<(), String> {
    let std_b64 = Zeroizing::new(STANDARD.encode(seed));
    let std_unpad = Zeroizing::new(std_b64.trim_end_matches('=').to_owned());
    let url_b64 = Zeroizing::new(URL_SAFE.encode(seed));
    let url_unpad = Zeroizing::new(URL_SAFE_NO_PAD.encode(seed));
    let mut lower_hex = Zeroizing::new(String::with_capacity(64));
    for b in seed {
        use std::fmt::Write as _;
        let _ = write!(&mut *lower_hex, "{b:02x}");
    }
    for rel in files.keys() {
        let path = dir.join(rel);
        let (mut f, file_id, len) = open_regular_file_pinned(&path, rel)?;
        if file_id == *key_id {
            return Err(format!(
                "安全阻断：运行时目录内 {rel} 与私钥文件为同一文件。"
            ));
        }
        if len > MAX_RUNTIME_FILE_BYTES {
            return Err(format!("运行时文件 {rel} 超出允许大小。"));
        }
        let mut buf = Zeroizing::new(Vec::with_capacity(len as usize));
        (&mut f)
            .take(len + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("扫描运行时文件 {rel} 失败：{e}"))?;
        if buf.len() as u64 != len {
            return Err(format!("扫描期间运行时文件 {rel} 发生变化。"));
        }
        let needles: &[&[u8]] = &[
            seed.as_slice(),
            std_b64.as_bytes(),
            std_unpad.as_bytes(),
            url_b64.as_bytes(),
            url_unpad.as_bytes(),
        ];
        let leaked = needles
            .iter()
            .any(|n| !n.is_empty() && buf.windows(n.len()).any(|w| w == *n))
            || buf
                .windows(lower_hex.len())
                .any(|w| w.eq_ignore_ascii_case(lower_hex.as_bytes()));
        if leaked {
            return Err(format!(
                "安全阻断：运行时目录内 {rel} 疑似包含签名私钥，拒绝签名。"
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeLock {
    runtime_version: String,
    platform: String,
    protocol_version: u32,
    default_trim_profile: String,
    expected_root_files: Vec<String>,
    module_files: Vec<LockedModule>,
    #[serde(default)]
    presigned_archive: Option<LockedPresignedArchive>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockedPresignedArchive {
    #[allow(dead_code)]
    tag: String,
    #[allow(dead_code)]
    file_name: String,
    url: String,
    bytes: u64,
    sha256: String,
    manifest_sha256: String,
    key_fingerprint: String,
    file_count: usize,
    total_bytes: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct LockedModule {
    path: String,
    #[serde(flatten)]
    entry: RuntimeFileEntry,
}

impl RuntimeLock {
    fn validate(
        &self,
        files: &std::collections::BTreeMap<String, RuntimeFileEntry>,
    ) -> Result<(), String> {
        let mut remaining = files.clone();
        for path in &self.expected_root_files {
            if remaining.remove(path).is_none_or(|entry| entry.bytes == 0) {
                return Err(format!("运行时缺少非空根文件：{path}。"));
            }
        }
        for module in &self.module_files {
            if remaining.remove(&module.path).as_ref() != Some(&module.entry) {
                return Err(format!(
                    "运行时模块与 runtime.lock.json 不一致：{}。",
                    module.path
                ));
            }
        }
        if let Some((path, _)) = remaining.first_key_value() {
            return Err(format!("运行时包含 runtime.lock.json 未登记文件：{path}。"));
        }
        Ok(())
    }
}

struct SignedRuntimeResult {
    file_count: usize,
    total_bytes: u64,
    key_fingerprint: String,
    manifest_path: PathBuf,
    manifest_sha256: String,
    out_zip: Option<(PathBuf, u64, String)>,
}

fn validate_out_zip_target(dir: &Path, out_zip: &Path, key_file: &Path) -> Result<PathBuf, String> {
    let canon_dir = fs::canonicalize(dir).map_err(|e| format!("无法解析运行时目录：{e}"))?;
    let parent = out_zip
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("无法创建预签发归档输出目录 {}：{e}", parent.display()))?;
    let canon_parent =
        fs::canonicalize(parent).map_err(|e| format!("无法解析归档输出目录：{e}"))?;
    if canon_parent.starts_with(&canon_dir) {
        return Err("预签发运行时 ZIP 不得输出到运行时目录内部。".into());
    }
    match fs::symlink_metadata(out_zip) {
        Ok(out_meta) => {
            if cst_os::is_reparse_or_symlink(&out_meta) || !out_meta.is_file() {
                return Err("目标预签发归档路径不是普通文件或包含符号链接，拒绝写入。".into());
            }
            if let (Ok(c_out), Ok(c_key)) = (fs::canonicalize(out_zip), fs::canonicalize(key_file))
                && c_out == c_key
            {
                return Err("目标预签发归档路径不得指向私钥文件。".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("读取目标 ZIP 元数据失败：{e}")),
    }
    Ok(parent.to_path_buf())
}

fn write_pwsh_runtime_zip(
    dir: &Path,
    files: &std::collections::BTreeMap<String, RuntimeFileEntry>,
    manifest_bytes: &[u8],
    out_zip: &Path,
    key_file: &Path,
) -> Result<(u64, String), String> {
    let parent = validate_out_zip_target(dir, out_zip, key_file)?;

    let tmp_path = parent.join(format!(".cst-pwsh-runtime-{}.zip.tmp", Uuid::new_v4()));
    let write_res: Result<(), String> = (|| {
        let file = fs::File::create(&tmp_path)
            .map_err(|e| format!("无法创建临时预签发 ZIP {}：{e}", tmp_path.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(zip::DateTime::default())
            .unix_permissions(0o644);

        let mut all_entries: Vec<String> = files.keys().cloned().collect();
        all_entries.push("runtime-manifest.json".to_owned());
        all_entries.sort();

        let mut buf = [0u8; 64 * 1024];
        for rel in all_entries {
            zip.start_file(&rel, options)
                .map_err(|e| format!("写入预签发 ZIP 条目失败 {rel}：{e}"))?;
            if rel == "runtime-manifest.json" {
                zip.write_all(manifest_bytes)
                    .map_err(|e| format!("压缩运行时清单失败 {rel}：{e}"))?;
                continue;
            }
            let expected = files
                .get(&rel)
                .ok_or_else(|| format!("预签发归档缺少清单条目：{rel}。"))?;
            let (mut src, _file_id, opened_len) = open_regular_file_pinned(&dir.join(&rel), &rel)?;
            if opened_len != expected.bytes {
                return Err(format!("打包期间运行时文件大小发生变化：{rel}。"));
            }
            let mut hasher = Sha256::new();
            let mut copied = 0u64;
            loop {
                let n = src
                    .read(&mut buf)
                    .map_err(|e| format!("读取运行时文件失败 {rel}：{e}"))?;
                if n == 0 {
                    break;
                }
                copied = copied.saturating_add(n as u64);
                if copied > expected.bytes {
                    return Err(format!("打包期间运行时文件大小超出签名清单：{rel}。"));
                }
                hasher.update(&buf[..n]);
                zip.write_all(&buf[..n])
                    .map_err(|e| format!("压缩运行时文件失败 {rel}：{e}"))?;
            }
            let actual_sha = format!("{:x}", hasher.finalize());
            if copied != expected.bytes || actual_sha != expected.sha256 {
                return Err(format!("打包期间运行时文件内容与签名清单不一致：{rel}。"));
            }
        }
        zip.finish()
            .map_err(|e| format!("完成预签发 ZIP 写入失败：{e}"))?
            .flush()
            .map_err(|e| format!("刷新预签发 ZIP 失败：{e}"))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    // Compute exact archive size & digest on our private temp file before publishing
    // to `out_zip` so concurrent writers sharing `out_zip` can never mismatch metadata.
    let zip_bytes =
        read_bounded_regular_file(&tmp_path, MAX_SERVER_ARCHIVE_BYTES, "预签发运行时归档")
            .inspect_err(|_| {
                let _ = fs::remove_file(&tmp_path);
            })?;
    let zip_len = zip_bytes.len() as u64;
    let sha256 = format!("{:x}", Sha256::digest(&zip_bytes));

    if out_zip.exists() {
        fs::remove_file(out_zip).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("替换已有预签发 ZIP 失败 {}：{e}", out_zip.display())
        })?;
    }
    fs::rename(&tmp_path, out_zip).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("写入最终预签发 ZIP 失败 {}：{e}", out_zip.display())
    })?;

    Ok((zip_len, sha256))
}

fn sign_pwsh_runtime_dir(
    args: &SignPwshRuntimeArgs,
    lock: &RuntimeLock,
) -> Result<SignedRuntimeResult, String> {
    let (signing_key, release_key, _pub_b64, signing_seed, key_id) =
        load_signing_key(&args.private_key_file)?;
    let exe_bytes = read_bounded_regular_file(
        &args.dir.join("cst-pwsh.exe"),
        MAX_RUNTIME_FILE_BYTES,
        "cst-pwsh.exe",
    )?;
    verify_pe64_windows_cui_binary(&exe_bytes, "cst-pwsh.exe")?;
    let cfg_bytes = read_bounded_regular_file(
        &args.dir.join("powershell.config.json"),
        64 * 1024,
        "powershell.config.json",
    )?;
    verify_pwsh_config_bytes(&cfg_bytes)?;

    let files = scan_runtime_files(&args.dir)?;
    lock.validate(&files)?;
    verify_no_key_leak_in_dir(&args.dir, &files, &signing_seed, &key_id)?;
    if let Some(zip_path) = &args.out_zip {
        validate_out_zip_target(&args.dir, zip_path, &args.private_key_file)?;
    }
    let total_bytes: u64 = files.values().map(|e| e.bytes).sum();
    let file_count = files.len();

    let payload = RuntimeManifestPayload {
        schema_version: 1,
        runtime_version: args.runtime_version.clone(),
        platform: PWSH_RUNTIME_PLATFORM.to_owned(),
        protocol_version: args.protocol_version,
        trim_profile: args.trim_profile.clone(),
        files,
    };
    let manifest_bytes = build_signed_runtime_manifest(&payload, &signing_key)?;
    let manifest_path = args.dir.join("runtime-manifest.json");
    write_manifest_file_atomic(
        &manifest_path,
        None,
        &[&args.private_key_file],
        &manifest_bytes,
    )?;

    let post_commit: Result<SignedRuntimeResult, String> = (|| {
        let read_back = read_bounded_regular_file(
            &manifest_path,
            MAX_RUNTIME_MANIFEST_BYTES as u64,
            "runtime-manifest.json",
        )?;
        let manifest_sha256 = format!("{:x}", Sha256::digest(&read_back));
        let signed: SignedRuntimeManifest = serde_json::from_slice(&read_back)
            .map_err(|_| "自检读取 runtime-manifest.json 失败。".to_owned())?;
        release_key
            .verify_domain_signature(
                PWSH_RUNTIME_DOMAIN,
                signed.payload.as_bytes(),
                &signed.signature,
            )
            .map_err(|_| "runtime-manifest.json 自检验签失败。".to_owned())?;
        let verified_payload = parse_manifest_payload(&signed.payload, args.protocol_version)?;
        let rescan = scan_runtime_files(&args.dir)?;
        if rescan != verified_payload.files {
            return Err("签名期间 PowerShell 运行时目录内容发生变化，自检失败。".into());
        }

        let out_zip = match &args.out_zip {
            Some(zip_path) => {
                let (zip_bytes, zip_sha256) = write_pwsh_runtime_zip(
                    &args.dir,
                    &rescan,
                    &read_back,
                    zip_path,
                    &args.private_key_file,
                )?;
                Some((zip_path.clone(), zip_bytes, zip_sha256))
            }
            None => None,
        };
        Ok(SignedRuntimeResult {
            file_count,
            total_bytes,
            key_fingerprint: release_key.fingerprint(),
            manifest_path: manifest_path.clone(),
            manifest_sha256,
            out_zip,
        })
    })();
    match post_commit {
        Ok(res) => Ok(res),
        Err(err) => {
            let _ = fs::remove_file(&manifest_path);
            Err(err)
        }
    }
}

pub fn run_sign_pwsh_runtime(raw_args: impl Iterator<Item = String>) -> Result<(), String> {
    let args = parse_sign_pwsh_runtime_args(raw_args)?;
    let lock: RuntimeLock =
        serde_json::from_str(include_str!("../../../tools/cst-pwsh/runtime.lock.json"))
            .map_err(|e| format!("runtime.lock.json 格式无效：{e}"))?;
    let res = sign_pwsh_runtime_dir(&args, &lock)?;
    println!(
        "[xtask] sign-pwsh-runtime PASS: version={} files={} bytes={} keyFingerprint={} manifestSha256={} manifest={}",
        args.runtime_version,
        res.file_count,
        res.total_bytes,
        res.key_fingerprint,
        res.manifest_sha256,
        res.manifest_path.display()
    );
    if let Some((zip_path, zip_bytes, zip_sha256)) = res.out_zip {
        println!(
            "[xtask] sign-pwsh-runtime ZIP: bytes={} sha256={} path={}",
            zip_bytes,
            zip_sha256,
            zip_path.display()
        );
    }
    Ok(())
}

struct VerifyPwshRuntimeArgs {
    dir: PathBuf,
    strict_keyless_env: bool,
    check_lock: bool,
    lock_file: Option<PathBuf>,
    expected_manifest_sha256: Option<String>,
    expected_version: Option<String>,
    protocol_version: u32,
}

fn parse_verify_pwsh_runtime_args(
    mut args: impl Iterator<Item = String>,
) -> Result<VerifyPwshRuntimeArgs, String> {
    let mut dir: Option<PathBuf> = None;
    let mut strict_keyless_env = false;
    let mut check_lock = false;
    let mut lock_file: Option<PathBuf> = None;
    let mut expected_manifest_sha256: Option<String> = None;
    let mut expected_version: Option<String> = None;
    let mut protocol_version = PWSH_PROTOCOL_VERSION;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" => {
                let raw = args
                    .next()
                    .ok_or("--dir 需要内置 PowerShell 运行时目录路径。")?;
                dir = Some(PathBuf::from(raw));
            }
            "--strict-keyless-env" => strict_keyless_env = true,
            "--check-lock" => check_lock = true,
            "--lock-file" => {
                let raw = args
                    .next()
                    .ok_or("--lock-file 需要 runtime.lock.json 路径。")?;
                lock_file = Some(PathBuf::from(raw));
            }
            "--expected-manifest-sha256" => {
                let raw = args
                    .next()
                    .ok_or("--expected-manifest-sha256 需要 64 位小写 SHA-256。")?
                    .trim()
                    .to_ascii_lowercase();
                if !is_lower_hex_len(&raw, 64) {
                    return Err(
                        "--expected-manifest-sha256 必须为 64 位小写十六进制 SHA-256。".into(),
                    );
                }
                expected_manifest_sha256 = Some(raw);
            }
            "--expected-version" => {
                let raw = args.next().ok_or("--expected-version 需要运行时版本号。")?;
                if raw.trim().is_empty() || raw.len() > 64 {
                    return Err("无效的 --expected-version。".into());
                }
                expected_version = Some(raw);
            }
            "--protocol" => {
                let raw = args.next().ok_or("--protocol 需要正整数协议版本号。")?;
                protocol_version = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| format!("无效的 --protocol：{raw}"))?;
            }
            other => return Err(format!("未知的 verify-pwsh-runtime 参数：{other}")),
        }
    }

    let dir = dir.ok_or("必须通过 --dir <path> 指定待验签的 PowerShell 运行时目录。")?;
    Ok(VerifyPwshRuntimeArgs {
        dir,
        strict_keyless_env,
        check_lock,
        lock_file,
        expected_manifest_sha256,
        expected_version,
        protocol_version,
    })
}

struct VerifiedRuntimeDirResult {
    runtime_version: String,
    file_count: usize,
    total_bytes: u64,
    key_fingerprint: String,
    manifest_sha256: String,
}

fn verify_pwsh_runtime_dir_with_key(
    args: &VerifyPwshRuntimeArgs,
    lock: &RuntimeLock,
    runtime_key: &ReleaseKey,
) -> Result<VerifiedRuntimeDirResult, String> {
    let dir_meta = fs::symlink_metadata(&args.dir)
        .map_err(|e| format!("无法读取运行时目录 {}：{e}", args.dir.display()))?;
    if cst_os::is_reparse_or_symlink(&dir_meta) || !dir_meta.is_dir() {
        return Err("PowerShell 运行时目录无效或包含符号链接/重解析点。".into());
    }

    let manifest_path = args.dir.join("runtime-manifest.json");
    let manifest_bytes = read_bounded_regular_file(
        &manifest_path,
        MAX_RUNTIME_MANIFEST_BYTES as u64,
        "runtime-manifest.json",
    )?;
    let manifest_sha256 = format!("{:x}", Sha256::digest(&manifest_bytes));
    if let Some(expected_sha) = &args.expected_manifest_sha256
        && manifest_sha256 != *expected_sha
    {
        return Err(format!(
            "runtime-manifest.json 摘要（{manifest_sha256}）与预期（{expected_sha}）不一致。"
        ));
    }

    let signed: SignedRuntimeManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| "runtime-manifest.json 格式无效。".to_owned())?;
    runtime_key
        .verify_domain_signature(
            PWSH_RUNTIME_DOMAIN,
            signed.payload.as_bytes(),
            &signed.signature,
        )
        .map_err(|_| "PowerShell 运行时 Ed25519 签名验证失败。".to_owned())?;
    let payload = parse_manifest_payload(&signed.payload, args.protocol_version)?;
    if let Some(expected_ver) = &args.expected_version
        && payload.runtime_version != *expected_ver
    {
        return Err(format!(
            "PowerShell 运行时版本号（{}）与预期（{expected_ver}）不一致。",
            payload.runtime_version
        ));
    }

    let exe_bytes = read_bounded_regular_file(
        &args.dir.join("cst-pwsh.exe"),
        MAX_RUNTIME_FILE_BYTES,
        "cst-pwsh.exe",
    )?;
    verify_pe64_windows_cui_binary(&exe_bytes, "cst-pwsh.exe")?;

    let cfg_bytes = read_bounded_regular_file(
        &args.dir.join("powershell.config.json"),
        64 * 1024,
        "powershell.config.json",
    )?;
    verify_pwsh_config_bytes(&cfg_bytes)?;

    let actual_files = scan_runtime_files(&args.dir)?;
    if actual_files != payload.files {
        return Err("PowerShell 运行时目录文件内容与签名清单不一致。".into());
    }
    lock.validate(&actual_files)?;

    let total_bytes: u64 = actual_files.values().map(|e| e.bytes).sum();
    let key_fingerprint = runtime_key.fingerprint();
    if args.check_lock {
        if payload.runtime_version != lock.runtime_version {
            return Err(format!(
                "PowerShell 运行时版本号（{}）与 runtime.lock.json（{}）不一致。",
                payload.runtime_version, lock.runtime_version
            ));
        }
        if payload.platform != lock.platform {
            return Err(format!(
                "PowerShell 运行时平台（{}）与 runtime.lock.json（{}）不一致。",
                payload.platform, lock.platform
            ));
        }
        if payload.protocol_version != lock.protocol_version {
            return Err(format!(
                "PowerShell 运行时协议版本（{}）与 runtime.lock.json（{}）不一致。",
                payload.protocol_version, lock.protocol_version
            ));
        }
        if payload.trim_profile != lock.default_trim_profile {
            return Err(format!(
                "PowerShell 运行时裁剪档位（{}）与 runtime.lock.json（{}）不一致。",
                payload.trim_profile, lock.default_trim_profile
            ));
        }
        let locked = lock
            .presigned_archive
            .as_ref()
            .ok_or("runtime.lock.json 缺少 presignedArchive 锁定信息。")?;
        let parsed_url = validate_release_url(&locked.url)?;
        if parsed_url.query().is_some() || parsed_url.fragment().is_some() {
            return Err(
                "runtime.lock.json 的 presignedArchive.url 不允许含查询参数或片段。".into(),
            );
        }
        if locked.bytes == 0 || !is_lower_hex_len(&locked.sha256, 64) {
            return Err("runtime.lock.json 的 presignedArchive 归档大小或摘要无效。".into());
        }
        if !is_lower_hex_len(&locked.manifest_sha256, 64) {
            return Err("runtime.lock.json 的 presignedArchive.manifestSha256 格式无效。".into());
        }
        if locked.key_fingerprint != key_fingerprint {
            return Err(format!(
                "runtime.lock.json 公钥指纹（{}）与当前验签公钥（{key_fingerprint}）不一致。",
                locked.key_fingerprint
            ));
        }
        if locked.manifest_sha256 != manifest_sha256 {
            return Err(format!(
                "runtime-manifest.json 摘要（{manifest_sha256}）与 runtime.lock.json（{}）不一致。",
                locked.manifest_sha256
            ));
        }
        if locked.file_count != actual_files.len() || locked.total_bytes != total_bytes {
            return Err(format!(
                "PowerShell 运行时文件数/总字节数（{} / {total_bytes}）与 runtime.lock.json（{} / {}）不一致。",
                actual_files.len(),
                locked.file_count,
                locked.total_bytes
            ));
        }
    }

    Ok(VerifiedRuntimeDirResult {
        runtime_version: payload.runtime_version,
        file_count: actual_files.len(),
        total_bytes,
        key_fingerprint,
        manifest_sha256,
    })
}

pub fn run_verify_pwsh_runtime(raw_args: impl Iterator<Item = String>) -> Result<(), String> {
    let args = parse_verify_pwsh_runtime_args(raw_args)?;
    if args.strict_keyless_env {
        crate::check_build_env_secret_vars(
            env::var_os(ENV_PRIVATE_KEY_FILE).is_some(),
            env::var_os(ENV_ADMIN_TOKEN).is_some(),
        )?;
    }
    let lock: RuntimeLock = match &args.lock_file {
        Some(path) => {
            let raw = read_bounded_regular_file(path, 512 * 1024, "runtime.lock.json")?;
            serde_json::from_slice(&raw).map_err(|e| format!("无法解析 {}：{e}", path.display()))?
        }
        None => serde_json::from_str(include_str!("../../../tools/cst-pwsh/runtime.lock.json"))
            .map_err(|e| format!("runtime.lock.json 格式无效：{e}"))?,
    };
    let runtime_key = configured_runtime_key()?;
    let res = verify_pwsh_runtime_dir_with_key(&args, &lock, &runtime_key)?;
    println!(
        "[xtask] verify-pwsh-runtime PASS: version={} files={} bytes={} keyFingerprint={} manifestSha256={}",
        res.runtime_version,
        res.file_count,
        res.total_bytes,
        res.key_fingerprint,
        res.manifest_sha256
    );
    Ok(())
}

fn verify_pe64_rdata_single_root_marker(
    bytes: &[u8],
    marker: &[u8],
    rel: &str,
    _expected_manifest_url: &str,
) -> Result<(), String> {
    let rodata_ranges = verify_pe64_windows_gui_sections(bytes, rel)?;
    let prefix = UPDATE_ROOT_MARKER_PREFIX;
    if bytes.len() < marker.len() {
        return Err(format!("{rel} 体积过小，缺少编译期信任根标记。"));
    }
    let mut matched_offsets = Vec::new();
    let mut pos = 0usize;
    while pos + prefix.len() <= bytes.len() {
        if &bytes[pos..pos + prefix.len()] == prefix {
            if pos + marker.len() > bytes.len() || &bytes[pos..pos + marker.len()] != marker {
                return Err(format!(
                    "{rel} 包含不匹配的编译期更新源或公钥静态标记，拒绝继续。"
                ));
            }
            matched_offsets.push(pos);
        }
        pos += 1;
    }
    if matched_offsets.len() != 1 {
        return Err(format!(
            "{rel} 编译期更新源静态标记数量异常（期望唯一 1 处，实际 {} 处），拒绝继续。",
            matched_offsets.len()
        ));
    }
    let off = matched_offsets[0];
    let end = off + marker.len();
    if !rodata_ranges
        .iter()
        .any(|&(sec_start, sec_end)| off >= sec_start && end <= sec_end)
    {
        return Err(format!(
            "{rel} 编译期更新源静态标记未位于 PE 只读数据节（.rdata）内，拒绝继续。"
        ));
    }
    Ok(())
}

/// Pure-Rust static verification that both `app/cst-updater.exe` and `app/cst-server.exe` are
/// valid PE32+ GUI executables embedding a single exact `CST_UPDATE_ROOT_V1` block inside `.rdata`.
pub fn verify_static_binary_update_root(
    dist_dir: &Path,
    expected_manifest_url: &str,
    expected_public_key_b64: &str,
) -> Result<(), String> {
    let marker = format_update_root_marker(expected_manifest_url, expected_public_key_b64);
    for rel in [UPDATER_EXE_PATH, SERVER_EXE_PATH] {
        let bytes = read_bounded_regular_file(&dist_dir.join(rel), MAX_SERVER_ARCHIVE_BYTES, rel)?;
        verify_pe64_rdata_single_root_marker(&bytes, &marker, rel, expected_manifest_url)?;
    }
    Ok(())
}

pub fn resolve_update_build_config(
    channel: Option<DistChannel>,
    require: bool,
) -> Result<Option<UpdateBuildConfig>, String> {
    let env_url = env::var(ENV_MANIFEST_URL).ok();
    let env_key = env::var(ENV_PUBLIC_KEY).ok();
    resolve_update_build_config_from_values(
        channel,
        require,
        env_url.as_deref(),
        env_key.as_deref(),
    )
}

pub fn resolve_update_build_config_from_values(
    channel: Option<DistChannel>,
    require: bool,
    env_url: Option<&str>,
    env_key: Option<&str>,
) -> Result<Option<UpdateBuildConfig>, String> {
    let u_opt = env_url.map(str::trim).filter(|s| !s.is_empty());
    let k_opt = env_key.map(str::trim).filter(|s| !s.is_empty());

    let (url, key_b64) = match channel {
        Some(DistChannel::Disabled) => {
            if require {
                return Err("--channel disabled 不能与 --require-update-config 同时使用。".into());
            }
            return Ok(None);
        }
        Some(DistChannel::Stable) | Some(DistChannel::Beta) => {
            let target_url = if channel == Some(DistChannel::Beta) {
                OFFICIAL_BETA_MANIFEST_URL.to_owned()
            } else {
                OFFICIAL_MANIFEST_URL.to_owned()
            };
            let target_key = match k_opt {
                Some(k) if is_disabled_update_sentinel(k) => {
                    return Err(format!(
                        "显式指定在线通道时环境变量 {ENV_PUBLIC_KEY} 不能设为禁用值。"
                    ));
                }
                Some(k) => k.to_owned(),
                None => OFFICIAL_PUBLIC_KEY_B64.to_owned(),
            };
            (target_url, target_key)
        }
        None => {
            if u_opt.is_some_and(is_disabled_update_sentinel)
                || k_opt.is_some_and(is_disabled_update_sentinel)
            {
                if require {
                    return Err(format!(
                        "启用 --require-update-config 时 {ENV_MANIFEST_URL} 与 {ENV_PUBLIC_KEY} 不能设为禁用值。"
                    ));
                }
                return Ok(None);
            }
            (
                u_opt.unwrap_or(OFFICIAL_MANIFEST_URL).to_owned(),
                k_opt.unwrap_or(OFFICIAL_PUBLIC_KEY_B64).to_owned(),
            )
        }
    };

    let parsed = validate_release_url(&url)?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!("{ENV_MANIFEST_URL} 不允许包含查询参数或片段。"));
    }
    let (_, _, fp) = parse_canonical_public_key(&key_b64)?;
    Ok(Some(UpdateBuildConfig {
        manifest_url: url,
        public_key_b64: key_b64,
        public_key_fingerprint: fp,
    }))
}

pub fn expected_channel_manifest_url(base_url: &str, channel: &str) -> Result<String, String> {
    let base = base_url.trim().trim_end_matches('/');
    let parsed_base = validate_release_url(base)?;
    if parsed_base.query().is_some() || parsed_base.fragment().is_some() {
        return Err("公开基址 URL 不允许包含查询参数或片段。".into());
    }
    match channel {
        "stable" => Ok(format!("{base}/latest")),
        "beta" => Ok(format!("{base}/beta")),
        other => Err(format!(
            "不支持的发布通道：{other}（仅允许 stable 或 beta）。"
        )),
    }
}

/// Allowed compiled-in manifest URLs for a target publish channel:
/// - `stable` only accepts `/latest` builds (rejects beta-only `/beta` builds);
/// - `beta` accepts both `/beta` builds and formal `/latest` builds (since formal binaries support
///   runtime channel switching and formal releases sync both `/latest` and `/beta` pointers).
pub fn allowed_channel_manifest_urls(base_url: &str, channel: &str) -> Result<Vec<String>, String> {
    let primary = expected_channel_manifest_url(base_url, channel)?;
    match channel {
        "stable" => Ok(vec![primary]),
        "beta" => {
            let stable_url = expected_channel_manifest_url(base_url, "stable")?;
            Ok(vec![primary, stable_url])
        }
        other => Err(format!(
            "不支持的发布通道：{other}（仅允许 stable 或 beta）。"
        )),
    }
}

pub fn run_keygen(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut out_path: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => {
                let raw = args.next().ok_or("--out 需要私钥输出路径。")?;
                out_path = Some(PathBuf::from(raw));
            }
            other => return Err(format!("未知的 keygen 参数：{other}")),
        }
    }
    let out_path = out_path.ok_or("keygen 必须通过 --out <key-file> 指定私钥文件路径。")?;
    let (pub_b64, fp) = generate_keypair_file(&out_path)?;
    println!("[xtask] keygen OK");
    println!("publicKey={pub_b64}");
    println!("fingerprint={fp}");
    println!("privateKeyFile={}", out_path.display());
    Ok(())
}

pub fn generate_keypair_file(out_path: &Path) -> Result<(String, String), String> {
    if out_path.exists() {
        return Err(format!(
            "私钥目标文件已存在，拒绝覆盖：{}",
            out_path.display()
        ));
    }
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建私钥目录 {}：{e}", parent.display()))?;
    }

    let (seed, verifying_bytes) = {
        let mut chosen = None;
        for _ in 0..8 {
            let mut candidate = Zeroizing::new([0u8; 32]);
            rand::fill(candidate.as_mut());
            let signing = SigningKey::from_bytes(&candidate);
            let pub_bytes = *signing.verifying_key().as_bytes();
            if ReleaseKey::from_bytes(&pub_bytes).is_ok() {
                chosen = Some((candidate, pub_bytes));
                break;
            }
        }
        chosen.ok_or("无法生成合法的 Ed25519 密钥对。")?
    };

    let mut encoded_seed = Zeroizing::new(STANDARD.encode(seed.as_slice()));
    encoded_seed.push('\n');

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(out_path)
        .map_err(|e| format!("无法创建私钥文件 {}：{e}", out_path.display()))?;
    file.write_all(encoded_seed.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("写入私钥文件失败：{e}"))?;

    let pub_b64 = STANDARD.encode(verifying_bytes);
    let fp = public_key_fingerprint(&verifying_bytes);
    Ok((pub_b64, fp))
}

pub(crate) type LoadedSigningKey = (
    SigningKey,
    ReleaseKey,
    String,
    Zeroizing<[u8; 32]>,
    cst_os::FileIdentity,
);

pub(crate) fn load_signing_key(path: &Path) -> Result<LoadedSigningKey, String> {
    let (mut file, key_id, len) = open_regular_file_pinned(path, "签名私钥文件")?;
    if len == 0 || len > 4096 {
        return Err("签名私钥文件体积无效或超过 4096 字节上限。".into());
    }
    let mut raw_vec = Vec::with_capacity(len as usize);
    (&mut file)
        .take(4097)
        .read_to_end(&mut raw_vec)
        .map_err(|e| format!("读取签名私钥文件失败：{e}"))?;
    let raw_bytes = Zeroizing::new(raw_vec);
    if raw_bytes.is_empty() || raw_bytes.len() > 4096 {
        return Err("签名私钥文件体积无效或超过 4096 字节上限。".into());
    }
    let text = Zeroizing::new(
        std::str::from_utf8(&raw_bytes)
            .map_err(|_| "私钥文件必须为 UTF-8 编码。".to_owned())?
            .trim()
            .to_owned(),
    );
    let decoded = Zeroizing::new(
        STANDARD
            .decode(text.as_bytes())
            .map_err(|_| "私钥文件不是有效的标准 Base64 编码。".to_owned())?,
    );
    let seed: Zeroizing<[u8; 32]> = Zeroizing::new(
        decoded
            .as_slice()
            .try_into()
            .map_err(|_| "私钥必须为 32 字节 Ed25519 种子。".to_owned())?,
    );
    let signing = SigningKey::from_bytes(&seed);
    let pub_bytes = *signing.verifying_key().as_bytes();
    let release_key = ReleaseKey::from_bytes(&pub_bytes)?;
    let pub_b64 = STANDARD.encode(pub_bytes);
    Ok((signing, release_key, pub_b64, seed, key_id))
}

/// Rejects any release archive or release notes that accidentally contain the active Ed25519
/// signing secret in raw bytes, standard/URL-safe Base64 (with or without padding), or hex.
/// Never echoes any matched bytes.
pub(crate) fn verify_no_signing_key_leak(
    seed: &[u8; 32],
    zip_bytes: &[u8],
    release_notes: &str,
) -> Result<(), String> {
    cst_updater::verify::validate_zip_bounds_bytes(zip_bytes)?;
    let std_b64 = Zeroizing::new(STANDARD.encode(seed));
    let std_unpad = Zeroizing::new(std_b64.trim_end_matches('=').to_owned());
    let url_b64 = Zeroizing::new(URL_SAFE.encode(seed));
    let url_unpad = Zeroizing::new(URL_SAFE_NO_PAD.encode(seed));
    let mut lower_hex = Zeroizing::new(String::with_capacity(64));
    for b in seed {
        use std::fmt::Write as _;
        let _ = write!(&mut *lower_hex, "{b:02x}");
    }

    let contains_any = |haystack: &[u8]| -> bool {
        let needles: &[&[u8]] = &[
            seed.as_slice(),
            std_b64.as_bytes(),
            std_unpad.as_bytes(),
            url_b64.as_bytes(),
            url_unpad.as_bytes(),
        ];
        needles
            .iter()
            .any(|n| !n.is_empty() && haystack.windows(n.len()).any(|w| w == *n))
            || haystack
                .windows(lower_hex.len())
                .any(|w| w.eq_ignore_ascii_case(lower_hex.as_bytes()))
    };

    if contains_any(release_notes.as_bytes()) || contains_any(zip_bytes) {
        return Err("安全阻断：更新说明或待签归档疑似包含当前签名私钥材料，拒绝签名。".into());
    }
    let max_unpacked = cst_updater::manifest::MAX_UNPACKED_BYTES;
    let mut total_scanned = 0u64;
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("发行 ZIP 格式无效：{e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取发行 ZIP 条目失败：{e}"))?;
        if entry.size() > max_unpacked
            || total_scanned
                .checked_add(entry.size())
                .is_none_or(|sum| sum > max_unpacked)
        {
            return Err("发行 ZIP 声明解压总体积超出安全上限，拒绝扫描或签名。".into());
        }
        let mut entry_read = 0u64;
        let mut tail = Zeroizing::new(Vec::new());
        let mut buf = Zeroizing::new([0u8; 64 * 1024]);
        loop {
            let remaining = max_unpacked.saturating_sub(total_scanned);
            let max_chunk = (buf.len() as u64).min(remaining.saturating_add(1)) as usize;
            let n = entry
                .read(&mut buf[..max_chunk])
                .map_err(|e| format!("扫描发行 ZIP 条目失败：{e}"))?;
            if n == 0 {
                break;
            }
            entry_read = entry_read.saturating_add(n as u64);
            total_scanned = total_scanned.saturating_add(n as u64);
            if entry_read > entry.size() || total_scanned > max_unpacked {
                return Err("发行 ZIP 实际解压字节超出声明值或安全上限，拒绝签名。".into());
            }
            tail.extend_from_slice(&buf[..n]);
            if contains_any(&tail) {
                return Err("安全阻断：待签归档内部条目包含当前签名私钥材料，拒绝签名。".into());
            }
            if tail.len() > 128 {
                let drop_n = tail.len() - 128;
                tail.drain(..drop_n);
            }
        }
    }
    Ok(())
}

struct TempWorkDir(PathBuf);

impl TempWorkDir {
    fn create(prefix: &str) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "{prefix}-{}-{stamp}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir)
            .map_err(|e| format!("无法创建隔离工作目录 {}：{e}", dir.display()))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct SignReleaseArgs {
    pub dist_dir: Option<PathBuf>,
    pub zip_path: PathBuf,
    pub attestation_path: PathBuf,
    pub expected_attestation_sha256: String,
    pub expected_commit: String,
    pub version: Option<String>,
    pub min_upgradable: String,
    pub base_url: String,
    pub notes_file: Option<PathBuf>,
    pub notes_inline: Option<String>,
    pub out_path: PathBuf,
    pub private_key_file: PathBuf,
}

fn parse_sign_release_args(
    mut args: impl Iterator<Item = String>,
) -> Result<SignReleaseArgs, String> {
    let mut dist_dir: Option<PathBuf> = None;
    let mut zip_path: Option<PathBuf> = None;
    let mut attestation_path: Option<PathBuf> = None;
    let mut expected_attestation_sha256: Option<String> = None;
    let mut expected_commit: Option<String> = None;
    let mut version: Option<String> = None;
    let mut min_upgradable: Option<String> = None;
    let mut base_url = DEFAULT_PUBLIC_BASE_URL.to_owned();
    let mut notes_file: Option<PathBuf> = None;
    let mut notes_inline: Option<String> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut private_key_file: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dist-dir" => {
                dist_dir = Some(PathBuf::from(
                    args.next().ok_or("--dist-dir 需要干净发行树目录。")?,
                ));
            }
            "--zip" => {
                zip_path = Some(PathBuf::from(
                    args.next().ok_or("--zip 需要发行 ZIP 路径。")?,
                ));
            }
            "--attestation" => {
                attestation_path = Some(PathBuf::from(
                    args.next()
                        .ok_or("--attestation 需要无私钥构建机产出的构建证明文件路径。")?,
                ));
            }
            "--expected-attestation-sha256" => {
                expected_attestation_sha256 = Some(args.next().ok_or(
                    "--expected-attestation-sha256 需要构建证明文件的 64 位 SHA-256 摘要。",
                )?);
            }
            "--expected-commit" => {
                expected_commit = Some(
                    args.next()
                        .ok_or("--expected-commit 需要获准发布的完整 40 位 Git 提交哈希。")?,
                );
            }
            "--version" => {
                version = Some(args.next().ok_or("--version 需要版本号。")?);
            }
            "--min-upgradable" => {
                min_upgradable = Some(
                    args.next()
                        .ok_or("--min-upgradable 需要最低可升级版本号。")?,
                );
            }
            "--base-url" => {
                base_url = args.next().ok_or("--base-url 需要公开基址 URL。")?;
            }
            "--notes-file" => {
                notes_file = Some(PathBuf::from(
                    args.next().ok_or("--notes-file 需要更新说明文件路径。")?,
                ));
            }
            "--notes" => {
                notes_inline = Some(args.next().ok_or("--notes 需要更新说明文本。")?);
            }
            "--out" => {
                out_path = Some(PathBuf::from(
                    args.next().ok_or("--out 需要签名清单输出路径。")?,
                ));
            }
            "--private-key-file" => {
                private_key_file = Some(PathBuf::from(
                    args.next().ok_or("--private-key-file 需要私钥文件路径。")?,
                ));
            }
            other => return Err(format!("未知的 sign-release 参数：{other}")),
        }
    }

    let zip_path = zip_path.ok_or("sign-release 必须指定 --zip <path>。")?;
    let attestation_path =
        attestation_path.ok_or("sign-release 必须通过 --attestation <path> 指定构建证明文件。")?;
    let expected_attestation_sha256 = expected_attestation_sha256
        .ok_or("sign-release 必须通过命令行参数 --expected-attestation-sha256 <64-hex> 指定带外核验的构建证明 SHA-256。")?
        .trim()
        .to_ascii_lowercase();
    if !is_lower_hex_len(&expected_attestation_sha256, 64) {
        return Err("--expected-attestation-sha256 必须为 64 位小写十六进制 SHA-256 摘要。".into());
    }
    let expected_commit = expected_commit
        .ok_or("sign-release 必须通过命令行参数 --expected-commit <40-hex> 指定获准发布的 Git 提交哈希。")?
        .trim()
        .to_ascii_lowercase();
    if !is_lower_hex_len(&expected_commit, 40) {
        return Err("--expected-commit 必须为完整 40 位小写十六进制 Git 提交哈希。".into());
    }
    let min_upgradable =
        min_upgradable.ok_or("sign-release 必须指定 --min-upgradable <vX.Y.Z>。")?;
    let out_path = out_path.ok_or("sign-release 必须指定 --out <manifest.signed.json>。")?;
    let private_key_file = resolve_private_key_path(private_key_file)?;
    if notes_file.is_some() && notes_inline.is_some() {
        return Err("--notes-file 与 --notes 不能同时指定。".into());
    }

    Ok(SignReleaseArgs {
        dist_dir,
        zip_path,
        attestation_path,
        expected_attestation_sha256,
        expected_commit,
        version,
        min_upgradable,
        base_url,
        notes_file,
        notes_inline,
        out_path,
        private_key_file,
    })
}

fn resolve_private_key_path(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    match explicit {
        Some(p) => Ok(p),
        None => env::var(ENV_PRIVATE_KEY_FILE)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                format!(
                    "必须通过 --private-key-file 或环境变量 {ENV_PRIVATE_KEY_FILE} 指定私钥文件。"
                )
            }),
    }
}

pub fn run_sign_release(raw_args: impl Iterator<Item = String>) -> Result<(), String> {
    let args = parse_sign_release_args(raw_args)?;
    let summary = sign_release(&args)?;
    println!(
        "[xtask] sign-release PASS: version={} size={} unpackedSize={} sha256={}",
        summary.version, summary.archive_size, summary.unpacked_size, summary.archive_sha256
    );
    println!("[xtask] archive.url={}", summary.archive_url);
    println!("[xtask] manifest={}", args.out_path.display());
    Ok(())
}

pub struct SignReleaseSummary {
    pub version: String,
    pub archive_url: String,
    pub archive_size: u64,
    pub unpacked_size: u64,
    pub archive_sha256: String,
    pub manifest_bytes: Vec<u8>,
}

/// Offline release signing: strictly verifies pure cryptographic digests against the trusted
/// build attestation produced by `xtask dist` on the keyless build host BEFORE unpacking any
/// archive bytes. Never executes any binary from `--dist-dir` or `--zip` under the signing account.
pub fn sign_release(args: &SignReleaseArgs) -> Result<SignReleaseSummary, String> {
    if let Some(ref explicit_ver) = args.version {
        if explicit_ver.contains('+') {
            return Err("发布版本号不能包含 + 构建元数据，需与服务端路由规则一致。".into());
        }
        cst_updater::manifest::version(explicit_ver)?;
    }
    let parsed_min = cst_updater::manifest::version(&args.min_upgradable)?;

    let base_url = args.base_url.trim().trim_end_matches('/');
    let parsed_base = validate_release_url(base_url)?;
    if parsed_base.query().is_some() || parsed_base.fragment().is_some() {
        return Err("--base-url 不允许包含查询参数或片段。".into());
    }

    let expected_commit = args.expected_commit.trim().to_ascii_lowercase();
    if !is_lower_hex_len(&expected_commit, 40) {
        return Err("--expected-commit 必须为完整 40 位小写十六进制 Git 提交哈希。".into());
    }

    // 1. Authenticate build attestation & commit BEFORE reading or unpacking any archive!
    let attestation = read_and_verify_build_attestation(
        &args.attestation_path,
        &args.expected_attestation_sha256,
    )?;
    if attestation.schema_version != 1 || attestation.platform != "windows-x86_64" {
        return Err("构建证明 schemaVersion 或 platform 不受支持。".into());
    }
    if !attestation.update_enabled || !attestation.verified_key_probe {
        return Err(
            "构建证明未通过无私钥构建环境的双程序公钥自检（updateEnabled / verifiedKeyProbe 必须为 true），拒绝签名。"
                .into(),
        );
    }
    if attestation.version.contains('+') {
        return Err("发布版本号不能包含 + 构建元数据，需与服务端路由规则一致。".into());
    }
    let parsed_att_ver = cst_updater::manifest::version(&attestation.version)?;
    if parsed_min > parsed_att_ver {
        return Err("min-upgradable 版本不能高于目标版本。".into());
    }
    if let Some(ref explicit_ver) = args.version
        && *explicit_ver != attestation.version
    {
        return Err("构建证明版本与命令行指定版本不一致，拒绝签名。".into());
    }
    if !is_lower_hex_len(&attestation.git_commit, 40) || attestation.git_commit != expected_commit {
        return Err("构建证明提交哈希无效或与获准发布提交不一致，拒绝签名。".into());
    }
    let parsed_att_url = validate_release_url(&attestation.manifest_url)?;
    if parsed_att_url.query().is_some()
        || parsed_att_url.fragment().is_some()
        || !attestation
            .manifest_url
            .starts_with(&format!("{base_url}/"))
    {
        return Err("构建证明清单地址与当前发布基址不匹配，拒绝签名。".into());
    }

    let (signing_key, release_key, signing_pub_b64, signing_seed, signing_key_id) =
        load_signing_key(&args.private_key_file)?;
    let signing_pub_fp = release_key.fingerprint();
    if attestation.update_public_key_fingerprint != signing_pub_fp {
        return Err(format!(
            "构建证明公钥指纹无效或与当前签名私钥公钥指纹（{signing_pub_fp}）不一致，拒绝签名。"
        ));
    }

    // 2. Read bounded immutable ZIP snapshot, verify archive size + SHA-256, AND scan for secret
    //    key material BEFORE unpacking or inspecting any inner file!
    let zip_bytes =
        read_bounded_regular_file(&args.zip_path, MAX_SERVER_ARCHIVE_BYTES, "发行 ZIP")?;
    let archive_size = zip_bytes.len() as u64;
    let archive_sha256 = format!("{:x}", Sha256::digest(&zip_bytes));
    let version = attestation.version.clone();
    let expected_archive_filename = format!("cst-pilot-{version}-windows-x64.zip");
    if attestation.archive_filename != expected_archive_filename
        || attestation.archive_size != archive_size
        || attestation.archive_sha256 != archive_sha256
    {
        return Err("发行 ZIP 的文件名、体积或 SHA-256 与构建证明不一致，拒绝解包或签名。".into());
    }
    let release_notes = read_bounded_release_notes(
        &args.notes_file,
        &args.notes_inline,
        &args.private_key_file,
        &signing_key_id,
    )?;
    verify_no_signing_key_leak(&signing_seed, &zip_bytes, &release_notes)?;

    // 3. Verify PE64/.rdata/BUILD-INFO/SHA256SUMS/binary-digests directly on in-memory `zip_bytes`!
    let in_mem = verify_in_memory_zip_release_invariants(
        &zip_bytes,
        &version,
        &attestation.manifest_url,
        &signing_pub_b64,
        &signing_pub_fp,
    )?;
    let actual_sums_sha256 = format!("{:x}", Sha256::digest(in_mem.sha256_sums.as_bytes()));
    if actual_sums_sha256 != attestation.sha256_sums_sha256 {
        return Err("待签发行包 app/SHA256SUMS 摘要与构建证明不一致，拒绝签名。".into());
    }
    if in_mem.built_at != attestation.built_at {
        return Err("BUILD-INFO.json 中的 builtAt 与构建证明不一致，拒绝签名。".into());
    }
    if attestation.unpacked_size != in_mem.unpacked_size {
        return Err("发行 ZIP 解压体积与构建证明不一致，拒绝签名。".into());
    }
    if in_mem.updater_exe_sha256 != attestation.updater_exe_sha256 {
        return Err(format!(
            "待签 {UPDATER_EXE_PATH} 摘要与构建证明不一致，拒绝签名。"
        ));
    }
    if in_mem.server_exe_sha256 != attestation.server_exe_sha256 {
        return Err(format!(
            "待签 {SERVER_EXE_PATH} 摘要与构建证明不一致，拒绝签名。"
        ));
    }

    let extracted_holder = TempWorkDir::create("cst-sign-extract")?;
    let extracted_kit = extracted_holder.path().join("cst-pilot");
    fs::create_dir_all(&extracted_kit)
        .map_err(|e| format!("无法创建临时解包目录 {}：{e}", extracted_kit.display()))?;
    cst_updater::verify::extract_clean_dist_archive_bytes(
        &zip_bytes,
        &extracted_kit,
        cst_updater::manifest::MAX_UNPACKED_BYTES,
    )?;

    let protected_inputs: [&Path; 3] = [
        &args.private_key_file,
        &args.zip_path,
        &args.attestation_path,
    ];
    if let Some(ref explicit_dist) = args.dist_dir {
        ensure_no_reparse_ancestors(explicit_dist, "--dist-dir")?;
        validate_output_path_not_aliasing(&args.out_path, Some(explicit_dist), &protected_inputs)?;
        cst_updater::verify::verify_clean_dist_tree(explicit_dist, &version)?;
        let dir_sums = read_bounded_regular_file(
            &explicit_dist.join(SHA256SUMS_PATH),
            MAX_SHA256SUMS_BYTES,
            SHA256SUMS_PATH,
        )?;
        let dir_sums_sha = format!("{:x}", Sha256::digest(&dir_sums));
        if dir_sums_sha != attestation.sha256_sums_sha256 {
            return Err(
                "待签 --dist-dir 的 app/SHA256SUMS 摘要与构建证明不一致，拒绝签名。".into(),
            );
        }
        let dir_upd_sha = format!(
            "{:x}",
            Sha256::digest(read_bounded_regular_file(
                &explicit_dist.join(UPDATER_EXE_PATH),
                MAX_SERVER_ARCHIVE_BYTES,
                UPDATER_EXE_PATH,
            )?)
        );
        if dir_upd_sha != attestation.updater_exe_sha256 {
            return Err(format!(
                "待签 {UPDATER_EXE_PATH} 摘要与构建证明不一致，拒绝签名。"
            ));
        }
        let dir_srv_sha = format!(
            "{:x}",
            Sha256::digest(read_bounded_regular_file(
                &explicit_dist.join(SERVER_EXE_PATH),
                MAX_SERVER_ARCHIVE_BYTES,
                SERVER_EXE_PATH,
            )?)
        );
        if dir_srv_sha != attestation.server_exe_sha256 {
            return Err(format!(
                "待签 {SERVER_EXE_PATH} 摘要与构建证明不一致，拒绝签名。"
            ));
        }
    } else {
        validate_output_path_not_aliasing(&args.out_path, None, &protected_inputs)?;
    }

    cst_updater::verify::verify_clean_dist_tree(&extracted_kit, &version)?;
    verify_canonical_release_defaults(&extracted_kit)?;

    let summary = emit_signed_manifest(
        &signing_key,
        &release_key,
        &version,
        &in_mem.built_at,
        &args.min_upgradable,
        base_url,
        release_notes,
        in_mem.sha256_sums,
        &zip_bytes,
        archive_size,
        in_mem.unpacked_size,
        archive_sha256,
        Some((&args.out_path, args.dist_dir.as_deref(), &protected_inputs)),
    )?;
    Ok(summary)
}

struct VerifiedInMemoryZip {
    sha256_sums: String,
    built_at: String,
    unpacked_size: u64,
    updater_exe_sha256: String,
    server_exe_sha256: String,
}

fn validate_build_info_bytes(
    build_info_bytes: &[u8],
    expected_version: &str,
    expected_pub_fp: &str,
) -> Result<String, String> {
    let build_info: serde_json::Value =
        serde_json::from_slice(build_info_bytes).map_err(|_| "BUILD-INFO.json 格式无效。")?;
    if build_info
        .get("version")
        .and_then(serde_json::Value::as_str)
        != Some(expected_version)
    {
        return Err("BUILD-INFO.json 中的 version 与发行包 VERSION 不一致。".into());
    }
    if build_info
        .get("platform")
        .and_then(serde_json::Value::as_str)
        != Some("windows-x86_64")
    {
        return Err("BUILD-INFO.json 缺少或包含无效的 platform（必须为 windows-x86_64）。".into());
    }
    if build_info
        .get("embedWeb")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("BUILD-INFO.json 缺少 embedWeb=true。".into());
    }
    if build_info
        .get("updateEnabled")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err(
            "BUILD-INFO.json 缺少 updateEnabled=true，该发行包未启用在线更新，拒绝签名。".into(),
        );
    }
    let Some(built_fp) = build_info
        .get("updatePublicKeyFingerprint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(
            "BUILD-INFO.json 缺少 updatePublicKeyFingerprint，请重新构建在线更新包后再签名。"
                .into(),
        );
    };
    if !is_lower_hex_len(built_fp, 16) || built_fp != expected_pub_fp {
        return Err(format!(
            "BUILD-INFO.json 构建内嵌公钥指纹无效或与当前签名私钥对应公钥指纹（{expected_pub_fp}）不一致，拒绝签名。"
        ));
    }
    let built_at = build_info
        .get("builtAt")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or("BUILD-INFO.json 缺少 builtAt 时间戳。")?;
    chrono::DateTime::parse_from_rfc3339(&built_at)
        .map_err(|_| "BUILD-INFO.json 中的 builtAt 不是有效的 RFC 3339 时间戳。")?;
    Ok(built_at)
}

/// Verifies ZIP central/local bounds, `VERSION`, `BUILD-INFO.json`, all 3 PE32+ GUI binaries,
/// `.rdata` single trust-root marker, canonical default configs, all required licenses, and
/// `SHA256SUMS` directly from the immutable `zip_bytes` buffer in RAM.
fn verify_in_memory_zip_release_invariants(
    zip_bytes: &[u8],
    expected_version: &str,
    expected_channel_url: &str,
    expected_public_key_b64: &str,
    expected_pub_fp: &str,
) -> Result<VerifiedInMemoryZip, String> {
    cst_updater::verify::validate_zip_bounds_bytes(zip_bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("发行 ZIP 格式无效：{e}"))?;

    let read_zip_entry = |arch: &mut zip::ZipArchive<Cursor<&[u8]>>,
                          rel: &str,
                          limit: u64|
     -> Result<Vec<u8>, String> {
        let name = format!("cst-pilot/{rel}");
        let entry = arch
            .by_name(&name)
            .map_err(|_| format!("发行 ZIP 缺少必需文件 {name}。"))?;
        if entry.size() > limit {
            return Err(format!("发行 ZIP 内 {name} 超过体积上限。"));
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry
            .take(limit + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("读取发行 ZIP 内 {name} 失败：{e}"))?;
        if buf.len() as u64 > limit {
            return Err(format!("发行 ZIP 内 {name} 实际体积超出上限。"));
        }
        Ok(buf)
    };

    let ver_bytes = read_zip_entry(&mut archive, "VERSION", 128)?;
    let ver_text =
        std::str::from_utf8(&ver_bytes).map_err(|_| "ZIP 内 VERSION 编码无效。".to_owned())?;
    let zip_ver = ver_text
        .lines()
        .find_map(|l| l.strip_prefix("cst-pilot "))
        .ok_or("ZIP 内 VERSION 格式无效。")?;
    if zip_ver != expected_version {
        return Err("ZIP 内 VERSION 与预期发布版本不一致，拒绝签名。".into());
    }

    let bi_bytes = read_zip_entry(&mut archive, BUILD_INFO_PATH, 64 * 1024)?;
    let built_at = validate_build_info_bytes(&bi_bytes, expected_version, expected_pub_fp)?;

    let marker = format_update_root_marker(expected_channel_url, expected_public_key_b64);
    let main_bin = read_zip_entry(&mut archive, "cst-pilot.exe", MAX_SERVER_ARCHIVE_BYTES)?;
    verify_pe64_windows_gui_binary(&main_bin, "cst-pilot.exe")?;

    let server_bin = read_zip_entry(&mut archive, SERVER_EXE_PATH, MAX_SERVER_ARCHIVE_BYTES)?;
    verify_pe64_rdata_single_root_marker(
        &server_bin,
        &marker,
        SERVER_EXE_PATH,
        expected_channel_url,
    )?;
    verify_pwsh_runtime_in_zip(&mut archive, &server_bin)?;
    let server_exe_sha256 = format!("{:x}", Sha256::digest(&server_bin));

    let updater_bin = read_zip_entry(&mut archive, UPDATER_EXE_PATH, MAX_SERVER_ARCHIVE_BYTES)?;
    verify_pe64_rdata_single_root_marker(
        &updater_bin,
        &marker,
        UPDATER_EXE_PATH,
        expected_channel_url,
    )?;
    let updater_exe_sha256 = format!("{:x}", Sha256::digest(&updater_bin));

    for rel in [
        "app/defaults/settings.json",
        "app/defaults/models-store.json",
        "app/defaults/telemetry.json",
        "app/defaults/web-search.json",
    ] {
        let actual_raw = read_zip_entry(&mut archive, rel, 8 * 1024 * 1024)?;
        let trimmed = actual_raw
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(&actual_raw);
        let actual_val = cst_os::parse_strict_json(trimmed)
            .map_err(|_| format!("{rel} 不是有效的严格 JSON。"))?;
        if !actual_val.is_object() {
            return Err(format!("{rel} 必须为 JSON 对象。"));
        }
        if let Some(expected_raw) = match rel {
            "app/defaults/telemetry.json" => Some(CANONICAL_TELEMETRY_JSON),
            "app/defaults/web-search.json" => Some(CANONICAL_WEB_SEARCH_JSON),
            _ => None,
        } {
            let expected_val: serde_json::Value =
                serde_json::from_slice(expected_raw).expect("canonical default JSON must be valid");
            if actual_val != expected_val {
                return Err(format!(
                    "{rel} 与仓库标准预置配置不一致，禁止带入构建机本机配置。"
                ));
            }
        }
    }
    for rel in REQUIRED_APP_LICENSES.iter().copied().chain([
        LICENSE_PATH,
        THIRD_PARTY_NOTICES_PATH,
        "app/fonts/LICENSE.txt",
        "app/fonts/JetBrainsMono-OFL.txt",
    ]) {
        let lic = read_zip_entry(&mut archive, rel, 512 * 1024)?;
        if lic.is_empty() {
            return Err(format!("ZIP 内缺少非空的开源许可文件：{rel}"));
        }
    }

    let sums_bytes = read_zip_entry(&mut archive, SHA256SUMS_PATH, MAX_SHA256SUMS_BYTES)?;
    let sha256_sums = String::from_utf8(sums_bytes)
        .map_err(|_| format!("{SHA256SUMS_PATH} 必须为 UTF-8 编码。"))?;
    let unpacked_size = inspect_zip_unpacked_size(zip_bytes, &sha256_sums)?;
    Ok(VerifiedInMemoryZip {
        sha256_sums,
        built_at,
        unpacked_size,
        updater_exe_sha256,
        server_exe_sha256,
    })
}

fn read_bounded_release_notes(
    notes_file: &Option<PathBuf>,
    notes_inline: &Option<String>,
    private_key_file: &Path,
    signing_key_id: &cst_os::FileIdentity,
) -> Result<String, String> {
    const MAX_NOTES_BYTES: u64 = 16 * 1024;
    let release_notes = if let Some(notes_path) = notes_file {
        if notes_path == private_key_file {
            return Err("安全阻断：--notes-file 不能指向签名私钥文件或其硬链接别名。".into());
        }
        let (mut f, notes_id, len) = open_regular_file_pinned(notes_path, "更新说明")?;
        if notes_id == *signing_key_id {
            return Err("安全阻断：--notes-file 不能指向签名私钥文件或其硬链接别名。".into());
        }
        if cst_os::link_count(&f)? != 1 {
            return Err("更新说明文件不能存在硬链接别名。".into());
        }
        if len > MAX_NOTES_BYTES {
            return Err("更新说明超过 16 KiB 上限。".into());
        }
        let mut buf = Vec::with_capacity(len as usize);
        (&mut f)
            .take(MAX_NOTES_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("读取更新说明失败：{e}"))?;
        if buf.len() as u64 > MAX_NOTES_BYTES {
            return Err("更新说明超过 16 KiB 上限。".into());
        }
        String::from_utf8(buf).map_err(|_| "更新说明必须为 UTF-8 编码。".to_owned())?
    } else {
        notes_inline.clone().unwrap_or_default()
    };
    if release_notes.len() as u64 > MAX_NOTES_BYTES {
        return Err("更新说明超过 16 KiB 上限。".into());
    }
    Ok(release_notes)
}

type ManifestPersistSpec<'a> = (&'a Path, Option<&'a Path>, &'a [&'a Path]);

#[allow(clippy::too_many_arguments)]
fn emit_signed_manifest(
    signing_key: &SigningKey,
    release_key: &ReleaseKey,
    version: &str,
    built_at: &str,
    min_upgradable: &str,
    base_url: &str,
    release_notes: String,
    sha256_sums: String,
    zip_bytes: &[u8],
    archive_size: u64,
    unpacked_size: u64,
    archive_sha256: String,
    persist: Option<ManifestPersistSpec<'_>>,
) -> Result<SignReleaseSummary, String> {
    let archive_filename = format!("cst-pilot-{version}-windows-x64.zip");
    let archive_url = format!("{base_url}/files/{version}/{archive_filename}");
    validate_release_url(&archive_url)?;

    let sha256_signature = sign_domain(signing_key, SUMS_DOMAIN, sha256_sums.as_bytes());
    let manifest = ReleaseManifest {
        schema_version: 1,
        platform: "windows-x86_64".to_owned(),
        version: version.to_owned(),
        built_at: built_at.to_owned(),
        min_upgradable_version: min_upgradable.to_owned(),
        release_notes,
        archive: Archive {
            url: archive_url.clone(),
            size: archive_size,
            unpacked_size,
            sha256: archive_sha256.clone(),
        },
        sha256_sums,
        sha256_signature,
    };
    let payload =
        serde_json::to_string(&manifest).map_err(|_| "ReleaseManifest 紧凑序列化失败。")?;
    let signature = sign_domain(signing_key, MANIFEST_DOMAIN, payload.as_bytes());
    let signed = SignedManifest { payload, signature };
    let mut envelope_bytes =
        serde_json::to_vec(&signed).map_err(|_| "SignedManifest 序列化失败。")?;
    envelope_bytes.push(b'\n');

    // Offline closed-loop verification using the exact `cst-updater` verifier.
    let verified = release_key.verify(&envelope_bytes)?;
    verify_staged_offline(&verified, zip_bytes)?;

    if let Some((out, disallowed_dir, protected_files)) = persist {
        write_manifest_file_atomic(out, disallowed_dir, protected_files, &envelope_bytes)?;
    }

    Ok(SignReleaseSummary {
        version: version.to_owned(),
        archive_url,
        archive_size,
        unpacked_size,
        archive_sha256,
        manifest_bytes: envelope_bytes,
    })
}

fn validate_output_path_not_aliasing(
    out_path: &Path,
    disallowed_dir: Option<&Path>,
    protected_files: &[&Path],
) -> Result<(), String> {
    let _ = out_path
        .file_name()
        .ok_or_else(|| format!("清单输出文件名无效：{}", out_path.display()))?;
    let mut probe = match out_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    loop {
        match fs::symlink_metadata(&probe) {
            Ok(meta) => {
                if cst_os::is_reparse_or_symlink(&meta) || !meta.is_dir() {
                    return Err(format!(
                        "清单输出父路径包含符号链接、重解析点或非目录：{}",
                        probe.display()
                    ));
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(next) = probe.parent() else {
                    probe = PathBuf::from(".");
                    break;
                };
                if next.as_os_str().is_empty() {
                    probe = PathBuf::from(".");
                    break;
                }
                probe = next.to_path_buf();
            }
            Err(e) => {
                return Err(format!(
                    "无法检查清单输出父目录状态 {}：{e}",
                    probe.display()
                ));
            }
        }
    }
    let (_pinned_probe, ancestor_chain, _) =
        open_pinned_ancestor_chain(&probe, false, "清单输出目录")?;

    match fs::symlink_metadata(out_path) {
        Ok(_) => {
            return Err(format!(
                "清单输出目标文件已存在，拒绝覆盖（请指定新的输出路径或先删除旧文件）：{}",
                out_path.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "无法检查清单输出路径状态 {}：{e}",
                out_path.display()
            ));
        }
    }
    for protected in protected_files {
        let _ = cst_os::FileIdentity::from_path(protected)?;
        if out_path == *protected {
            return Err("清单输出路径不能指向私钥文件、发行包或构建证明文件。".into());
        }
    }
    if let Some(dir) = disallowed_dir {
        let (_dis_p, _dis_chain, dis_id) =
            open_pinned_ancestor_chain(dir, false, "禁止写入的发行树目录")?;
        if ancestor_chain.iter().any(|(_, _, id)| *id == dis_id) {
            return Err(format!(
                "清单输出路径禁止写入发行树目录内部：{}",
                out_path.display()
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct TempManifestGuard {
    path: Option<PathBuf>,
}

impl TempManifestGuard {
    fn arm(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempManifestGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.path {
            let _ = fs::remove_file(p);
        }
    }
}

fn write_manifest_file_atomic(
    out_path: &Path,
    disallowed_dir: Option<&Path>,
    protected_files: &[&Path],
    bytes: &[u8],
) -> Result<(), String> {
    let file_name = out_path
        .file_name()
        .ok_or_else(|| format!("清单输出文件名无效：{}", out_path.display()))?;
    let parent = match out_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };

    // Pin EVERY ancestor directory component from root down to `parent` (creating missing leaf
    // directories step-by-step without following symlinks/reparse points), holding handles alive
    // through staging, identity checks, and handle-bound non-overwriting atomic commit.
    let (pinned_parent, ancestor_chain, _) =
        open_pinned_ancestor_chain(parent, true, "清单输出目录")?;
    let leaf_dir_file = &ancestor_chain.last().ok_or("缺少清单父目录句柄。")?.1;

    let _disallowed_guard = if let Some(dir) = disallowed_dir {
        let (_dis_p, dis_chain, dis_id) =
            open_pinned_ancestor_chain(dir, false, "禁止写入的发行树目录")?;
        if ancestor_chain.iter().any(|(_, _, id)| *id == dis_id) {
            return Err(format!(
                "清单输出路径禁止写入发行树目录内部：{}",
                out_path.display()
            ));
        }
        Some(dis_chain)
    } else {
        None
    };

    let mut protected_ids = Vec::with_capacity(protected_files.len());
    for protected in protected_files {
        protected_ids.push(cst_os::FileIdentity::from_path(protected)?);
    }

    let pinned_target = pinned_parent.join(file_name);
    let tmp_name = format!(".manifest-{}.tmp", Uuid::new_v4().simple());
    // Declare `tmp_guard` BEFORE `tmp_file` so on error unwind `tmp_file` drops FIRST (releasing
    // Windows `share_mode(0)` exclusive lock) before `TempManifestGuard::drop` unlinks `tmp_path`!
    let mut tmp_guard = TempManifestGuard::default();
    let (mut tmp_file, tmp_path) =
        cst_os::open_exclusive_temp_file_in_pinned_dir(leaf_dir_file, &pinned_parent, &tmp_name)?;
    tmp_guard.arm(tmp_path.clone());
    tmp_file
        .write_all(bytes)
        .and_then(|_| tmp_file.sync_all())
        .map_err(|e| format!("写入清单临时文件失败：{e}"))?;
    let tmp_meta = tmp_file
        .metadata()
        .map_err(|e| format!("无法读取清单临时文件元数据：{e}"))?;
    if cst_os::is_reparse_or_symlink(&tmp_meta) || !tmp_meta.is_file() {
        return Err("清单临时文件类型异常。".into());
    }
    if cst_os::link_count(&tmp_file)? != 1 {
        return Err("清单临时文件链接计数异常。".into());
    }
    let tmp_id = cst_os::FileIdentity::from_file(&tmp_file)?;
    if protected_ids.contains(&tmp_id) {
        return Err("清单临时文件与受保护输入文件发生身份冲突。".into());
    }

    verify_ancestor_chain_unchanged(&ancestor_chain, "清单输出目录")?;
    // Commit directly from the STILL-OPEN `tmp_file` handle (`SetFileInformationByHandle` on
    // Windows, `linkat` + unlink on Linux) without closing!
    cst_os::commit_open_temp_file_no_overwrite(
        &tmp_file,
        leaf_dir_file,
        &tmp_path,
        &pinned_target,
        file_name,
    )?;
    tmp_guard.disarm();
    drop(tmp_file);
    Ok(())
}

fn sign_domain(signing_key: &SigningKey, domain: &[u8], data: &[u8]) -> String {
    let mut buf = Vec::with_capacity(domain.len() + data.len());
    buf.extend_from_slice(domain);
    buf.extend_from_slice(data);
    STANDARD.encode(signing_key.sign(&buf).to_bytes())
}

fn inspect_zip_unpacked_size(zip_bytes: &[u8], expected_sums: &str) -> Result<u64, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("发行 ZIP 格式无效：{e}"))?;
    let mut unpacked_size = 0u64;
    let mut saw_sums = false;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("读取发行 ZIP 条目失败：{e}"))?;
        if entry.is_dir() {
            continue;
        }
        unpacked_size = unpacked_size
            .checked_add(entry.size())
            .ok_or("发行 ZIP 解压总字节数溢出。")?;
        if entry.name() == format!("cst-pilot/{SHA256SUMS_PATH}") {
            if entry.size() > MAX_SHA256SUMS_BYTES {
                return Err(format!("ZIP 内 {SHA256SUMS_PATH} 超过 6 MiB 上限。"));
            }
            let mut inner = Vec::new();
            entry
                .take(MAX_SHA256SUMS_BYTES + 1)
                .read_to_end(&mut inner)
                .map_err(|e| format!("读取 ZIP 内 {SHA256SUMS_PATH} 失败：{e}"))?;
            if inner.len() as u64 > MAX_SHA256SUMS_BYTES || inner != expected_sums.as_bytes() {
                return Err(format!(
                    "发行 ZIP 内的 {SHA256SUMS_PATH} 与发行目录不一致。"
                ));
            }
            saw_sums = true;
        }
    }
    if !saw_sums {
        return Err(format!("发行 ZIP 缺少 cst-pilot/{SHA256SUMS_PATH}。"));
    }
    Ok(unpacked_size)
}

fn verify_staged_offline(
    verified: &cst_updater::manifest::VerifiedRelease,
    zip_bytes: &[u8],
) -> Result<(), String> {
    let temp = TempWorkDir::create("cst-sign-verify")?;
    let cancel = CancellationToken::new();
    #[cfg(windows)]
    {
        VerifiedPackage::stage_from_archive_bytes(temp.path(), verified.clone(), zip_bytes, &cancel)
            .map(drop)
    }
    #[cfg(not(windows))]
    {
        let program_dir = temp.path().join("program");
        fs::create_dir_all(&program_dir).map_err(|e| format!("无法创建离线验签解压目录：{e}"))?;
        cst_updater::verify::extract_archive_bytes(zip_bytes, &program_dir, verified, &cancel)?;
        cst_updater::verify::verify_tree(&program_dir, verified, &cancel)
    }
}

pub struct PublishReleaseArgs {
    pub manifest_path: PathBuf,
    pub zip_path: PathBuf,
    pub channel: String,
    pub activate: bool,
    pub admin_url: String,
    pub public_base_url: String,
    pub public_manifest_url: Option<String>,
    pub public_archive_url: Option<String>,
    pub public_key_b64: String,
}

fn parse_publish_release_args(
    mut args: impl Iterator<Item = String>,
) -> Result<PublishReleaseArgs, String> {
    let mut manifest_path: Option<PathBuf> = None;
    let mut zip_path: Option<PathBuf> = None;
    let mut channel = "stable".to_owned();
    let mut activate = true;
    let mut admin_url: Option<String> = None;
    let mut public_base_url = DEFAULT_PUBLIC_BASE_URL.to_owned();
    let mut public_manifest_url: Option<String> = None;
    let mut public_archive_url: Option<String> = None;
    let mut public_key_b64: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--manifest" => {
                manifest_path = Some(PathBuf::from(
                    args.next().ok_or("--manifest 需要签名清单文件路径。")?,
                ));
            }
            "--zip" => {
                zip_path = Some(PathBuf::from(
                    args.next().ok_or("--zip 需要发行 ZIP 路径。")?,
                ));
            }
            "--channel" => {
                channel = args.next().ok_or("--channel 需要 stable 或 beta。")?;
            }
            "--no-activate" => activate = false,
            "--admin-url" => {
                admin_url = Some(args.next().ok_or("--admin-url 需要管理接口 URL。")?);
            }
            "--public-base-url" => {
                public_base_url = args.next().ok_or("--public-base-url 需要公开基址 URL。")?;
            }
            "--public-manifest-url" => {
                public_manifest_url = Some(
                    args.next()
                        .ok_or("--public-manifest-url 需要公开清单验证 URL。")?,
                );
            }
            "--public-archive-url" => {
                public_archive_url = Some(
                    args.next()
                        .ok_or("--public-archive-url 需要公开归档验证 URL。")?,
                );
            }
            "--public-key" => {
                public_key_b64 = Some(args.next().ok_or("--public-key 需要标准 Base64 公钥。")?);
            }
            "--token" | "--admin-token" => {
                return Err(format!(
                    "禁止通过命令行参数传递管理令牌，请使用环境变量 {ENV_ADMIN_TOKEN}。"
                ));
            }
            other => return Err(format!("未知的 publish-release 参数：{other}")),
        }
    }

    if !matches!(channel.as_str(), "stable" | "beta") {
        return Err(format!(
            "不支持的 --channel：{channel}（仅允许 stable 或 beta）。"
        ));
    }
    let manifest_path = manifest_path.ok_or("publish-release 必须指定 --manifest <path>。")?;
    let zip_path = zip_path.ok_or("publish-release 必须指定 --zip <path>。")?;
    let admin_url = admin_url.ok_or(
        "publish-release 必须显式指定 --admin-url <url>（禁止默认向本机未声明端口发送管理令牌）。",
    )?;
    let public_key_b64 = resolve_publish_public_key(public_key_b64)?;

    Ok(PublishReleaseArgs {
        manifest_path,
        zip_path,
        channel,
        activate,
        admin_url,
        public_base_url,
        public_manifest_url,
        public_archive_url,
        public_key_b64,
    })
}

fn resolve_publish_public_key(explicit: Option<String>) -> Result<String, String> {
    if let Some(v) = explicit {
        return Ok(v);
    }
    if let Some(env_val) = env::var(ENV_PUBLIC_KEY)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        if is_disabled_update_sentinel(&env_val) {
            return Err(format!(
                "环境变量 {ENV_PUBLIC_KEY} 当前设为禁用值，无法执行发布验签。"
            ));
        }
        return Ok(env_val);
    }
    Ok(OFFICIAL_PUBLIC_KEY_B64.to_owned())
}

fn read_admin_token_from_env() -> Result<Zeroizing<String>, String> {
    let token = Zeroizing::new(
        env::var(ENV_ADMIN_TOKEN)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("缺少管理发布令牌环境变量 {ENV_ADMIN_TOKEN}。"))?,
    );
    if token.len() < 32 {
        return Err(format!("{ENV_ADMIN_TOKEN} 长度不能少于 32 字节。"));
    }
    Ok(token)
}

pub fn run_publish_release(raw_args: impl Iterator<Item = String>) -> Result<(), String> {
    let args = parse_publish_release_args(raw_args)?;
    let token = read_admin_token_from_env()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("无法初始化发布运行时：{e}"))?;
    rt.block_on(publish_release(&args, &token))
}

pub async fn publish_release(
    args: &PublishReleaseArgs,
    admin_token: &Zeroizing<String>,
) -> Result<(), String> {
    let manifest_bytes = read_bounded_regular_file(
        &args.manifest_path,
        MAX_PUBLIC_MANIFEST_BYTES as u64,
        "签名清单",
    )?;
    let zip_bytes =
        read_bounded_regular_file(&args.zip_path, MAX_SERVER_ARCHIVE_BYTES, "发行 ZIP")?;
    let (release_key, _, _) = parse_canonical_public_key(&args.public_key_b64)?;
    let verified = release_key.verify(&manifest_bytes)?;
    let actual_size = zip_bytes.len() as u64;
    if actual_size != verified.info().archive.size {
        return Err(format!(
            "待上传 ZIP 体积（{actual_size}）与签名清单声明（{}）不一致，拒绝解包或上传。",
            verified.info().archive.size
        ));
    }
    let actual_sha256 = format!("{:x}", Sha256::digest(&zip_bytes));
    if actual_sha256 != verified.info().archive.sha256 {
        return Err("待上传 ZIP 的 SHA-256 与签名清单声明不一致，拒绝解包或上传。".into());
    }
    verify_staged_offline(&verified, &zip_bytes)?;
    publish_verified_bundle(
        &manifest_bytes,
        &zip_bytes,
        &args.channel,
        args.activate,
        UploadTarget::HttpUrl(&args.admin_url),
        &args.public_base_url,
        args.public_manifest_url.as_deref(),
        args.public_archive_url.as_deref(),
        &args.public_key_b64,
        admin_token,
    )
    .await
}

enum UploadTarget<'a> {
    HttpUrl(&'a str),
    SshStdio { host: &'a str, remote_port: u16 },
}

#[allow(clippy::too_many_arguments)]
async fn publish_verified_bundle(
    manifest_bytes: &[u8],
    zip_bytes: &[u8],
    channel: &str,
    activate: bool,
    target: UploadTarget<'_>,
    public_base_url: &str,
    public_manifest_url: Option<&str>,
    public_archive_url: Option<&str>,
    public_key_b64: &str,
    admin_token: &Zeroizing<String>,
) -> Result<(), String> {
    let (release_key, _, _) = parse_canonical_public_key(public_key_b64)?;
    let verified = release_key.verify(manifest_bytes)?;
    let actual_size = zip_bytes.len() as u64;
    if actual_size != verified.info().archive.size {
        return Err(format!(
            "待上传 ZIP 体积（{actual_size}）与签名清单声明（{}）不一致。",
            verified.info().archive.size
        ));
    }
    let actual_sha256 = format!("{:x}", Sha256::digest(zip_bytes));
    if actual_sha256 != verified.info().archive.sha256 {
        return Err("待上传 ZIP 的 SHA-256 与签名清单声明不一致，拒绝上传。".into());
    }
    let public_base = public_base_url.trim().trim_end_matches('/');
    let expected_channel_url = expected_channel_manifest_url(public_base, channel)?;
    let allowed_urls = allowed_channel_manifest_urls(public_base, channel)?;
    let mut last_err = None;
    let mut matched = false;
    for candidate_url in &allowed_urls {
        match verify_in_memory_zip_release_invariants(
            zip_bytes,
            &verified.info().version,
            candidate_url,
            public_key_b64,
            &release_key.fingerprint(),
        ) {
            Ok(_) => {
                matched = true;
                break;
            }
            Err(err) => last_err = Some(err),
        }
    }
    if !matched {
        return Err(last_err.unwrap_or_else(|| "待上传 ZIP 内嵌通道地址校验失败。".to_owned()));
    }

    let boundary = format!("cstpilot-{}", Uuid::new_v4().simple());
    let archive_filename = format!("cst-pilot-{}-windows-x64.zip", verified.info().version);
    let mut prefix = Vec::with_capacity(manifest_bytes.len() + 512);
    prefix.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    prefix.extend_from_slice(
        b"Content-Disposition: form-data; name=\"manifest\"; filename=\"manifest.signed.json\"\r\n",
    );
    prefix.extend_from_slice(b"Content-Type: application/json\r\n\r\n");
    prefix.extend_from_slice(manifest_bytes);
    prefix.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    prefix.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"archive\"; filename=\"{archive_filename}\"\r\n"
        )
        .as_bytes(),
    );
    prefix.extend_from_slice(b"Content-Type: application/zip\r\n\r\n");
    let suffix = format!("\r\n--{boundary}--\r\n").into_bytes();
    let total_len = prefix.len() as u64 + actual_size + suffix.len() as u64;

    println!(
        "[xtask] Uploading {} ({} bytes) to channel={channel} (activate={activate})...",
        verified.info().version,
        actual_size,
    );

    let (status_code, resp_bytes) = match target {
        UploadTarget::HttpUrl(admin_url) => {
            let mut upload_url =
                Url::parse(admin_url).map_err(|_| format!("无效的 --admin-url：{admin_url}"))?;
            if !matches!(upload_url.scheme(), "http" | "https") {
                return Err("--admin-url 仅允许 http 或 https。".into());
            }
            if upload_url.query().is_some() || upload_url.fragment().is_some() {
                return Err(
                    "--admin-url 不能预先携带查询参数或片段，请通过 --channel 与 --no-activate 指定。"
                        .into(),
                );
            }
            if upload_url.scheme() == "http" {
                let is_loopback = matches!(
                    upload_url.host_str(),
                    Some("127.0.0.1" | "::1" | "localhost")
                );
                if !is_loopback {
                    return Err("非回环管理地址必须使用 https。".into());
                }
            }
            upload_url
                .query_pairs_mut()
                .append_pair("channel", channel)
                .append_pair("activate", if activate { "true" } else { "false" });

            let mut full_body = Vec::with_capacity(total_len as usize);
            full_body.extend_from_slice(&prefix);
            full_body.extend_from_slice(zip_bytes);
            full_body.extend_from_slice(&suffix);

            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(600))
                .build()
                .map_err(|e| format!("无法初始化上传 HTTP 客户端：{e}"))?;

            let mut auth_val =
                reqwest::header::HeaderValue::from_str(&format!("Bearer {}", admin_token.as_str()))
                    .map_err(|_| "管理令牌包含非法 HTTP 头字符。".to_owned())?;
            auth_val.set_sensitive(true);
            let resp = client
                .post(upload_url)
                .header(reqwest::header::AUTHORIZATION, auth_val)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header(reqwest::header::CONTENT_LENGTH, total_len)
                .body(Bytes::from(full_body))
                .send()
                .await
                .map_err(|e| format!("上传发布包失败：{e}"))?;
            let code = resp.status().as_u16();
            let body = read_bounded_response(resp, MAX_ADMIN_RESPONSE_BYTES)
                .await
                .map_err(|e| format!("读取发布响应失败：{e}"))?;
            (code, body)
        }
        UploadTarget::SshStdio { host, remote_port } => {
            println!(
                "[xtask] Streaming release over OpenSSH -W stdio channel to {host} (remote 127.0.0.1:{remote_port})..."
            );
            upload_multipart_over_ssh_stdio(
                host,
                remote_port,
                channel,
                activate,
                admin_token,
                &boundary,
                &prefix,
                zip_bytes,
                &suffix,
                total_len,
            )
            .await?
        }
    };

    if status_code != 201 {
        let code = serde_json::from_slice::<serde_json::Value>(&resp_bytes)
            .ok()
            .and_then(|v| v.get("error")?.get("code")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned());
        return Err(format!(
            "服务端拒绝发布（HTTP {status_code}, error.code={code}）。"
        ));
    }
    let ack: serde_json::Value =
        serde_json::from_slice(&resp_bytes).map_err(|_| "发布响应不是合法 JSON。")?;
    let ack_channel = ack.get("channel").and_then(serde_json::Value::as_str);
    let ack_activated = ack.get("activated").and_then(serde_json::Value::as_bool);
    let ack_version = ack
        .get("record")
        .and_then(|r| r.get("version"))
        .and_then(serde_json::Value::as_str);
    if ack_channel != Some(channel)
        || ack_activated != Some(activate)
        || ack_version != Some(verified.info().version.as_str())
    {
        return Err(format!(
            "服务端返回发布结果与预期不符（channel={ack_channel:?}, activated={ack_activated:?}, version={ack_version:?}）。"
        ));
    }
    println!(
        "[xtask] Upload accepted (201 Created): version={} channel={channel} activated={activate}",
        verified.info().version,
    );

    if activate {
        let manifest_verify_url = public_manifest_url
            .map(str::to_owned)
            .unwrap_or_else(|| expected_channel_url.clone());
        let archive_verify_url = public_archive_url
            .map(str::to_owned)
            .unwrap_or_else(|| verified.info().archive.url.clone());

        let verify_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("无法初始化验收 HTTP 客户端：{e}"))?;

        let manifest_resp = verify_client
            .get(&manifest_verify_url)
            .send()
            .await
            .map_err(|e| format!("发布后拉取公开清单失败（{manifest_verify_url}）：{e}"))?;
        if manifest_resp.status() != reqwest::StatusCode::OK {
            return Err(format!(
                "发布后公开清单状态异常（{manifest_verify_url}）：HTTP {}",
                manifest_resp.status().as_u16()
            ));
        }
        let remote_manifest = read_bounded_response(manifest_resp, MAX_PUBLIC_MANIFEST_BYTES)
            .await
            .map_err(|e| format!("读取公开清单正文失败：{e}"))?;
        let remote_verified = release_key
            .verify(&remote_manifest)
            .map_err(|e| format!("发布后公开清单验签失败：{e}"))?;
        if remote_verified.info().version != verified.info().version
            || remote_manifest.as_slice() != manifest_bytes
        {
            return Err("发布后公开清单内容或版本与本地签名清单不一致。".into());
        }

        let head_resp = verify_client
            .head(&archive_verify_url)
            .send()
            .await
            .map_err(|e| format!("发布后核验归档 HEAD 失败（{archive_verify_url}）：{e}"))?;
        if head_resp.status() != reqwest::StatusCode::OK {
            return Err(format!(
                "发布后归档 HEAD 状态异常（{archive_verify_url}）：HTTP {}",
                head_resp.status().as_u16()
            ));
        }
        let head_len = head_resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        if head_len != Some(verified.info().archive.size) {
            return Err(format!(
                "发布后归档 Content-Length（{head_len:?}）与签名清单（{}）不一致。",
                verified.info().archive.size
            ));
        }
        println!(
            "[xtask] Post-publish verification PASS: manifest={} (verified), archive HEAD={} ({} bytes)",
            manifest_verify_url,
            archive_verify_url,
            verified.info().archive.size
        );
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// One-shot `xtask release` pipeline (validate -> sign -> SSH tunnel -> upload -> verify)
// ---------------------------------------------------------------------------

pub struct ReleaseCommandArgs {
    pub package_path: PathBuf,
    pub min_upgradable: String,
    pub channel: String,
    pub version: Option<String>,
    pub attestation_path: Option<PathBuf>,
    pub expected_attestation_sha256: Option<String>,
    pub expected_commit: Option<String>,
    pub expected_archive_sha256: Option<String>,
    pub notes_file: Option<PathBuf>,
    pub notes_inline: Option<String>,
    pub private_key_file: PathBuf,
    pub out_manifest: Option<PathBuf>,
    pub ssh_host: Option<String>,
    pub ssh_remote_port: u16,
    pub admin_url: Option<String>,
    pub public_base_url: String,
    pub public_manifest_url: Option<String>,
    pub public_archive_url: Option<String>,
    pub activate: bool,
    pub dry_run: bool,
}

pub fn validate_ssh_host(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("--ssh-host 不能为空且长度不能超过 128 字符。".into());
    }
    if trimmed.starts_with('-') {
        return Err("--ssh-host 不能以 '-' 开头。".into());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'@'))
    {
        return Err("--ssh-host 仅允许包含 ASCII 字母、数字及 . - _ @ 字符。".into());
    }
    Ok(trimmed.to_owned())
}

fn resolve_trusted_ssh_binary() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let sys = cst_os::system_directory()?;
        let ssh = sys.join("OpenSSH").join("ssh.exe");
        let meta = fs::symlink_metadata(&ssh)
            .map_err(|e| format!("未找到系统内置 OpenSSH 客户端 {}：{e}", ssh.display()))?;
        if cst_os::is_reparse_or_symlink(&meta) || !meta.is_file() {
            return Err("系统 OpenSSH 客户端路径异常（存在重解析点或非普通文件）。".into());
        }
        Ok(ssh)
    }
    #[cfg(not(windows))]
    {
        for candidate in ["/usr/bin/ssh", "/bin/ssh"] {
            let p = Path::new(candidate);
            if p.is_file() {
                return Ok(p.to_path_buf());
            }
        }
        Err("未找到系统 /usr/bin/ssh 客户端。".into())
    }
}

fn build_ssh_stdio_args(ssh_host: &str, remote_port: u16) -> Result<Vec<String>, String> {
    let host = validate_ssh_host(ssh_host)?;
    if remote_port == 0 {
        return Err("--ssh-remote-port 不能为 0。".into());
    }
    let target_spec = format!("127.0.0.1:{remote_port}");
    Ok([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ForkAfterAuthentication=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "RequestTTY=no",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "-W",
        &target_spec,
        "--",
        &host,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect())
}

/// Streams a single HTTP/1.1 `POST /v1/admin/releases` multipart request directly over an
/// anonymous OS pipe to `ssh -W 127.0.0.1:<remote_port> -- <host>` without binding ANY local
/// TCP port on `127.0.0.1` (eliminating all local port-sharing / token-interception vectors).
#[allow(clippy::too_many_arguments)]
async fn upload_multipart_over_ssh_stdio(
    ssh_host: &str,
    remote_port: u16,
    channel: &str,
    activate: bool,
    admin_token: &Zeroizing<String>,
    boundary: &str,
    prefix: &[u8],
    zip_bytes: &[u8],
    suffix: &[u8],
    total_len: u64,
) -> Result<(u16, Vec<u8>), String> {
    if admin_token
        .as_bytes()
        .iter()
        .any(|b| !(0x21..0x7f).contains(b))
    {
        return Err("管理令牌包含非法 HTTP 头字符。".into());
    }
    let ssh_args = build_ssh_stdio_args(ssh_host, remote_port)?;
    let ssh_bin = resolve_trusted_ssh_binary()?;

    let mut cmd = tokio::process::Command::new(&ssh_bin);
    cmd.env_remove(ENV_PRIVATE_KEY_FILE)
        .env_remove(ENV_ADMIN_TOKEN)
        .kill_on_drop(true)
        .args(&ssh_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("无法启动系统 OpenSSH 进程：{e}"))?;
    let req_header = Zeroizing::new(format!(
        "POST /v1/admin/releases?channel={channel}&activate={} HTTP/1.1\r\nHost: 127.0.0.1:{remote_port}\r\nAuthorization: Bearer {}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {total_len}\r\nConnection: close\r\n\r\n",
        if activate { "true" } else { "false" },
        admin_token.as_str()
    ));
    exchange_http1_over_child_stdio(
        child,
        req_header.as_bytes(),
        prefix,
        zip_bytes,
        suffix,
        Duration::from_secs(600),
        false,
    )
    .await
}

const MAX_SSH_WIRE_RESPONSE_BYTES: usize = MAX_ADMIN_RESPONSE_BYTES + 16 * 1024;

async fn exchange_http1_over_child_stdio(
    mut child: tokio::process::Child,
    req_header: &[u8],
    prefix: &[u8],
    zip_bytes: &[u8],
    suffix: &[u8],
    io_timeout: Duration,
    close_stdin_after_write: bool,
) -> Result<(u16, Vec<u8>), String> {
    let mut child_stdin = child
        .stdin
        .take()
        .ok_or("无法获取 OpenSSH 标准输入句柄。")?;
    let mut child_stdout = child
        .stdout
        .take()
        .ok_or("无法获取 OpenSSH 标准输出句柄。")?;
    let mut child_stderr = child
        .stderr
        .take()
        .ok_or("无法获取 OpenSSH 标准错误句柄。")?;

    let write_req = async move {
        child_stdin.write_all(req_header).await?;
        child_stdin.write_all(prefix).await?;
        for chunk in zip_bytes.chunks(64 * 1024) {
            child_stdin.write_all(chunk).await?;
        }
        child_stdin.write_all(suffix).await?;
        child_stdin.flush().await?;
        if close_stdin_after_write {
            child_stdin.shutdown().await?;
            drop(child_stdin);
            Ok::<Option<tokio::process::ChildStdin>, std::io::Error>(None)
        } else {
            // Keep stdin open until the server finishes replying and closes the TCP stream
            // (`Connection: close`), preventing OpenSSH `-W` from sending a premature TCP FIN
            // that makes HTTP servers (such as Go `net/http`) cancel `r.Context()` with HTTP 408.
            Ok::<Option<tokio::process::ChildStdin>, std::io::Error>(Some(child_stdin))
        }
    };

    let read_resp = async move {
        let mut out = Vec::new();
        (&mut child_stdout)
            .take((MAX_SSH_WIRE_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .await?;
        Ok::<Vec<u8>, std::io::Error>(out)
    };

    let read_err = async move {
        let mut err = Vec::new();
        let _ = (&mut child_stderr).take(4096).read_to_end(&mut err).await;
        let _ = tokio::io::copy(&mut child_stderr, &mut tokio::io::sink()).await;
        err
    };

    let io_outcome = tokio::time::timeout(io_timeout, async {
        tokio::join!(write_req, read_resp, read_err)
    })
    .await;

    let (write_res, resp_res, stderr_bytes) = match io_outcome {
        Ok((w_res, r_res, err_b)) => {
            // Drop the held stdin handle now that stdout reached EOF so `ssh -W` exits cleanly.
            let write_unit = w_res.map(drop);
            (write_unit, r_res, err_b)
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(
                "经 OpenSSH -W 上传发布包超时，请先核查线上通道状态再决定是否重试。".into(),
            );
        }
    };

    let exit_status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .ok()
        .and_then(Result::ok);
    if exit_status.is_none() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    let stderr_text = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
    let raw_resp = resp_res.map_err(|e| format!("读取 OpenSSH 响应流失败：{e}"))?;
    if raw_resp.len() > MAX_SSH_WIRE_RESPONSE_BYTES {
        return Err("远端管理接口 HTTP 原始响应超出大小上限，拒绝截断解析。".into());
    }
    if raw_resp.is_empty() {
        let write_note = write_res
            .err()
            .map(|e| format!("写入流中断：{e}"))
            .unwrap_or_default();
        return Err(format!(
            "OpenSSH -W 通道未返回 HTTP 响应（status={exit_status:?} {write_note}）：{stderr_text}"
        ));
    }
    if let Err(w_err) = write_res {
        return Err(format!(
            "OpenSSH -W 请求发送未完整结束（{w_err}；status={exit_status:?}），远端传输状态不确定，请先核查线上通道后再决定是否重试。"
        ));
    }
    if !exit_status.is_some_and(|s| s.success()) {
        return Err(format!(
            "OpenSSH -W 进程异常退出（status={exit_status:?}）：{stderr_text}；请先核查线上通道状态再决定是否重试。"
        ));
    }
    parse_raw_http1_response(&raw_resp, MAX_ADMIN_RESPONSE_BYTES)
}

fn parse_raw_http1_response(raw: &[u8], max_body: usize) -> Result<(u16, Vec<u8>), String> {
    let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("远端管理接口返回的 HTTP 响应头不完整。".into());
    };
    let hdr_str = std::str::from_utf8(&raw[..hdr_end])
        .map_err(|_| "远端管理接口 HTTP 响应头不是有效 UTF-8。".to_owned())?;
    let mut lines = hdr_str.lines();
    let status_line = lines.next().ok_or("缺少 HTTP 状态行。")?;
    let mut status_parts = status_line.split_whitespace();
    let proto = status_parts.next().ok_or("HTTP 状态行缺少协议版本。")?;
    if !matches!(proto, "HTTP/1.1" | "HTTP/1.0") {
        return Err("远端管理接口返回了不支持的 HTTP 协议版本。".into());
    }
    let code_str = status_parts.next().ok_or("HTTP 状态行格式无效。")?;
    let code = code_str
        .parse::<u16>()
        .map_err(|_| "HTTP 状态码格式无效。".to_owned())?;
    let mut content_len: Option<usize> = None;
    let mut saw_transfer_encoding = false;
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                let parsed_cl = v
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| "HTTP Content-Length 无效。".to_owned())?;
                if let Some(prev) = content_len
                    && prev != parsed_cl
                {
                    return Err("远端 HTTP 响应包含冲突的多重 Content-Length。".into());
                }
                content_len = Some(parsed_cl);
            } else if k.trim().eq_ignore_ascii_case("transfer-encoding") {
                saw_transfer_encoding = true;
                if v.trim().eq_ignore_ascii_case("chunked") {
                    is_chunked = true;
                } else {
                    return Err("远端 HTTP 响应包含未支持的 Transfer-Encoding。".into());
                }
            }
        }
    }
    if saw_transfer_encoding && content_len.is_some() {
        return Err(
            "远端 HTTP 响应同时包含 Transfer-Encoding 与 Content-Length，拒绝解析。".into(),
        );
    }
    let body_slice = &raw[hdr_end + 4..];
    let body = if is_chunked {
        decode_chunked_body(body_slice, max_body)?
    } else if let Some(cl) = content_len {
        if cl > max_body || body_slice.len() != cl {
            return Err("远端 HTTP 响应体长度与 Content-Length 不一致或超出限制。".into());
        }
        body_slice.to_vec()
    } else {
        if body_slice.len() > max_body {
            return Err("远端 HTTP 响应体超出大小限制。".into());
        }
        body_slice.to_vec()
    };
    Ok((code, body))
}

fn decode_chunked_body(mut input: &[u8], max_body: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(crlf) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err("Chunked 响应格式无效。".into());
        };
        let len_hex = std::str::from_utf8(&input[..crlf])
            .map_err(|_| "Chunked 长度头编码无效。".to_owned())?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len =
            usize::from_str_radix(len_hex, 16).map_err(|_| "Chunked 长度值无效。".to_owned())?;
        input = &input[crlf + 2..];
        if chunk_len == 0 {
            loop {
                let Some(end) = input.windows(2).position(|w| w == b"\r\n") else {
                    return Err("Chunked 响应缺少结尾空行（终止块未闭合）。".into());
                };
                if end == 0 {
                    input = &input[2..];
                    break;
                }
                let trailer = std::str::from_utf8(&input[..end])
                    .map_err(|_| "Chunked 尾部字段不是有效 UTF-8。".to_owned())?;
                let Some((t_name, t_val)) = trailer.split_once(':') else {
                    return Err("Chunked 尾部字段格式无效。".into());
                };
                if t_name.is_empty()
                    || !t_name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    || matches!(
                        t_name.to_ascii_lowercase().as_str(),
                        "content-length"
                            | "transfer-encoding"
                            | "host"
                            | "authorization"
                            | "proxy-authenticate"
                            | "proxy-authorization"
                            | "www-authenticate"
                            | "content-encoding"
                            | "content-type"
                            | "content-range"
                            | "cache-control"
                            | "expect"
                            | "max-forwards"
                            | "pragma"
                            | "range"
                            | "te"
                            | "trailer"
                            | "set-cookie"
                            | "age"
                            | "expires"
                            | "date"
                            | "location"
                            | "retry-after"
                            | "vary"
                            | "warning"
                    )
                    || t_val
                        .bytes()
                        .any(|b| !(b == b'\t' || (0x20..=0x7e).contains(&b) || b >= 0x80))
                {
                    return Err("Chunked 尾部字段名或值不符合 HTTP 规范。".into());
                }
                input = &input[end + 2..];
            }
            if !input.is_empty() {
                return Err("Chunked 终止块后存在多余字节。".into());
            }
            break;
        }
        if out.len().saturating_add(chunk_len) > max_body || input.len() < chunk_len + 2 {
            return Err("Chunked 响应体超出限制或被截断。".into());
        }
        out.extend_from_slice(&input[..chunk_len]);
        if &input[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err("Chunked 数据块缺少结尾 CRLF。".into());
        }
        input = &input[chunk_len + 2..];
    }
    Ok(out)
}

pub fn parse_release_command_args(
    mut args: impl Iterator<Item = String>,
) -> Result<ReleaseCommandArgs, String> {
    let mut package_path: Option<PathBuf> = None;
    let mut min_upgradable: Option<String> = None;
    let mut channel = "stable".to_owned();
    let mut version: Option<String> = None;
    let mut attestation_path: Option<PathBuf> = None;
    let mut expected_attestation_sha256: Option<String> = None;
    let mut expected_commit: Option<String> = None;
    let mut expected_archive_sha256: Option<String> = None;
    let mut notes_file: Option<PathBuf> = None;
    let mut notes_inline: Option<String> = None;
    let mut private_key_file: Option<PathBuf> = None;
    let mut out_manifest: Option<PathBuf> = None;
    let mut ssh_host: Option<String> = None;
    let mut ssh_remote_port: Option<u16> = None;
    let mut admin_url: Option<String> = None;
    let mut public_base_url = DEFAULT_PUBLIC_BASE_URL.to_owned();
    let mut public_manifest_url: Option<String> = None;
    let mut public_archive_url: Option<String> = None;
    let mut activate = true;
    let mut dry_run = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--package" => {
                package_path = Some(PathBuf::from(
                    args.next().ok_or("--package 需要发行包 ZIP 或目录路径。")?,
                ));
            }
            "--min-upgradable" => {
                min_upgradable = Some(
                    args.next()
                        .ok_or("--min-upgradable 需要最低可升级版本号。")?,
                );
            }
            "--channel" => {
                channel = args.next().ok_or("--channel 需要 stable 或 beta。")?;
            }
            "--version" => {
                version = Some(args.next().ok_or("--version 需要版本号。")?);
            }
            "--attestation" => {
                attestation_path = Some(PathBuf::from(
                    args.next().ok_or("--attestation 需要构建证明文件路径。")?,
                ));
            }
            "--expected-attestation-sha256" => {
                expected_attestation_sha256 = Some(
                    args.next()
                        .ok_or("--expected-attestation-sha256 需要 64 位 SHA-256 摘要。")?,
                );
            }
            "--expected-commit" => {
                expected_commit = Some(
                    args.next()
                        .ok_or("--expected-commit 需要完整 40 位 Git 提交哈希。")?,
                );
            }
            "--expected-archive-sha256" => {
                expected_archive_sha256 =
                    Some(args.next().ok_or(
                        "--expected-archive-sha256 需要待发归档的 64 位小写 SHA-256 摘要。",
                    )?);
            }
            "--unattested-package" => {
                return Err(
                    "无摘要绑定的 --unattested-package 已停用；发布外部独立发行包请传入经核准的 --expected-archive-sha256 <64-hex>。"
                        .into(),
                );
            }
            "--notes-file" => {
                notes_file = Some(PathBuf::from(
                    args.next().ok_or("--notes-file 需要更新说明文件路径。")?,
                ));
            }
            "--notes" => {
                notes_inline = Some(args.next().ok_or("--notes 需要更新说明文本。")?);
            }
            "--private-key-file" => {
                private_key_file = Some(PathBuf::from(
                    args.next().ok_or("--private-key-file 需要私钥文件路径。")?,
                ));
            }
            "--out-manifest" => {
                out_manifest = Some(PathBuf::from(
                    args.next()
                        .ok_or("--out-manifest 需要签名清单输出文件路径。")?,
                ));
            }
            "--ssh-host" => {
                let raw = args.next().ok_or("--ssh-host 需要 SSH 目标别名或主机。")?;
                ssh_host = Some(validate_ssh_host(&raw)?);
            }
            "--ssh-remote-port" => {
                let raw = args.next().ok_or("--ssh-remote-port 需要远端端口号。")?;
                let p = raw
                    .parse::<u16>()
                    .map_err(|_| "--ssh-remote-port 端口号格式无效。")?;
                if p == 0 {
                    return Err("--ssh-remote-port 不能为 0。".into());
                }
                ssh_remote_port = Some(p);
            }
            "--admin-url" => {
                admin_url = Some(args.next().ok_or("--admin-url 需要管理接口 URL。")?);
            }
            "--public-base-url" => {
                public_base_url = args.next().ok_or("--public-base-url 需要公开基址 URL。")?;
            }
            "--public-manifest-url" => {
                public_manifest_url = Some(
                    args.next()
                        .ok_or("--public-manifest-url 需要公开清单验证 URL。")?,
                );
            }
            "--public-archive-url" => {
                public_archive_url = Some(
                    args.next()
                        .ok_or("--public-archive-url 需要公开归档验证 URL。")?,
                );
            }
            "--no-activate" => activate = false,
            "--dry-run" => dry_run = true,
            "--token" | "--admin-token" => {
                return Err(format!(
                    "禁止通过命令行参数传递管理令牌，请使用环境变量 {ENV_ADMIN_TOKEN}。"
                ));
            }
            other => return Err(format!("未知的 release 参数：{other}")),
        }
    }

    if !matches!(channel.as_str(), "stable" | "beta") {
        return Err(format!(
            "不支持的 --channel：{channel}（仅允许 stable 或 beta）。"
        ));
    }
    if let Some(ref v) = version {
        if v.contains('+') {
            return Err("发布版本号不能包含 + 构建元数据。".into());
        }
        cst_updater::manifest::version(v)?;
    }
    let package_path =
        package_path.ok_or("release 必须通过 --package <zip-or-dir> 指定待发行的包或目录。")?;
    let min_upgradable = min_upgradable.ok_or("release 必须指定 --min-upgradable <vX.Y.Z>。")?;
    cst_updater::manifest::version(&min_upgradable)?;
    if notes_file.is_some() && notes_inline.is_some() {
        return Err("--notes-file 与 --notes 不能同时指定。".into());
    }
    if ssh_host.is_some() && admin_url.is_some() {
        return Err("--ssh-host 与 --admin-url 不能同时指定。".into());
    }
    if ssh_remote_port.is_some() && ssh_host.is_none() {
        return Err("--ssh-remote-port 需配合 --ssh-host 使用。".into());
    }
    if !dry_run && ssh_host.is_none() && admin_url.is_none() {
        return Err(
            "正式执行 release 上传时必须显式指定 --ssh-host <alias> 或 --admin-url <url>（仅 --dry-run 可省略上传目标）。"
                .into(),
        );
    }
    if let Some(ref sha) = expected_archive_sha256 {
        let normalized = sha.trim().to_ascii_lowercase();
        if !is_lower_hex_len(&normalized, 64) {
            return Err("--expected-archive-sha256 必须为 64 位小写十六进制 SHA-256 摘要。".into());
        }
        expected_archive_sha256 = Some(normalized);
        if attestation_path.is_some()
            || expected_attestation_sha256.is_some()
            || expected_commit.is_some()
        {
            return Err(
                "--expected-archive-sha256 不能与 --attestation / --expected-attestation-sha256 / --expected-commit 同时指定。"
                    .into(),
            );
        }
    } else if expected_attestation_sha256.is_none() || expected_commit.is_none() {
        return Err(
            "必须指定可信构建证明（--expected-attestation-sha256 <64-hex> 与 --expected-commit <40-hex>）或经带外核准的归档摘要（--expected-archive-sha256 <64-hex>）。"
                .into(),
        );
    }
    let private_key_file = resolve_private_key_path(private_key_file)?;

    Ok(ReleaseCommandArgs {
        package_path,
        min_upgradable,
        channel,
        version,
        attestation_path,
        expected_attestation_sha256,
        expected_commit,
        expected_archive_sha256,
        notes_file,
        notes_inline,
        private_key_file,
        out_manifest,
        ssh_host,
        ssh_remote_port: ssh_remote_port.unwrap_or(DEFAULT_SSH_REMOTE_PORT),
        admin_url,
        public_base_url,
        public_manifest_url,
        public_archive_url,
        activate,
        dry_run,
    })
}

pub fn run_release(raw_args: impl Iterator<Item = String>) -> Result<(), String> {
    let args = parse_release_command_args(raw_args)?;
    let admin_token = if args.dry_run {
        None
    } else {
        Some(read_admin_token_from_env()?)
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("无法初始化发布运行时：{e}"))?;
    rt.block_on(execute_release(&args, admin_token.as_ref()))
}

struct ResolvedArchiveInput {
    zip_bytes: Vec<u8>,
    source_zip_path: Option<PathBuf>,
    source_kit_dir: Option<PathBuf>,
    sibling_search_dir: Option<PathBuf>,
    inferred_version: Option<String>,
}

fn is_regular_non_symlink_file(path: &Path) -> Result<bool, String> {
    ensure_no_reparse_ancestors(path, "候选发行文件")?;
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if cst_os::is_reparse_or_symlink(&meta) {
                return Err(format!(
                    "发现不安全的符号链接或重解析点路径：{}",
                    path.display()
                ));
            }
            Ok(meta.is_file())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("无法读取路径元数据 {}：{e}", path.display())),
    }
}

fn parse_canonical_zip_version(file_name: &str) -> Option<&str> {
    file_name
        .strip_prefix("cst-pilot-")
        .and_then(|s| s.strip_suffix("-windows-x64.zip"))
        .filter(|ver| !ver.contains('+') && cst_updater::manifest::version(ver).is_ok())
}

/// Captures an immutable bounded in-memory ZIP snapshot (`<= 256 MiB`) without reading untrusted
/// inner files, walking directory trees, or unpacking any archive entry before cryptographic
/// digest & secret-leak checks, rejecting symlinks/reparse points on all inspected paths.
fn resolve_immutable_archive_input(
    package_path: &Path,
    explicit_version: Option<&str>,
) -> Result<ResolvedArchiveInput, String> {
    if let Some(ver) = explicit_version {
        if ver.contains('+') {
            return Err("发布版本号不能包含 + 构建元数据。".into());
        }
        cst_updater::manifest::version(ver)?;
    }

    ensure_no_reparse_ancestors(package_path, "--package")?;
    let meta = fs::symlink_metadata(package_path)
        .map_err(|e| format!("无法读取 --package 路径 {}：{e}", package_path.display()))?;
    if cst_os::is_reparse_or_symlink(&meta) {
        return Err(format!(
            "--package 路径禁止使用符号链接或重解析点：{}",
            package_path.display()
        ));
    }

    if meta.is_file() {
        let zip_bytes =
            read_bounded_regular_file(package_path, MAX_SERVER_ARCHIVE_BYTES, "发行 ZIP")?;
        let inferred_version = package_path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_canonical_zip_version)
            .map(str::to_owned);
        if let (Some(exp), Some(inf)) = (explicit_version, inferred_version.as_deref())
            && exp != inf
        {
            return Err("--version 与发行 ZIP 文件名版本不一致。".into());
        }
        return Ok(ResolvedArchiveInput {
            zip_bytes,
            source_zip_path: Some(package_path.to_path_buf()),
            source_kit_dir: None,
            sibling_search_dir: package_path.parent().map(Path::to_path_buf),
            inferred_version,
        });
    }

    if meta.is_dir() {
        let has_version = is_regular_non_symlink_file(&package_path.join("VERSION"))?;
        let has_main_exe = is_regular_non_symlink_file(&package_path.join("cst-pilot.exe"))?;
        if has_version && has_main_exe {
            let parent = package_path.parent().ok_or(
                "指定已解压发行目录时，其上级目录必须同时存在对应的 cst-pilot-*-windows-x64.zip 归档文件。",
            )?;
            let existing_zip = locate_zip_in_dist_parent(parent, explicit_version).map_err(|_| {
                "指定已解压发行目录时，其上级目录必须同时存在唯一匹配的 cst-pilot-*-windows-x64.zip 归档文件（禁止在哈希与私钥扫描前现场打包未核验目录）。".to_owned()
            })?;
            let zip_bytes =
                read_bounded_regular_file(&existing_zip, MAX_SERVER_ARCHIVE_BYTES, "同级发行 ZIP")?;
            let inferred_version = existing_zip
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(parse_canonical_zip_version)
                .map(str::to_owned);
            return Ok(ResolvedArchiveInput {
                zip_bytes,
                source_zip_path: Some(existing_zip),
                source_kit_dir: Some(package_path.to_path_buf()),
                sibling_search_dir: Some(parent.to_path_buf()),
                inferred_version,
            });
        }

        let located_zip = locate_zip_in_dist_parent(package_path, explicit_version)?;
        let zip_bytes =
            read_bounded_regular_file(&located_zip, MAX_SERVER_ARCHIVE_BYTES, "发行 ZIP")?;
        let inferred_version = located_zip
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_canonical_zip_version)
            .map(str::to_owned);
        let sibling_kit = package_path.join("cst-pilot");
        let source_kit_dir = match fs::symlink_metadata(&sibling_kit) {
            Ok(m) => {
                if cst_os::is_reparse_or_symlink(&m) {
                    return Err(format!(
                        "目录内 cst-pilot 子项禁止为符号链接或重解析点：{}",
                        sibling_kit.display()
                    ));
                }
                m.is_dir().then_some(sibling_kit)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(format!("无法检查目录 {}：{e}", sibling_kit.display()));
            }
        };
        return Ok(ResolvedArchiveInput {
            zip_bytes,
            source_zip_path: Some(located_zip),
            source_kit_dir,
            sibling_search_dir: Some(package_path.to_path_buf()),
            inferred_version,
        });
    }

    Err(format!(
        "--package 路径不是普通文件或目录：{}",
        package_path.display()
    ))
}

fn locate_zip_in_dist_parent(
    parent_dir: &Path,
    explicit_version: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(ver) = explicit_version {
        if ver.contains('+') {
            return Err("发布版本号不能包含 + 构建元数据。".into());
        }
        cst_updater::manifest::version(ver)?;
        let exact = parent_dir.join(format!("cst-pilot-{ver}-windows-x64.zip"));
        if is_regular_non_symlink_file(&exact)? {
            return Ok(exact);
        }
        return Err(format!(
            "目录 {} 下未找到指定版本的发行归档 {}。",
            parent_dir.display(),
            exact.display()
        ));
    }
    let mut candidates = Vec::new();
    let entries = fs::read_dir(parent_dir)
        .map_err(|e| format!("无法读取目录 {}：{e}", parent_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("无法遍历目录 {}：{e}", parent_dir.display()))?;
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && parse_canonical_zip_version(name).is_some()
            && is_regular_non_symlink_file(&path)?
        {
            candidates.push(path);
        }
    }
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err(format!(
            "目录 {} 下未找到 cst-pilot-*-windows-x64.zip 或已解压的发行目录。",
            parent_dir.display()
        )),
        _ => Err(format!(
            "目录 {} 下存在多个发行 ZIP，请通过 --version 或直接指定具体 ZIP 文件路径。",
            parent_dir.display()
        )),
    }
}

fn discover_non_symlink_attestation(
    search_dir: Option<&Path>,
    version_hint: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(dir) = search_dir else {
        return Ok(None);
    };
    if let Some(ver) = version_hint {
        let candidate = dir.join(format!("cst-pilot-{ver}-windows-x64.attestation.json"));
        return if is_regular_non_symlink_file(&candidate)? {
            Ok(Some(candidate))
        } else {
            Ok(None)
        };
    }
    let mut matches = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(None);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with("cst-pilot-")
            && name.ends_with("-windows-x64.attestation.json")
            && is_regular_non_symlink_file(&path)?
        {
            matches.push(path);
        }
    }
    match matches.len() {
        1 => Ok(Some(matches.remove(0))),
        0 => Ok(None),
        _ => Err(format!(
            "目录 {} 下存在多份构建证明文件，请显式传入 --attestation 或 --version。",
            dir.display()
        )),
    }
}

pub async fn execute_release(
    args: &ReleaseCommandArgs,
    admin_token: Option<&Zeroizing<String>>,
) -> Result<(), String> {
    if !args.dry_run && args.ssh_host.is_none() && args.admin_url.is_none() {
        return Err(
            "正式执行 release 上传时必须显式指定 --ssh-host <alias> 或 --admin-url <url>（禁止默认连接本机未声明端口）。"
                .into(),
        );
    }
    let base_url = args.public_base_url.trim().trim_end_matches('/');
    let parsed_base = validate_release_url(base_url)?;
    if parsed_base.query().is_some() || parsed_base.fragment().is_some() {
        return Err("--public-base-url 不允许包含查询参数或片段。".into());
    }
    let expected_channel_url = expected_channel_manifest_url(base_url, &args.channel)?;
    let allowed_channel_urls = allowed_channel_manifest_urls(base_url, &args.channel)?;
    let (_, _, signing_pub_b64, _, _) = load_signing_key(&args.private_key_file)?;

    let work_dir = TempWorkDir::create("cst-release-run")?;
    let resolved = resolve_immutable_archive_input(&args.package_path, args.version.as_deref())?;

    let mut protected_paths: Vec<&Path> = vec![&args.private_key_file, &args.package_path];
    if let Some(ref src_zip) = resolved.source_zip_path {
        protected_paths.push(src_zip.as_path());
    }
    if let Some(ref att_p) = args.attestation_path {
        protected_paths.push(att_p.as_path());
    }
    let disallowed_out_dir = if args.package_path.is_dir() {
        Some(args.package_path.as_path())
    } else {
        resolved.source_kit_dir.as_deref()
    };
    if let Some(ref explicit_out) = args.out_manifest {
        validate_output_path_not_aliasing(explicit_out, disallowed_out_dir, &protected_paths)?;
    }

    let summary = if let Some(ref expected_zip_sha256) = args.expected_archive_sha256 {
        // Digest-pinned external package mode: verify archive SHA-256 & in-RAM invariants BEFORE unpacking!
        sign_digest_pinned_package(
            &resolved.zip_bytes,
            resolved.source_kit_dir.as_deref(),
            args.version
                .as_deref()
                .or(resolved.inferred_version.as_deref()),
            expected_zip_sha256,
            &args.min_upgradable,
            base_url,
            &allowed_channel_urls,
            &args.notes_file,
            &args.notes_inline,
            args.out_manifest.as_deref(),
            disallowed_out_dir,
            &protected_paths,
            &args.private_key_file,
            work_dir.path(),
        )?
    } else {
        // Attested keyless-build mode: authenticate attestation + channel + archive SHA-256 BEFORE unpacking!
        let version_hint = args
            .version
            .as_deref()
            .or(resolved.inferred_version.as_deref());
        let attestation_path = match args.attestation_path {
            Some(ref p) => p.clone(),
            None => discover_non_symlink_attestation(
                resolved.sibling_search_dir.as_deref(),
                version_hint,
            )?
            .ok_or_else(|| {
                "未找到同级构建证明文件（请传入 --attestation，或对独立外部归档传入经核准的 --expected-archive-sha256 <64-hex>）。"
                    .to_owned()
            })?,
        };
        protected_paths.push(attestation_path.as_path());
        if let Some(ref explicit_out) = args.out_manifest {
            validate_output_path_not_aliasing(explicit_out, disallowed_out_dir, &protected_paths)?;
        }
        let exp_att_sha = args
            .expected_attestation_sha256
            .clone()
            .ok_or("缺少 --expected-attestation-sha256。")?;
        let exp_commit = args
            .expected_commit
            .clone()
            .ok_or("缺少 --expected-commit。")?;
        let att = read_and_verify_build_attestation(&attestation_path, &exp_att_sha)?;
        let allowed_urls = allowed_channel_manifest_urls(base_url, &args.channel)?;
        if !allowed_urls.contains(&att.manifest_url) {
            return Err(format!(
                "构建证明通道地址与目标发布通道 {}（期望 {expected_channel_url}）不一致，拒绝跨通道误发。",
                args.channel
            ));
        }
        sign_attested_in_memory(
            &resolved.zip_bytes,
            resolved.source_kit_dir.as_deref(),
            &att,
            &exp_commit,
            args.version.as_deref(),
            &args.min_upgradable,
            base_url,
            &args.notes_file,
            &args.notes_inline,
            args.out_manifest.as_deref(),
            disallowed_out_dir,
            &protected_paths,
            &args.private_key_file,
            work_dir.path(),
        )?
    };

    println!(
        "[xtask] Package verified & signed: version={} channel={} size={} unpackedSize={} sha256={}",
        summary.version,
        args.channel,
        summary.archive_size,
        summary.unpacked_size,
        summary.archive_sha256
    );

    if args.dry_run {
        if let Some(ref persisted_manifest) = args.out_manifest {
            println!(
                "[xtask] release --dry-run PASS: archive.url={} manifest={}",
                summary.archive_url,
                persisted_manifest.display()
            );
        } else {
            println!(
                "[xtask] release --dry-run PASS: archive.url={} (in-memory manifest verified)",
                summary.archive_url
            );
        }
        return Ok(());
    }

    let token =
        admin_token.ok_or_else(|| format!("缺少管理发布令牌环境变量 {ENV_ADMIN_TOKEN}。"))?;

    let target = if let Some(ref ssh_host) = args.ssh_host {
        UploadTarget::SshStdio {
            host: ssh_host.as_str(),
            remote_port: args.ssh_remote_port,
        }
    } else if let Some(ref admin_url) = args.admin_url {
        UploadTarget::HttpUrl(admin_url.as_str())
    } else {
        return Err(
            "正式执行 release 上传时必须显式指定 --ssh-host <alias> 或 --admin-url <url>。".into(),
        );
    };

    publish_verified_bundle(
        &summary.manifest_bytes,
        &resolved.zip_bytes,
        &args.channel,
        args.activate,
        target,
        base_url,
        args.public_manifest_url.as_deref(),
        args.public_archive_url.as_deref(),
        &signing_pub_b64,
        token,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
fn sign_attested_in_memory(
    zip_bytes: &[u8],
    source_kit_dir: Option<&Path>,
    attestation: &BuildAttestation,
    expected_commit: &str,
    explicit_version: Option<&str>,
    min_upgradable: &str,
    base_url: &str,
    notes_file: &Option<PathBuf>,
    notes_inline: &Option<String>,
    out_path: Option<&Path>,
    disallowed_out_dir: Option<&Path>,
    protected_paths: &[&Path],
    private_key_file: &Path,
    work_dir: &Path,
) -> Result<SignReleaseSummary, String> {
    let exp_commit = expected_commit.trim().to_ascii_lowercase();
    if !is_lower_hex_len(&exp_commit, 40) {
        return Err("--expected-commit 必须为完整 40 位小写十六进制 Git 提交哈希。".into());
    }
    if attestation.schema_version != 1 || attestation.platform != "windows-x86_64" {
        return Err("构建证明 schemaVersion 或 platform 不受支持。".into());
    }
    if !attestation.update_enabled || !attestation.verified_key_probe {
        return Err(
            "构建证明未通过无私钥构建环境的双程序公钥自检（updateEnabled / verifiedKeyProbe 必须为 true），拒绝签名。"
                .into(),
        );
    }
    if attestation.version.contains('+') {
        return Err("发布版本号不能包含 + 构建元数据。".into());
    }
    let parsed_att_ver = cst_updater::manifest::version(&attestation.version)?;
    let parsed_min = cst_updater::manifest::version(min_upgradable)?;
    if parsed_min > parsed_att_ver {
        return Err("min-upgradable 版本不能高于目标版本。".into());
    }
    if let Some(exp_v) = explicit_version
        && exp_v != attestation.version
    {
        return Err("构建证明版本与命令行指定版本不一致，拒绝签名。".into());
    }
    if !is_lower_hex_len(&attestation.git_commit, 40) || attestation.git_commit != exp_commit {
        return Err("构建证明提交哈希无效或与获准发布提交不一致，拒绝签名。".into());
    }

    let (signing_key, release_key, signing_pub_b64, signing_seed, signing_key_id) =
        load_signing_key(private_key_file)?;
    let signing_pub_fp = release_key.fingerprint();
    if attestation.update_public_key_fingerprint != signing_pub_fp {
        return Err(format!(
            "构建证明公钥指纹无效或与当前签名私钥公钥指纹（{signing_pub_fp}）不一致，拒绝签名。"
        ));
    }

    let archive_size = zip_bytes.len() as u64;
    let archive_sha256 = format!("{:x}", Sha256::digest(zip_bytes));
    let version = attestation.version.clone();
    let expected_archive_filename = format!("cst-pilot-{version}-windows-x64.zip");
    if attestation.archive_filename != expected_archive_filename
        || attestation.archive_size != archive_size
        || attestation.archive_sha256 != archive_sha256
    {
        return Err("发行 ZIP 的文件名、体积或 SHA-256 与构建证明不一致，拒绝解包或签名。".into());
    }
    let release_notes =
        read_bounded_release_notes(notes_file, notes_inline, private_key_file, &signing_key_id)?;
    verify_no_signing_key_leak(&signing_seed, zip_bytes, &release_notes)?;

    let in_mem = verify_in_memory_zip_release_invariants(
        zip_bytes,
        &version,
        &attestation.manifest_url,
        &signing_pub_b64,
        &signing_pub_fp,
    )?;
    if format!("{:x}", Sha256::digest(in_mem.sha256_sums.as_bytes()))
        != attestation.sha256_sums_sha256
    {
        return Err("待签发行包 app/SHA256SUMS 摘要与构建证明不一致，拒绝签名。".into());
    }
    if in_mem.built_at != attestation.built_at {
        return Err("BUILD-INFO.json 中的 builtAt 与构建证明不一致，拒绝签名。".into());
    }
    if attestation.unpacked_size != in_mem.unpacked_size {
        return Err("发行 ZIP 解压体积与构建证明不一致，拒绝签名。".into());
    }
    if in_mem.updater_exe_sha256 != attestation.updater_exe_sha256 {
        return Err(format!(
            "待签 {UPDATER_EXE_PATH} 摘要与构建证明不一致，拒绝签名。"
        ));
    }
    if in_mem.server_exe_sha256 != attestation.server_exe_sha256 {
        return Err(format!(
            "待签 {SERVER_EXE_PATH} 摘要与构建证明不一致，拒绝签名。"
        ));
    }

    let extracted_kit = work_dir.join("extracted-kit");
    fs::create_dir_all(&extracted_kit)
        .map_err(|e| format!("无法创建隔离解包目录 {}：{e}", extracted_kit.display()))?;
    cst_updater::verify::extract_clean_dist_archive_bytes(
        zip_bytes,
        &extracted_kit,
        cst_updater::manifest::MAX_UNPACKED_BYTES,
    )?;
    cst_updater::verify::verify_clean_dist_tree(&extracted_kit, &version)?;
    verify_canonical_release_defaults(&extracted_kit)?;

    if let Some(src_dir) = source_kit_dir {
        cst_updater::verify::verify_clean_dist_tree(src_dir, &version)?;
        let src_sums = read_bounded_regular_file(
            &src_dir.join(SHA256SUMS_PATH),
            MAX_SHA256SUMS_BYTES,
            SHA256SUMS_PATH,
        )?;
        if src_sums != in_mem.sha256_sums.as_bytes() {
            return Err("源发行目录的 app/SHA256SUMS 与发行 ZIP 内容不一致，拒绝签名。".into());
        }
    }

    emit_signed_manifest(
        &signing_key,
        &release_key,
        &version,
        &in_mem.built_at,
        min_upgradable,
        base_url,
        release_notes,
        in_mem.sha256_sums,
        zip_bytes,
        archive_size,
        in_mem.unpacked_size,
        archive_sha256,
        out_path.map(|p| (p, disallowed_out_dir, protected_paths)),
    )
}

#[allow(clippy::too_many_arguments)]
fn sign_digest_pinned_package(
    zip_bytes: &[u8],
    source_kit_dir: Option<&Path>,
    version_hint: Option<&str>,
    expected_archive_sha256: &str,
    min_upgradable: &str,
    base_url: &str,
    allowed_channel_urls: &[String],
    notes_file: &Option<PathBuf>,
    notes_inline: &Option<String>,
    out_path: Option<&Path>,
    disallowed_out_dir: Option<&Path>,
    protected_paths: &[&Path],
    private_key_file: &Path,
    work_dir: &Path,
) -> Result<SignReleaseSummary, String> {
    let expected_sha = expected_archive_sha256.trim().to_ascii_lowercase();
    if !is_lower_hex_len(&expected_sha, 64) {
        return Err("--expected-archive-sha256 必须为 64 位小写十六进制 SHA-256 摘要。".into());
    }
    let archive_size = zip_bytes.len() as u64;
    let actual_archive_sha256 = format!("{:x}", Sha256::digest(zip_bytes));
    if actual_archive_sha256 != expected_sha {
        return Err(format!(
            "待发归档实际 SHA-256（{actual_archive_sha256}）与指定摘要（{expected_sha}）不一致，拒绝解包或签名。"
        ));
    }

    let (signing_key, release_key, signing_pub_b64, signing_seed, signing_key_id) =
        load_signing_key(private_key_file)?;
    let signing_pub_fp = release_key.fingerprint();
    let release_notes =
        read_bounded_release_notes(notes_file, notes_inline, private_key_file, &signing_key_id)?;
    verify_no_signing_key_leak(&signing_seed, zip_bytes, &release_notes)?;

    // Extract directly from the verified in-memory `zip_bytes` buffer (no temp `.zip` re-open).
    let extracted_kit = work_dir.join("extracted-kit");
    fs::create_dir_all(&extracted_kit)
        .map_err(|e| format!("无法创建隔离解包目录 {}：{e}", extracted_kit.display()))?;
    cst_updater::verify::extract_clean_dist_archive_bytes(
        zip_bytes,
        &extracted_kit,
        cst_updater::manifest::MAX_UNPACKED_BYTES,
    )?;

    let version = cst_updater::layout::read_version(&extracted_kit)?;
    if version.contains('+') {
        return Err("发布版本号不能包含 + 构建元数据，需与服务端路由规则一致。".into());
    }
    if let Some(exp_ver) = version_hint
        && exp_ver != version
    {
        return Err("待发归档内 VERSION 与预期发布版本不一致，拒绝签名。".into());
    }
    let parsed_ver = cst_updater::manifest::version(&version)?;
    let parsed_min = cst_updater::manifest::version(min_upgradable)?;
    if parsed_min > parsed_ver {
        return Err("min-upgradable 版本不能高于目标版本。".into());
    }

    // Verify all PE64/.rdata/BUILD-INFO/defaults/licenses/SHA256SUMS invariants directly from `zip_bytes` in RAM!
    let mut in_mem_opt = None;
    let mut last_err = None;
    for candidate_url in allowed_channel_urls {
        match verify_in_memory_zip_release_invariants(
            zip_bytes,
            &version,
            candidate_url,
            &signing_pub_b64,
            &signing_pub_fp,
        ) {
            Ok(verified) => {
                in_mem_opt = Some(verified);
                break;
            }
            Err(err) => last_err = Some(err),
        }
    }
    let in_mem = in_mem_opt.ok_or_else(|| {
        last_err.unwrap_or_else(|| "待签归档内嵌通道地址与目标发布通道不匹配。".to_owned())
    })?;

    // Also run clean-tree scan & canonical defaults check on `extracted_kit`.
    cst_updater::verify::verify_clean_dist_tree(&extracted_kit, &version)?;
    verify_canonical_release_defaults(&extracted_kit)?;

    if let Some(src_dir) = source_kit_dir {
        cst_updater::verify::verify_clean_dist_tree(src_dir, &version)?;
        let src_sums = read_bounded_regular_file(
            &src_dir.join(SHA256SUMS_PATH),
            MAX_SHA256SUMS_BYTES,
            SHA256SUMS_PATH,
        )?;
        if src_sums != in_mem.sha256_sums.as_bytes() {
            return Err("源发行目录的 app/SHA256SUMS 与同级发行 ZIP 内容不一致，拒绝签名。".into());
        }
    }

    emit_signed_manifest(
        &signing_key,
        &release_key,
        &version,
        &in_mem.built_at,
        min_upgradable,
        base_url,
        release_notes,
        in_mem.sha256_sums,
        zip_bytes,
        archive_size,
        in_mem.unpacked_size,
        actual_archive_sha256,
        out_path.map(|p| (p, disallowed_out_dir, protected_paths)),
    )
}

async fn read_bounded_response(
    mut resp: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > limit as u64) {
        return Err(format!("响应体超过 {limit} 字节上限。"));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if out.len().saturating_add(chunk.len()) > limit {
            return Err(format!("响应体超过 {limit} 字节上限。"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub fn write_zip_entries_unpacked_size(
    kit_dir: &Path,
    rel_paths: &[String],
) -> Result<u64, String> {
    let mut total = 0u64;
    for rel in rel_paths {
        let len = fs::metadata(kit_dir.join(rel))
            .map_err(|e| format!("读取发行文件大小失败 {rel}：{e}"))?
            .len();
        total = total.checked_add(len).ok_or("发行目录总字节数溢出。")?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs::File;
    use tokio::net::TcpListener;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    pub(super) fn runtime_signer() -> SigningKey {
        SigningKey::from_bytes(&[42; 32])
    }

    #[test]
    fn runtime_zip_rejects_an_unconfigured_release_key() {
        let ota = SigningKey::from_bytes(&[15; 32]);
        let key = ReleaseKey::from_bytes(ota.verifying_key().as_bytes()).unwrap();
        let marker = cst_updater::pwsh_runtime::format_runtime_marker(
            &key.fingerprint(),
            PWSH_RUNTIME_PLATFORM,
            PWSH_PROTOCOL_VERSION,
            false,
        );
        let server = mock_pe64_gui_with_marker(2, &marker);
        let bytes = ZipWriter::new(Cursor::new(Vec::new()))
            .finish()
            .unwrap()
            .into_inner();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
        assert!(
            verify_pwsh_runtime_in_zip(&mut archive, &server)
                .unwrap_err()
                .contains("公钥指纹")
        );
    }

    fn mock_sfnt(magic: &[u8; 4]) -> Vec<u8> {
        let tables = [*b"cmap", *b"name"];
        let header_len = 12 + tables.len() * 16;
        let mut buf = vec![0u8; header_len + 8];
        buf[..4].copy_from_slice(magic);
        buf[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
        for (idx, tag) in tables.iter().enumerate() {
            let entry = 12 + idx * 16;
            buf[entry..entry + 4].copy_from_slice(tag);
            let offset = (header_len + idx * 4) as u32;
            buf[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
            buf[entry + 12..entry + 16].copy_from_slice(&4u32.to_be_bytes());
        }
        buf
    }

    fn mock_pe64_gui_with_marker(subsystem: u16, rdata_payload: &[u8]) -> Vec<u8> {
        let pe_offset = 0x80usize;
        let coff_offset = pe_offset + 4;
        let opt_offset = coff_offset + 20;
        let opt_size = 240usize;
        let num_sections = 2usize;
        let sec_table_offset = opt_offset + opt_size;
        let section_alignment = 0x1000u32;
        let file_alignment = 0x200usize;
        let text_raw_ptr = 0x200usize;
        let text_virt_size = 0x80u32;
        let text_raw_size = 0x200usize;
        let rdata_raw_ptr = text_raw_ptr + text_raw_size;
        let rdata_virt_size = rdata_payload.len().max(64) as u32;
        let rdata_raw_size = (rdata_virt_size as usize).div_ceil(file_alignment) * file_alignment;
        let rdata_virt_end =
            (0x2000u32 + rdata_virt_size + section_alignment - 1) & !(section_alignment - 1);
        let mut buf = vec![0u8; rdata_raw_ptr + rdata_raw_size];

        // DOS + PE signature
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&(pe_offset as u32).to_le_bytes());
        buf[pe_offset..coff_offset].copy_from_slice(b"PE\0\0");

        // COFF header: AMD64 (0x8664), 2 sections, Characteristics = EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE (0x0022)
        buf[coff_offset..coff_offset + 2].copy_from_slice(&0x8664u16.to_le_bytes());
        buf[coff_offset + 2..coff_offset + 4].copy_from_slice(&(num_sections as u16).to_le_bytes());
        buf[coff_offset + 16..coff_offset + 18].copy_from_slice(&(opt_size as u16).to_le_bytes());
        buf[coff_offset + 18..coff_offset + 20].copy_from_slice(&0x0022u16.to_le_bytes());

        // OptionalHeader (PE32+): Magic = 0x020b, AddressOfEntryPoint = 0x1000 (.text),
        // SectionAlignment = 0x1000, FileAlignment = 0x200, SizeOfImage, SizeOfHeaders = 0x200, Subsystem
        buf[opt_offset..opt_offset + 2].copy_from_slice(&0x020bu16.to_le_bytes());
        buf[opt_offset + 16..opt_offset + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[opt_offset + 32..opt_offset + 36].copy_from_slice(&section_alignment.to_le_bytes());
        buf[opt_offset + 36..opt_offset + 40]
            .copy_from_slice(&(file_alignment as u32).to_le_bytes());
        buf[opt_offset + 56..opt_offset + 60].copy_from_slice(&rdata_virt_end.to_le_bytes());
        buf[opt_offset + 60..opt_offset + 64].copy_from_slice(&(text_raw_ptr as u32).to_le_bytes());
        buf[opt_offset + 68..opt_offset + 70].copy_from_slice(&subsystem.to_le_bytes());

        // Section 0: `.text` (CNT_CODE | MEM_EXECUTE | MEM_READ = 0x60000020)
        let s0 = sec_table_offset;
        buf[s0..s0 + 5].copy_from_slice(b".text");
        buf[s0 + 8..s0 + 12].copy_from_slice(&text_virt_size.to_le_bytes());
        buf[s0 + 12..s0 + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[s0 + 16..s0 + 20].copy_from_slice(&(text_raw_size as u32).to_le_bytes());
        buf[s0 + 20..s0 + 24].copy_from_slice(&(text_raw_ptr as u32).to_le_bytes());
        buf[s0 + 36..s0 + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        buf[text_raw_ptr] = 0xc3; // ret

        // Section 1: `.rdata` (CNT_INITIALIZED_DATA | MEM_READ = 0x40000040, non-writable, non-executable)
        let s1 = sec_table_offset + 40;
        buf[s1..s1 + 6].copy_from_slice(b".rdata");
        buf[s1 + 8..s1 + 12].copy_from_slice(&rdata_virt_size.to_le_bytes());
        buf[s1 + 12..s1 + 16].copy_from_slice(&0x2000u32.to_le_bytes());
        buf[s1 + 16..s1 + 20].copy_from_slice(&(rdata_raw_size as u32).to_le_bytes());
        buf[s1 + 20..s1 + 24].copy_from_slice(&(rdata_raw_ptr as u32).to_le_bytes());
        buf[s1 + 36..s1 + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());
        buf[rdata_raw_ptr..rdata_raw_ptr + rdata_payload.len()].copy_from_slice(rdata_payload);

        buf
    }

    #[test]
    fn pwsh_runtime_pair_cui_and_sign_roundtrip_enforce_all_invariants() {
        use cst_updater::pwsh_runtime::{format_runtime_marker, synthetic_pwsh_runtime_files};

        let dir = TempWorkDir::create("cst-pwsh-pair").unwrap();
        let root = dir.path();
        let key_file = root.join("runtime.key");
        let (_pub_b64, fp) = generate_keypair_file(&key_file).unwrap();
        let (signing_key, release_key, _, _, _) = load_signing_key(&key_file).unwrap();

        let kit = root.join("kit");
        fs::create_dir_all(kit.join("app/tools")).unwrap();
        fs::write(kit.join(PWSH_BOOTSTRAP_PATH), b"# placeholder\n").unwrap();

        // Single-file CUI PE with trailing SuperHost bundle passes CUI check and fails GUI check
        let mut cui_with_bundle = mock_pe64_gui_with_marker(3, b"pwsh-cui");
        cui_with_bundle.extend_from_slice(b"SUPERHOST_TRAILING_BUNDLE_PAYLOAD_1234567890");
        assert!(verify_pe64_windows_cui_binary(&cui_with_bundle, "cst-pwsh.exe").is_ok());
        assert!(verify_pe64_windows_gui_binary(&cui_with_bundle, "cst-pwsh.exe").is_err());
        assert!(
            verify_pe64_windows_cui_binary(&mock_pe64_gui_with_marker(2, b"gui"), "cst-pwsh.exe")
                .is_err()
        );

        let rt_files = synthetic_pwsh_runtime_files(cui_with_bundle.clone(), &signing_key);
        for (rel, bytes) in &rt_files {
            let p = kit.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, bytes).unwrap();
        }
        let rt_marker =
            format_runtime_marker(&fp, PWSH_RUNTIME_PLATFORM, PWSH_PROTOCOL_VERSION, false);
        fs::write(
            kit.join(SERVER_EXE_PATH),
            mock_pe64_gui_with_marker(2, &rt_marker),
        )
        .unwrap();
        verify_pwsh_runtime_pair_with_key(&kit, &release_key).unwrap();

        // Reject dev_exempt=1
        let dev_marker =
            format_runtime_marker(&fp, PWSH_RUNTIME_PLATFORM, PWSH_PROTOCOL_VERSION, true);
        fs::write(
            kit.join(SERVER_EXE_PATH),
            mock_pe64_gui_with_marker(2, &dev_marker),
        )
        .unwrap();
        assert!(
            verify_pwsh_runtime_pair_with_key(&kit, &release_key)
                .unwrap_err()
                .contains("dev_exempt=1")
        );

        // Reject duplicate marker
        fs::write(
            kit.join(SERVER_EXE_PATH),
            mock_pe64_gui_with_marker(2, &[rt_marker.as_slice(), rt_marker.as_slice()].concat()),
        )
        .unwrap();
        assert!(verify_pwsh_runtime_pair_with_key(&kit, &release_key).is_err());

        // Restore valid server marker, verify sign-pwsh-runtime roundtrip & tamper rejection
        fs::write(
            kit.join(SERVER_EXE_PATH),
            mock_pe64_gui_with_marker(2, &rt_marker),
        )
        .unwrap();
        fs::remove_file(kit.join(PWSH_MANIFEST_REL_PATH)).unwrap();
        let module = "Modules/CimCmdlets/CimCmdlets.psd1";
        let files = scan_runtime_files(&kit.join(PWSH_RUNTIME_DIR)).unwrap();
        let lock = RuntimeLock {
            runtime_version: "7.6.11-cst.1".into(),
            platform: PWSH_RUNTIME_PLATFORM.into(),
            protocol_version: PWSH_PROTOCOL_VERSION,
            default_trim_profile: "balanced".into(),
            expected_root_files: vec!["cst-pwsh.exe".into(), "powershell.config.json".into()],
            module_files: vec![LockedModule {
                path: module.into(),
                entry: files[module].clone(),
            }],
            presigned_archive: None,
        };
        let real: RuntimeLock =
            serde_json::from_str(include_str!("../../../tools/cst-pwsh/runtime.lock.json"))
                .unwrap();
        assert!(real.validate(&files).is_err());
        let real_presigned = real
            .presigned_archive
            .as_ref()
            .expect("runtime.lock.json must pin presignedArchive");
        assert_eq!(
            real_presigned.key_fingerprint,
            cst_updater::manifest::OFFICIAL_PUBLIC_KEY_FINGERPRINT
        );
        assert_eq!(
            real_presigned.file_count,
            real.expected_root_files.len() + real.module_files.len()
        );
        let out_zip_path = root.join("cst-pwsh-runtime-test.zip");
        let args = SignPwshRuntimeArgs {
            dir: kit.join(PWSH_RUNTIME_DIR),
            runtime_version: "7.6.11-cst.1".into(),
            trim_profile: "balanced".into(),
            protocol_version: PWSH_PROTOCOL_VERSION,
            out_zip: Some(out_zip_path.clone()),
            private_key_file: key_file.clone(),
        };
        let extra = args.dir.join("extra.dll");
        fs::write(&extra, b"extra").unwrap();
        assert!(sign_pwsh_runtime_dir(&args, &lock).is_err());
        fs::remove_file(extra).unwrap();
        let signed_res = sign_pwsh_runtime_dir(&args, &lock).unwrap();
        let original = fs::read(&signed_res.manifest_path).unwrap();
        assert!(sign_pwsh_runtime_dir(&args, &lock).is_err());
        assert_eq!(fs::read(&signed_res.manifest_path).unwrap(), original);
        let (zip_path, zip_bytes, zip_sha256) = signed_res.out_zip.expect("out zip written");
        assert_eq!(zip_path, out_zip_path);
        assert!(zip_bytes > 0);
        assert_eq!(zip_sha256.len(), 64);
        {
            let archive_bytes = fs::read(&zip_path).unwrap();
            let mut archive = zip::ZipArchive::new(Cursor::new(archive_bytes.as_slice())).unwrap();
            assert_eq!(archive.len(), 4);
            assert!(archive.by_name("runtime-manifest.json").is_ok());
            assert!(archive.by_name("cst-pwsh.exe").is_ok());
        }
        let mut locked_with_archive = lock.clone();
        locked_with_archive.presigned_archive = Some(LockedPresignedArchive {
            tag: "pwsh-runtime-7.6.11-cst.1".into(),
            file_name: "cst-pwsh-runtime-test.zip".into(),
            url: "https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/download/pwsh-runtime-7.6.11-cst.1/cst-pwsh-runtime-test.zip".into(),
            bytes: zip_bytes,
            sha256: zip_sha256,
            manifest_sha256: signed_res.manifest_sha256.clone(),
            key_fingerprint: fp.clone(),
            file_count: signed_res.file_count,
            total_bytes: signed_res.total_bytes,
        });
        let verify_args = VerifyPwshRuntimeArgs {
            dir: args.dir.clone(),
            strict_keyless_env: false,
            check_lock: true,
            lock_file: None,
            expected_manifest_sha256: Some(signed_res.manifest_sha256.clone()),
            expected_version: Some("7.6.11-cst.1".into()),
            protocol_version: PWSH_PROTOCOL_VERSION,
        };
        let verified =
            verify_pwsh_runtime_dir_with_key(&verify_args, &locked_with_archive, &release_key)
                .unwrap();
        assert_eq!(verified.file_count, 3);
        assert_eq!(verified.key_fingerprint, fp);

        let mut bad_lock = locked_with_archive.clone();
        bad_lock.presigned_archive.as_mut().unwrap().manifest_sha256 = "0".repeat(64);
        assert!(verify_pwsh_runtime_dir_with_key(&verify_args, &bad_lock, &release_key).is_err());

        let mut bad_zip_args = SignPwshRuntimeArgs {
            dir: kit.join(PWSH_RUNTIME_DIR),
            runtime_version: "7.6.11-cst.1".into(),
            trim_profile: "balanced".into(),
            protocol_version: PWSH_PROTOCOL_VERSION,
            out_zip: Some(kit.join(PWSH_RUNTIME_DIR).join("inside.zip")),
            private_key_file: key_file.clone(),
        };
        fs::remove_file(&signed_res.manifest_path).unwrap();
        assert!(sign_pwsh_runtime_dir(&bad_zip_args, &lock).is_err());
        assert!(!signed_res.manifest_path.exists());
        let existing_dir_target = root.join("existing-dir-target");
        fs::create_dir_all(&existing_dir_target).unwrap();
        bad_zip_args.out_zip = Some(existing_dir_target);
        assert!(sign_pwsh_runtime_dir(&bad_zip_args, &lock).is_err());
        assert!(!signed_res.manifest_path.exists());
        bad_zip_args.out_zip = None;
        let res2 = sign_pwsh_runtime_dir(&bad_zip_args, &lock).unwrap();

        let mut buf = vec![0u8; 4 * 1024 * 1024 + 1];
        buf.extend_from_slice(&signing_key.to_bytes());
        fs::write(args.dir.join("large.dat"), buf).unwrap();
        let (_, _, _, seed, key_id) = load_signing_key(&key_file).unwrap();
        assert!(
            verify_no_key_leak_in_dir(
                &args.dir,
                &scan_runtime_files(&args.dir).unwrap(),
                &seed,
                &key_id
            )
            .is_err()
        );
        fs::remove_file(args.dir.join("large.dat")).unwrap();
        assert_eq!(res2.file_count, 3);
        assert_eq!(res2.key_fingerprint, fp);
        verify_pwsh_runtime_pair_with_key(&kit, &release_key).unwrap();

        // Tamper a runtime module file -> fails
        fs::write(
            kit.join("app/tools/pwsh/Modules/CimCmdlets/CimCmdlets.psd1"),
            b"tampered",
        )
        .unwrap();
        assert!(verify_pwsh_runtime_pair_with_key(&kit, &release_key).is_err());
    }

    const TEST_COMMIT_SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn build_synthetic_dist_with_channel(
        root: &Path,
        version: &str,
        pub_b64: &str,
        pub_fp: &str,
        manifest_url: &str,
        commit_sha: &str,
        build_info_json: Option<&str>,
    ) -> (PathBuf, PathBuf, PathBuf, String, u64) {
        use cst_updater::pwsh_runtime::{format_runtime_marker, synthetic_pwsh_runtime_files};

        let dist_dir = root.join("cst-pilot");
        let _ = fs::remove_dir_all(&dist_dir);
        let built_at = "2026-11-26T12:00:00Z";
        let build_info = build_info_json.map(str::to_owned).unwrap_or_else(|| {
            format!(
                "{{\"version\":\"{version}\",\"builtAt\":\"{built_at}\",\"platform\":\"windows-x86_64\",\"embedWeb\":true,\"updateEnabled\":true,\"updatePublicKeyFingerprint\":\"{pub_fp}\"}}\n"
            )
        });
        let signing_key = runtime_signer();
        let runtime_fp = configured_runtime_key().unwrap().fingerprint();
        assert_ne!(runtime_fp, pub_fp);
        let marker = format_update_root_marker(manifest_url, pub_b64);
        let rt_marker = format_runtime_marker(
            &runtime_fp,
            PWSH_RUNTIME_PLATFORM,
            PWSH_PROTOCOL_VERSION,
            false,
        );
        let bootstrap = b"# transitional placeholder\n";
        let main_bin = mock_pe64_gui_with_marker(2, b"main-gui");
        let server_bin =
            mock_pe64_gui_with_marker(2, &[marker.as_slice(), rt_marker.as_slice()].concat());
        let updater_bin = mock_pe64_gui_with_marker(2, &marker);
        let mut files = BTreeMap::from([
            ("cst-pilot.exe".to_owned(), main_bin),
            ("app/cst-server.exe".into(), server_bin.clone()),
            ("app/cst-updater.exe".into(), updater_bin.clone()),
            (
                "VERSION".into(),
                format!("cst-pilot {version}\n").into_bytes(),
            ),
            ("app/BUILD-INFO.json".into(), build_info.into_bytes()),
            (LICENSE_PATH.into(), b"MIT".to_vec()),
            (THIRD_PARTY_NOTICES_PATH.into(), b"notices".to_vec()),
            ("app/licenses/ntfs-ng-LICENSE.txt".into(), b"MIT".to_vec()),
            ("app/licenses/pi-LICENSE.txt".into(), b"MIT".to_vec()),
            (
                "app/licenses/puppeteer-LICENSE.txt".into(),
                b"Apache-2.0".to_vec(),
            ),
            (
                "app/licenses/powershell-LICENSE.txt".into(),
                b"MIT".to_vec(),
            ),
            ("app/licenses/dotnet-LICENSE.txt".into(), b"MIT".to_vec()),
            (
                "app/licenses/psreadline-LICENSE.txt".into(),
                b"BSD-2-Clause".to_vec(),
            ),
            (
                "app/fonts/SourceHanSansCN-VF.otf".into(),
                mock_sfnt(b"OTTO"),
            ),
            ("app/fonts/LICENSE.txt".into(), b"SIL OFL 1.1".to_vec()),
            (
                "app/fonts/JetBrainsMono-Regular.ttf".into(),
                mock_sfnt(&[0, 1, 0, 0]),
            ),
            (
                "app/fonts/JetBrainsMono-Medium.ttf".into(),
                mock_sfnt(&[0, 1, 0, 0]),
            ),
            (
                "app/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf".into(),
                mock_sfnt(&[0, 1, 0, 0]),
            ),
            (
                "app/fonts/JetBrainsMonoNLNerdFontMono-Medium.ttf".into(),
                mock_sfnt(&[0, 1, 0, 0]),
            ),
            (
                "app/fonts/JetBrainsMono-OFL.txt".into(),
                b"SIL OFL".to_vec(),
            ),
            ("app/prompts/AGENTS.md".into(), b"prompt".to_vec()),
            (PWSH_BOOTSTRAP_PATH.into(), bootstrap.to_vec()),
            ("app/telemetry/timserver_1.crt".into(), b"cert".to_vec()),
            ("app/telemetry/currency.json".into(), b"{}".to_vec()),
            ("app/defaults/settings.json".into(), b"{}".to_vec()),
            ("app/defaults/models-store.json".into(), b"{}".to_vec()),
            (
                "app/defaults/telemetry.json".into(),
                CANONICAL_TELEMETRY_JSON.to_vec(),
            ),
            (
                "app/defaults/web-search.json".into(),
                CANONICAL_WEB_SEARCH_JSON.to_vec(),
            ),
        ]);
        files.extend(synthetic_pwsh_runtime_files(
            mock_pe64_gui_with_marker(3, b"pwsh-cui-host"),
            &signing_key,
        ));
        for skill in cst_updater::layout::REQUIRED_SKILL_NAMES {
            files.insert(format!("app/skills/{skill}/SKILL.md"), b"skill".to_vec());
        }
        let mut sums = String::new();
        for (rel, bytes) in &files {
            let p = dist_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, bytes).unwrap();
            sums.push_str(&format!("{:x}  {rel}\n", Sha256::digest(bytes)));
        }
        fs::write(dist_dir.join(SHA256SUMS_PATH), sums.as_bytes()).unwrap();

        let archive_filename = format!("cst-pilot-{version}-windows-x64.zip");
        let zip_path = root.join(&archive_filename);
        let mut zip = ZipWriter::new(File::create(&zip_path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut unpacked = 0u64;
        for (rel, bytes) in &files {
            zip.start_file(format!("cst-pilot/{rel}"), opts).unwrap();
            zip.write_all(bytes).unwrap();
            unpacked += bytes.len() as u64;
        }
        zip.start_file(format!("cst-pilot/{SHA256SUMS_PATH}"), opts)
            .unwrap();
        zip.write_all(sums.as_bytes()).unwrap();
        unpacked += sums.len() as u64;
        zip.finish().unwrap();

        let zip_bytes = fs::read(&zip_path).unwrap();
        let attestation_path =
            root.join(format!("cst-pilot-{version}-windows-x64.attestation.json"));
        let attestation = BuildAttestation {
            schema_version: 1,
            version: version.to_owned(),
            platform: "windows-x86_64".to_owned(),
            built_at: built_at.to_owned(),
            git_commit: commit_sha.to_owned(),
            update_enabled: true,
            manifest_url: manifest_url.to_owned(),
            update_public_key_fingerprint: pub_fp.to_owned(),
            verified_key_probe: true,
            archive_filename,
            archive_size: zip_bytes.len() as u64,
            archive_sha256: format!("{:x}", Sha256::digest(&zip_bytes)),
            unpacked_size: unpacked,
            sha256_sums_sha256: format!("{:x}", Sha256::digest(sums.as_bytes())),
            updater_exe_sha256: format!("{:x}", Sha256::digest(&updater_bin)),
            server_exe_sha256: format!("{:x}", Sha256::digest(&server_bin)),
        };
        let att_sha256 = write_build_attestation(&attestation_path, &attestation).unwrap();

        (dist_dir, zip_path, attestation_path, att_sha256, unpacked)
    }

    fn build_synthetic_dist(
        root: &Path,
        version: &str,
        pub_b64: &str,
        pub_fp: &str,
        commit_sha: &str,
        build_info_json: Option<&str>,
    ) -> (PathBuf, PathBuf, PathBuf, String, u64) {
        build_synthetic_dist_with_channel(
            root,
            version,
            pub_b64,
            pub_fp,
            OFFICIAL_MANIFEST_URL,
            commit_sha,
            build_info_json,
        )
    }

    #[test]
    fn resolve_update_build_config_defaults_to_official_and_respects_channels() {
        let default_cfg = resolve_update_build_config_from_values(None, false, None, None)
            .unwrap()
            .expect("default dist must enable official stable update config");
        assert_eq!(default_cfg.manifest_url, OFFICIAL_MANIFEST_URL);
        assert_eq!(default_cfg.public_key_b64, OFFICIAL_PUBLIC_KEY_B64);
        assert_eq!(default_cfg.public_key_fingerprint, "146afb5bf759af97");

        let beta_cfg = resolve_update_build_config_from_values(
            Some(DistChannel::Beta),
            true,
            Some(OFFICIAL_MANIFEST_URL),
            None,
        )
        .unwrap()
        .expect("explicit --channel beta overrides ambient stable env url");
        assert_eq!(beta_cfg.manifest_url, OFFICIAL_BETA_MANIFEST_URL);

        assert!(
            resolve_update_build_config_from_values(Some(DistChannel::Disabled), false, None, None)
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_update_build_config_from_values(Some(DistChannel::Disabled), true, None, None)
                .is_err()
        );
        assert!(
            resolve_update_build_config_from_values(None, false, Some("disabled"), None)
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_update_build_config_from_values(None, true, Some("disabled"), None).is_err()
        );
    }

    #[test]
    fn pe64_gui_and_ssh_host_validators_enforce_strict_boundaries() {
        let gui_pe = mock_pe64_gui_with_marker(2, b"test");
        assert!(verify_pe64_windows_gui_binary(&gui_pe, "cst-pilot.exe").is_ok());

        // Zero SectionAlignment/FileAlignment, VirtualSize=0, or missing IMAGE_SCN_CNT_CODE must fail.
        let mut zero_align_pe = gui_pe.clone();
        zero_align_pe[0x80 + 24 + 32..0x80 + 24 + 40].fill(0);
        assert!(verify_pe64_windows_gui_binary(&zero_align_pe, "cst-pilot.exe").is_err());

        let mut zero_vsize_pe = gui_pe.clone();
        let sec0_off = 0x80 + 24 + 240;
        zero_vsize_pe[sec0_off + 8..sec0_off + 12].fill(0);
        assert!(verify_pe64_windows_gui_binary(&zero_vsize_pe, "cst-pilot.exe").is_err());

        let mut no_cnt_code_pe = gui_pe.clone();
        no_cnt_code_pe[sec0_off + 36..sec0_off + 40].copy_from_slice(&0x6000_0040u32.to_le_bytes());
        assert!(verify_pe64_windows_gui_binary(&no_cnt_code_pe, "cst-pilot.exe").is_err());

        // Overlapping, reversed, gapped, or SizeOfImage-mismatched virtual section layouts must fail.
        let mut overlap_virt_pe = gui_pe.clone();
        overlap_virt_pe[sec0_off + 40 + 12..sec0_off + 40 + 16]
            .copy_from_slice(&0x1000u32.to_le_bytes());
        assert!(verify_pe64_windows_gui_binary(&overlap_virt_pe, "cst-pilot.exe").is_err());

        let mut reversed_virt_pe = gui_pe.clone();
        reversed_virt_pe[sec0_off + 12..sec0_off + 16].copy_from_slice(&0x2000u32.to_le_bytes());
        reversed_virt_pe[sec0_off + 40 + 12..sec0_off + 40 + 16]
            .copy_from_slice(&0x1000u32.to_le_bytes());
        assert!(verify_pe64_windows_gui_binary(&reversed_virt_pe, "cst-pilot.exe").is_err());

        let mut gapped_virt_pe = gui_pe.clone();
        gapped_virt_pe[0x80 + 24 + 56..0x80 + 24 + 60].copy_from_slice(&0x4000u32.to_le_bytes());
        gapped_virt_pe[sec0_off + 40 + 12..sec0_off + 40 + 16]
            .copy_from_slice(&0x3000u32.to_le_bytes());
        assert!(verify_pe64_windows_gui_binary(&gapped_virt_pe, "cst-pilot.exe").is_err());

        let mut oversized_image_pe = gui_pe.clone();
        oversized_image_pe[0x80 + 24 + 56..0x80 + 24 + 60]
            .copy_from_slice(&0x4000u32.to_le_bytes());
        assert!(verify_pe64_windows_gui_binary(&oversized_image_pe, "cst-pilot.exe").is_err());

        // HTML/CSS asset extractors must handle non-ASCII UTF-8 `srcset`, descriptorless `data:...,`
        // candidates, HTML prose apostrophes outside `<style>`, quoted `url("a)b.svg")`,
        // `@import /* comment */ "theme.css"`, and ignore `content: "url(fake.png)"` string literals.
        let refs = extract_html_asset_refs(
            "<p>Don't panic</p><link rel=stylesheet href=app.css><img src = '/a.png' srcset=\"中文图.png 1x, data:image/gif;base64,R0lGODlhAQABAAAAACw=, data:image/svg+xml,<svg,/> 2x, 备用图.png 3x, ../escape.png 4x\"><style>@import /* c */ 'theme.css'; body{content:\"see url(fake.png)\";background:url(\"a)b.svg\")}</style>",
        );
        assert_eq!(
            refs,
            vec![
                "app.css",
                "/a.png",
                "中文图.png",
                "data:image/gif;base64,R0lGODlhAQABAAAAACw=",
                "data:image/svg+xml,<svg,/>",
                "备用图.png",
                "../escape.png",
                "theme.css",
                "a)b.svg"
            ]
        );
        let css_refs = extract_css_asset_refs(
            "@import url(\"base.css\"); .note::after { content: 'url(ignore-me.png)'; } .hero { background-image: url(hero.webp); }",
        );
        assert_eq!(css_refs, vec!["base.css", "hero.webp"]);

        // Embedded web build verifier must resolve `/fonts/*` and `/assets/*.css` `../fonts/*`
        // strictly against `REQUIRED_FONT_FILES`, rejecting unpackaged extra fonts.
        let mock_web_repo = env::temp_dir().join(format!("xtask-web-fonts-{}", Uuid::new_v4()));
        let mock_client = mock_web_repo.join("src/web/frontend/build/client");
        let mock_fonts = mock_web_repo.join("assets/fonts");
        fs::create_dir_all(mock_client.join("assets")).unwrap();
        fs::create_dir_all(&mock_fonts).unwrap();
        fs::write(
            mock_client.join("index.html"),
            r#"<link rel="stylesheet" href="/assets/app.css">"#,
        )
        .unwrap();
        fs::write(
            mock_client.join("assets/app.css"),
            r#"@font-face { src: url("/fonts/SourceHanSansCN-VF.otf") format("opentype"), url("../fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf") format("truetype"); }"#,
        )
        .unwrap();
        assert!(verify_embedded_web_build_dir(&mock_client, &mock_web_repo).is_err());
        fs::write(mock_fonts.join("SourceHanSansCN-VF.otf"), b"OTTO").unwrap();
        fs::write(
            mock_fonts.join("JetBrainsMonoNLNerdFontMono-Regular.ttf"),
            b"TTF",
        )
        .unwrap();
        assert!(verify_embedded_web_build_dir(&mock_client, &mock_web_repo).is_ok());
        fs::write(mock_fonts.join("UnpackagedExtra.ttf"), b"TTF").unwrap();
        fs::write(
            mock_client.join("assets/app.css"),
            r#"@font-face { src: url("/fonts/UnpackagedExtra.ttf") format("truetype"); }"#,
        )
        .unwrap();
        assert!(verify_embedded_web_build_dir(&mock_client, &mock_web_repo).is_err());
        let _ = fs::remove_dir_all(&mock_web_repo);

        let console_pe = mock_pe64_gui_with_marker(3, b"test");
        assert!(verify_pe64_windows_gui_binary(&console_pe, "cst-pilot.exe").is_err());
        assert!(verify_pe64_windows_gui_binary(b"not-a-pe", "cst-pilot.exe").is_err());

        let stable_m = format_update_root_marker(OFFICIAL_MANIFEST_URL, OFFICIAL_PUBLIC_KEY_B64);
        let beta_m = format_update_root_marker(OFFICIAL_BETA_MANIFEST_URL, OFFICIAL_PUBLIC_KEY_B64);
        let mut dual = stable_m.clone();
        dual.extend_from_slice(&beta_m);
        let mut dup_same = stable_m.clone();
        dup_same.extend_from_slice(&stable_m);
        let stable_pe = mock_pe64_gui_with_marker(2, &stable_m);
        let dual_pe = mock_pe64_gui_with_marker(2, &dual);
        let dup_same_pe = mock_pe64_gui_with_marker(2, &dup_same);
        assert!(
            verify_pe64_rdata_single_root_marker(
                &stable_pe,
                &stable_m,
                "test.exe",
                OFFICIAL_MANIFEST_URL
            )
            .is_ok()
        );
        assert!(
            verify_pe64_rdata_single_root_marker(
                &dual_pe,
                &stable_m,
                "test.exe",
                OFFICIAL_MANIFEST_URL
            )
            .is_err()
        );
        assert!(
            verify_pe64_rdata_single_root_marker(
                &dup_same_pe,
                &stable_m,
                "test.exe",
                OFFICIAL_MANIFEST_URL
            )
            .is_err()
        );

        assert_eq!(validate_ssh_host("cstoa").unwrap(), "cstoa");
        assert_eq!(
            validate_ssh_host("deploy@example.org").unwrap(),
            "deploy@example.org"
        );
        assert!(validate_ssh_host("-oProxyCommand=evil").is_err());
        assert!(validate_ssh_host("cstoa;id").is_err());
        assert!(validate_ssh_host("").is_err());
    }

    #[test]
    fn keygen_creates_valid_key_and_refuses_overwrite() {
        let dir = env::temp_dir().join(format!("xtask-keygen-{}", Uuid::new_v4()));
        let key_file = dir.join("release.key");
        let (pub_b64, fp) = generate_keypair_file(&key_file).unwrap();
        assert_eq!(pub_b64.len(), 44);
        assert_eq!(fp.len(), 16);
        assert!(parse_canonical_public_key(&pub_b64).is_ok());
        assert!(generate_keypair_file(&key_file).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_release_supports_both_dist_dir_and_zip_only_and_self_verifies() {
        let dir = env::temp_dir().join(format!("xtask-sign-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("release.key");
        let (pub_b64, fp) = generate_keypair_file(&key_file).unwrap();
        let (dist_dir, zip_path, attestation_path, att_sha256, expected_unpacked) =
            build_synthetic_dist(&dir, "v0.9.8", &pub_b64, &fp, TEST_COMMIT_SHA, None);
        let out_manifest = dir.join("manifest.signed.json");

        // 1. With explicit `--dist-dir`
        let summary = sign_release(&SignReleaseArgs {
            dist_dir: Some(dist_dir.clone()),
            zip_path: zip_path.clone(),
            attestation_path: attestation_path.clone(),
            expected_attestation_sha256: att_sha256.clone(),
            expected_commit: TEST_COMMIT_SHA.into(),
            version: Some("v0.9.8".into()),
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: Some("test notes".into()),
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .unwrap();

        assert_eq!(summary.unpacked_size, expected_unpacked);
        assert_eq!(
            summary.archive_url,
            "https://www.cstoa.top/api/agent/releases/files/v0.9.8/cst-pilot-v0.9.8-windows-x64.zip"
        );
        let (key, _, _) = parse_canonical_public_key(&pub_b64).unwrap();
        let verified = key.verify(&fs::read(&out_manifest).unwrap()).unwrap();
        assert_eq!(verified.info().archive.unpacked_size, expected_unpacked);
        // The installed 431830d validator requires the original filenames in the signed sums.
        for (rel, magic) in [
            ("app/fonts/SourceHanSansCN-VF.otf", b"OTTO"),
            ("app/fonts/JetBrainsMono-Regular.ttf", &[0, 1, 0, 0]),
            ("app/fonts/JetBrainsMono-Medium.ttf", &[0, 1, 0, 0]),
        ] {
            assert!(cst_updater::layout::REQUIRED_FONT_FILES.contains(&rel));
            let bytes = fs::read(dist_dir.join(rel)).unwrap();
            assert_eq!(
                verified.sums()[rel],
                format!("{:x}", Sha256::digest(&bytes))
            );
            cst_updater::layout::validate_sfnt_font_bytes(&bytes, magic).unwrap();
        }

        // 2. With `--dist-dir` omitted (ZIP-only extraction & verification)
        let out_manifest_zip_only = dir.join("manifest-zip-only.signed.json");
        let summary2 = sign_release(&SignReleaseArgs {
            dist_dir: None,
            zip_path,
            attestation_path,
            expected_attestation_sha256: att_sha256,
            expected_commit: TEST_COMMIT_SHA.into(),
            version: None,
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: Some("zip only".into()),
            out_path: out_manifest_zip_only.clone(),
            private_key_file: key_file,
        })
        .unwrap();
        assert_eq!(summary2.version, "v0.9.8");
        assert_eq!(summary2.unpacked_size, expected_unpacked);
        assert!(
            key.verify(&fs::read(&out_manifest_zip_only).unwrap())
                .is_ok()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_release_rejects_mismatched_attestation_hash_wrong_commit_or_tampered_artifacts() {
        let dir = env::temp_dir().join(format!("xtask-sign-bind-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("release.key");
        let (pub_b64, fp) = generate_keypair_file(&key_file).unwrap();
        let out_manifest = dir.join("manifest.signed.json");

        // 1. Missing updatePublicKeyFingerprint in BUILD-INFO.json must fail.
        let (dist_dir, zip_path, attestation_path, att_sha256, _) = build_synthetic_dist(
            &dir,
            "v0.9.8",
            &pub_b64,
            &fp,
            TEST_COMMIT_SHA,
            Some(
                "{\"version\":\"v0.9.8\",\"builtAt\":\"2026-11-26T12:00:00Z\",\"platform\":\"windows-x86_64\",\"embedWeb\":true,\"updateEnabled\":true}\n",
            ),
        );
        let err = sign_release(&SignReleaseArgs {
            dist_dir: Some(dist_dir),
            zip_path,
            attestation_path,
            expected_attestation_sha256: att_sha256,
            expected_commit: TEST_COMMIT_SHA.into(),
            version: Some("v0.9.8".into()),
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: None,
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .err()
        .expect("missing fingerprint must fail");
        assert!(err.contains("updatePublicKeyFingerprint"));

        // 2. Swapping attestation + artifacts together without matching out-of-band SHA-256 must fail.
        let (dist_dir, zip_path, attestation_path, att_sha256, _) =
            build_synthetic_dist(&dir, "v0.9.8", &pub_b64, &fp, TEST_COMMIT_SHA, None);
        let err = sign_release(&SignReleaseArgs {
            dist_dir: Some(dist_dir.clone()),
            zip_path: zip_path.clone(),
            attestation_path: attestation_path.clone(),
            expected_attestation_sha256: "e".repeat(64),
            expected_commit: TEST_COMMIT_SHA.into(),
            version: Some("v0.9.8".into()),
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: None,
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .err()
        .expect("mismatched attestation SHA-256 must fail");
        assert!(err.contains("构建证明 SHA-256"));

        // 3. Approved commit mismatch must fail.
        let err = sign_release(&SignReleaseArgs {
            dist_dir: Some(dist_dir.clone()),
            zip_path: zip_path.clone(),
            attestation_path: attestation_path.clone(),
            expected_attestation_sha256: att_sha256.clone(),
            expected_commit: "f".repeat(40),
            version: Some("v0.9.8".into()),
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: None,
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .err()
        .expect("wrong expected commit must fail");
        assert!(err.contains("提交哈希"));

        // 4. verifiedKeyProbe=false must fail even if SHA-256 matches.
        let mut unverified_att =
            read_and_verify_build_attestation(&attestation_path, &att_sha256).unwrap();
        unverified_att.verified_key_probe = false;
        let unverified_sha = write_build_attestation(&attestation_path, &unverified_att).unwrap();
        let err = sign_release(&SignReleaseArgs {
            dist_dir: Some(dist_dir.clone()),
            zip_path: zip_path.clone(),
            attestation_path: attestation_path.clone(),
            expected_attestation_sha256: unverified_sha,
            expected_commit: TEST_COMMIT_SHA.into(),
            version: Some("v0.9.8".into()),
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: None,
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .err()
        .expect("unverified key probe must fail");
        assert!(err.contains("verifiedKeyProbe"));

        // 5. Substituting app/cst-updater.exe after build (mismatching attestation digest) must fail.
        unverified_att.verified_key_probe = true;
        unverified_att.updater_exe_sha256 = "0".repeat(64);
        let tampered_sha = write_build_attestation(&attestation_path, &unverified_att).unwrap();
        let err = sign_release(&SignReleaseArgs {
            dist_dir: Some(dist_dir),
            zip_path,
            attestation_path,
            expected_attestation_sha256: tampered_sha,
            expected_commit: TEST_COMMIT_SHA.into(),
            version: Some("v0.9.8".into()),
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: None,
            out_path: out_manifest,
            private_key_file: key_file,
        })
        .err()
        .expect("tampered updater digest must fail");
        assert!(err.contains(UPDATER_EXE_PATH));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_probe_command_validates_stdout_and_exit_status() {
        #[cfg(windows)]
        let make_cmd = |script: &str| {
            let mut c = Command::new("cmd.exe");
            c.args(["/C", script]);
            c
        };
        #[cfg(not(windows))]
        let make_cmd = |script: &str| {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", script]);
            c
        };

        assert!(
            verify_probe_command(
                make_cmd("echo 0123456789abcdef"),
                "test.exe",
                "0123456789abcdef"
            )
            .is_ok()
        );
        assert!(
            verify_probe_command(
                make_cmd("echo deadbeefdeadbeef"),
                "test.exe",
                "0123456789abcdef"
            )
            .is_err()
        );
        assert!(verify_probe_command(make_cmd("exit 1"), "test.exe", "0123456789abcdef").is_err());
    }

    #[tokio::test]
    async fn execute_release_supports_attested_bundle_digest_pinned_package_and_channel_guard() {
        let dir = env::temp_dir().join(format!("xtask-exec-release-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("release.key");
        let (pub_b64, fp) = generate_keypair_file(&key_file).unwrap();
        let (dist_dir, zip_path, _att_path, att_sha256, _) =
            build_synthetic_dist(&dir, "v0.9.9", &pub_b64, &fp, TEST_COMMIT_SHA, None);
        let zip_sha256 = format!("{:x}", Sha256::digest(fs::read(&zip_path).unwrap()));

        // 1. Formal `stable`-marked package can sync to `beta` (runtime channel switcher), while
        //    pushing a `beta`-marked package to `stable` must still fail in both modes!
        execute_release(
            &ReleaseCommandArgs {
                package_path: dir.clone(),
                min_upgradable: "v0.9.0".into(),
                channel: "beta".into(),
                version: None,
                attestation_path: None,
                expected_attestation_sha256: Some(att_sha256.clone()),
                expected_commit: Some(TEST_COMMIT_SHA.into()),
                expected_archive_sha256: None,
                notes_file: None,
                notes_inline: None,
                private_key_file: key_file.clone(),
                out_manifest: None,
                ssh_host: None,
                ssh_remote_port: DEFAULT_SSH_REMOTE_PORT,
                admin_url: None,
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: None,
                public_archive_url: None,
                activate: true,
                dry_run: true,
            },
            None,
        )
        .await
        .expect("formal stable-attested package may also sync to beta channel");

        let beta_dir = dir.join("beta-only");
        fs::create_dir_all(&beta_dir).unwrap();
        let (_, beta_zip_path, _, beta_att_sha256, _) = build_synthetic_dist_with_channel(
            &beta_dir,
            "v0.9.9-beta.1",
            &pub_b64,
            &fp,
            OFFICIAL_BETA_MANIFEST_URL,
            TEST_COMMIT_SHA,
            None,
        );
        let beta_zip_sha256 = format!("{:x}", Sha256::digest(fs::read(&beta_zip_path).unwrap()));

        let cross_err = execute_release(
            &ReleaseCommandArgs {
                package_path: beta_dir.clone(),
                min_upgradable: "v0.9.0".into(),
                channel: "stable".into(),
                version: None,
                attestation_path: None,
                expected_attestation_sha256: Some(beta_att_sha256),
                expected_commit: Some(TEST_COMMIT_SHA.into()),
                expected_archive_sha256: None,
                notes_file: None,
                notes_inline: None,
                private_key_file: key_file.clone(),
                out_manifest: None,
                ssh_host: None,
                ssh_remote_port: DEFAULT_SSH_REMOTE_PORT,
                admin_url: None,
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: None,
                public_archive_url: None,
                activate: true,
                dry_run: true,
            },
            None,
        )
        .await
        .expect_err("pushing beta-attested package to stable must fail");
        assert!(cross_err.contains("通道"));

        let cross_pinned_err = execute_release(
            &ReleaseCommandArgs {
                package_path: beta_zip_path,
                min_upgradable: "v0.9.0".into(),
                channel: "stable".into(),
                version: None,
                attestation_path: None,
                expected_attestation_sha256: None,
                expected_commit: None,
                expected_archive_sha256: Some(beta_zip_sha256),
                notes_file: None,
                notes_inline: None,
                private_key_file: key_file.clone(),
                out_manifest: None,
                ssh_host: None,
                ssh_remote_port: DEFAULT_SSH_REMOTE_PORT,
                admin_url: None,
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: None,
                public_archive_url: None,
                activate: true,
                dry_run: true,
            },
            None,
        )
        .await
        .expect_err(
            "pushing beta binary to stable in digest-pinned mode must fail static root check",
        );
        assert!(cross_pinned_err.contains("静态标记"));

        // 2. Digest-pinned single ZIP dry-run (`--expected-archive-sha256`) verifies SHA-256 + PE64 + .rdata marker.
        execute_release(
            &ReleaseCommandArgs {
                package_path: zip_path.clone(),
                min_upgradable: "v0.9.0".into(),
                channel: "stable".into(),
                version: None,
                attestation_path: None,
                expected_attestation_sha256: None,
                expected_commit: None,
                expected_archive_sha256: Some(zip_sha256),
                notes_file: None,
                notes_inline: Some("standalone zip dry run".into()),
                private_key_file: key_file.clone(),
                out_manifest: None,
                ssh_host: None,
                ssh_remote_port: DEFAULT_SSH_REMOTE_PORT,
                admin_url: None,
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: None,
                public_archive_url: None,
                activate: true,
                dry_run: true,
            },
            None,
        )
        .await
        .expect("digest-pinned single ZIP dry-run must succeed");
        let _ = dist_dir;

        // 3. Full attested bundle (`--package <dist_parent_dir>`) upload + public endpoint verification.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_token = "t".repeat(48);
        let server_token = expected_token.clone();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let hdr = String::from_utf8_lossy(&raw[..pos]);
                    assert!(
                        hdr.starts_with("POST /v1/admin/releases?channel=stable&activate=true")
                    );
                    assert!(
                        hdr.to_ascii_lowercase()
                            .contains(&format!("authorization: bearer {server_token}"))
                    );
                    for line in hdr.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap();
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_len
                {
                    break;
                }
            }
            let body = &raw[header_end.unwrap()..header_end.unwrap() + content_len];
            // Extract uploaded manifest part and archive part size from multipart body
            let m_hdr =
                b"filename=\"manifest.signed.json\"\r\nContent-Type: application/json\r\n\r\n";
            let m_start = body.windows(m_hdr.len()).position(|w| w == m_hdr).unwrap() + m_hdr.len();
            let m_end = body[m_start..]
                .windows(4)
                .position(|w| w == b"\r\n--")
                .unwrap()
                + m_start;
            let uploaded_manifest = body[m_start..m_end].to_vec();

            let a_hdr = b"Content-Type: application/zip\r\n\r\n";
            let a_start = body.windows(a_hdr.len()).position(|w| w == a_hdr).unwrap() + a_hdr.len();
            let a_end = body[a_start..]
                .windows(4)
                .rposition(|w| w == b"\r\n--")
                .unwrap()
                + a_start;
            let uploaded_archive_len = a_end - a_start;

            let body_json =
                r#"{"channel":"stable","activated":true,"record":{"version":"v0.9.9"}}"#;
            let resp = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_json}",
                body_json.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            drop(sock);

            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 2048];
            let _ = sock.read(&mut req_buf).await.unwrap();
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                uploaded_manifest.len()
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(&uploaded_manifest).await.unwrap();
            drop(sock);

            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 2048];
            let _ = sock.read(&mut req_buf).await.unwrap();
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {uploaded_archive_len}\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
        });

        execute_release(
            &ReleaseCommandArgs {
                package_path: dir.clone(),
                min_upgradable: "v0.9.0".into(),
                channel: "stable".into(),
                version: None,
                attestation_path: None,
                expected_attestation_sha256: Some(att_sha256),
                expected_commit: Some(TEST_COMMIT_SHA.into()),
                expected_archive_sha256: None,
                notes_file: None,
                notes_inline: Some("one-shot release test".into()),
                private_key_file: key_file,
                out_manifest: None,
                ssh_host: None,
                ssh_remote_port: DEFAULT_SSH_REMOTE_PORT,
                admin_url: Some(format!("http://{addr}/v1/admin/releases")),
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: Some(format!(
                    "http://{addr}/v1/releases/channels/stable/latest"
                )),
                public_archive_url: Some(format!(
                    "http://{addr}/v1/releases/files/v0.9.9/cst-pilot-v0.9.9-windows-x64.zip"
                )),
                activate: true,
                dry_run: false,
            },
            Some(&Zeroizing::new(expected_token)),
        )
        .await
        .unwrap();

        server.await.unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ssh_stdio_framing_key_leak_guard_and_publish_release_channel_digest_guards() {
        let dir = env::temp_dir().join(format!("xtask-ssh-and-guards-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("release.key");
        let (pub_b64, fp) = generate_keypair_file(&key_file).unwrap();
        let (_dist_dir, zip_path, att_path, att_sha256, _) =
            build_synthetic_dist(&dir, "v0.9.10", &pub_b64, &fp, TEST_COMMIT_SHA, None);

        // 1. Live `release` AND `publish-release` without explicit target must fail closed!
        let missing_target_err = parse_release_command_args(
            [
                "--package",
                zip_path.to_str().unwrap(),
                "--min-upgradable",
                "v0.9.0",
                "--expected-attestation-sha256",
                &att_sha256,
                "--expected-commit",
                TEST_COMMIT_SHA,
                "--private-key-file",
                key_file.to_str().unwrap(),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .err()
        .expect("live release without explicit target must fail");
        assert!(missing_target_err.contains("--ssh-host"));

        let missing_pub_admin_err = parse_publish_release_args(
            ["--manifest", "m.json", "--zip", zip_path.to_str().unwrap()]
                .into_iter()
                .map(str::to_owned),
        )
        .err()
        .expect("publish-release without --admin-url must fail");
        assert!(missing_pub_admin_err.contains("--admin-url"));

        let ssh_argv = build_ssh_stdio_args("cstoa", 8787).unwrap();
        assert!(
            ssh_argv
                .windows(2)
                .any(|w| w == ["-o", "ForkAfterAuthentication=no"])
        );
        assert!(
            ssh_argv
                .windows(4)
                .any(|w| w == ["-W", "127.0.0.1:8787", "--", "cstoa"])
        );

        // Error message when `BUILD-INFO.json` contains a secret in `updatePublicKeyFingerprint` must NOT echo it!
        let raw_key_b64 = fs::read_to_string(&key_file).unwrap();
        let secret_trimmed = raw_key_b64.trim();
        let bad_bi = format!(
            "{{\"version\":\"v0.9.10\",\"builtAt\":\"2026-11-26T12:00:00Z\",\"platform\":\"windows-x86_64\",\"embedWeb\":true,\"updateEnabled\":true,\"updatePublicKeyFingerprint\":\"{secret_trimmed}\"}}"
        );
        let bi_err = validate_build_info_bytes(bad_bi.as_bytes(), "v0.9.10", &fp).unwrap_err();
        assert!(!bi_err.contains(secret_trimmed));
        assert!(!bi_err.contains(&secret_trimmed[..16]));

        // 2. Passing `--notes-file` pointing to `release.key` (or embedding signing seed in notes) must fail!
        let out_manifest = dir.join("manifest.signed.json");
        let notes_key_err = sign_release(&SignReleaseArgs {
            dist_dir: None,
            zip_path: zip_path.clone(),
            attestation_path: att_path.clone(),
            expected_attestation_sha256: att_sha256.clone(),
            expected_commit: TEST_COMMIT_SHA.into(),
            version: None,
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: Some(key_file.clone()),
            notes_inline: None,
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .err()
        .expect("notes_file pointing at private key must be blocked");
        assert!(notes_key_err.contains("安全阻断"));

        let raw_key_b64 = fs::read_to_string(&key_file).unwrap();
        let inline_leak_err = sign_release(&SignReleaseArgs {
            dist_dir: None,
            zip_path: zip_path.clone(),
            attestation_path: att_path.clone(),
            expected_attestation_sha256: att_sha256.clone(),
            expected_commit: TEST_COMMIT_SHA.into(),
            version: None,
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: Some(format!("oops {}", raw_key_b64.trim())),
            out_path: out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .err()
        .expect("inline notes containing signing key seed must be blocked");
        assert!(inline_leak_err.contains("安全阻断"));

        // Mixed-case 64-char hex of signing seed must ALSO be blocked against a real valid ZIP!
        let (_, _, _, seed_bytes, _) = load_signing_key(&key_file).unwrap();
        let valid_zip_bytes = fs::read(&zip_path).unwrap();
        assert!(verify_no_signing_key_leak(&seed_bytes, &valid_zip_bytes, "clean").is_ok());
        let mut mixed_hex = String::new();
        for (idx, b) in seed_bytes.iter().enumerate() {
            if idx % 2 == 0 {
                mixed_hex.push_str(&format!("{b:02x}"));
            } else {
                mixed_hex.push_str(&format!("{b:02X}"));
            }
        }
        let mixed_err =
            verify_no_signing_key_leak(&seed_bytes, &valid_zip_bytes, &mixed_hex).unwrap_err();
        assert!(mixed_err.contains("安全阻断"));

        // 3. Sign a valid manifest into a multi-level missing parent directory, verify overwrite refusal,
        //    then verify standalone `publish_release` rejects wrong channel & wrong ZIP digest.
        let nested_out_manifest = dir.join("nested_a/nested_b/manifest.signed.json");
        sign_release(&SignReleaseArgs {
            dist_dir: None,
            zip_path: zip_path.clone(),
            attestation_path: att_path.clone(),
            expected_attestation_sha256: att_sha256.clone(),
            expected_commit: TEST_COMMIT_SHA.into(),
            version: None,
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: Some("clean notes".into()),
            out_path: nested_out_manifest.clone(),
            private_key_file: key_file.clone(),
        })
        .unwrap();
        assert!(nested_out_manifest.is_file());
        fs::copy(&nested_out_manifest, &out_manifest).unwrap();

        // Overwriting an existing manifest output path must fail closed!
        assert!(
            sign_release(&SignReleaseArgs {
                dist_dir: None,
                zip_path: zip_path.clone(),
                attestation_path: att_path,
                expected_attestation_sha256: att_sha256,
                expected_commit: TEST_COMMIT_SHA.into(),
                version: None,
                min_upgradable: "v0.9.0".into(),
                base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                notes_file: None,
                notes_inline: Some("second write".into()),
                out_path: nested_out_manifest,
                private_key_file: key_file.clone(),
            })
            .is_err()
        );

        let beta_dir = dir.join("beta-only-pub");
        fs::create_dir_all(&beta_dir).unwrap();
        let (_, beta_zip_path, beta_att_path, beta_att_sha256, _) =
            build_synthetic_dist_with_channel(
                &beta_dir,
                "v0.9.10-beta.1",
                &pub_b64,
                &fp,
                OFFICIAL_BETA_MANIFEST_URL,
                TEST_COMMIT_SHA,
                None,
            );
        let beta_manifest = beta_dir.join("manifest.signed.json");
        sign_release(&SignReleaseArgs {
            dist_dir: None,
            zip_path: beta_zip_path.clone(),
            attestation_path: beta_att_path,
            expected_attestation_sha256: beta_att_sha256,
            expected_commit: TEST_COMMIT_SHA.into(),
            version: None,
            min_upgradable: "v0.9.0".into(),
            base_url: DEFAULT_PUBLIC_BASE_URL.into(),
            notes_file: None,
            notes_inline: Some("beta notes".into()),
            out_path: beta_manifest.clone(),
            private_key_file: key_file,
        })
        .unwrap();

        let tok = Zeroizing::new("t".repeat(48));
        let wrong_ch_err = publish_release(
            &PublishReleaseArgs {
                manifest_path: beta_manifest,
                zip_path: beta_zip_path,
                channel: "stable".into(),
                activate: false,
                admin_url: "http://127.0.0.1:9/v1/admin/releases".into(),
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: None,
                public_archive_url: None,
                public_key_b64: pub_b64.clone(),
            },
            &tok,
        )
        .await
        .expect_err("publishing beta-marked archive to stable via publish-release must fail");
        assert!(wrong_ch_err.contains("静态标记"));

        let bad_zip = dir.join("tampered.zip");
        let mut tampered_bytes = fs::read(&zip_path).unwrap();
        tampered_bytes[0] ^= 0xff;
        fs::write(&bad_zip, &tampered_bytes).unwrap();
        let wrong_sha_err = publish_release(
            &PublishReleaseArgs {
                manifest_path: out_manifest,
                zip_path: bad_zip,
                channel: "stable".into(),
                activate: false,
                admin_url: "http://127.0.0.1:9/v1/admin/releases".into(),
                public_base_url: DEFAULT_PUBLIC_BASE_URL.into(),
                public_manifest_url: None,
                public_archive_url: None,
                public_key_b64: pub_b64,
            },
            &tok,
        )
        .await
        .expect_err("tampered ZIP digest must fail before unpacking or uploading");
        assert!(wrong_sha_err.contains("SHA-256"));

        // 4. Verify `parse_raw_http1_response` rejects conflicting CL+TE and unclosed chunked bodies,
        // and `exchange_http1_over_child_stdio` drains >4 KiB stderr, verifies stdin EOF, and rejects non-zero exit.
        assert!(
            parse_raw_http1_response(
                b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
                1024
            )
            .is_err()
        );
        assert!(
            parse_raw_http1_response(
                b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n",
                1024
            )
            .is_err()
        );
        assert!(
            parse_raw_http1_response(
                b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}EXTRA",
                1024
            )
            .is_err()
        );
        assert!(
            parse_raw_http1_response(
                b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\nSMUGGLED",
                1024
            )
            .is_err()
        );
        // Forbidden trailers (`Content-Length`, `Content-Encoding`, `Content-Range`) in chunked trailer must be rejected.
        for bad_trailer in [
            "Content-Length: 2",
            "Content-Encoding: gzip",
            "Content-Range: bytes 0-1/2",
        ] {
            let raw_t = format!(
                "HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{{}}\r\n0\r\n{bad_trailer}\r\n\r\n"
            );
            assert!(parse_raw_http1_response(raw_t.as_bytes(), 1024).is_err());
        }
        let (code, body) = parse_raw_http1_response(
            b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\nX-Checksum: ok\r\n\r\n",
            1024,
        )
        .unwrap();
        assert_eq!(code, 201);
        assert_eq!(body, b"{}");

        #[cfg(windows)]
        let spawn_mock_ssh = |exit_code: i32| {
            let mut c = tokio::process::Command::new("pwsh");
            c.args([
                "-NoProfile",
                "-Command",
                &format!(
                    "$ms = [System.IO.MemoryStream]::new(); [Console]::OpenStandardInput().CopyTo($ms); $sha = [System.BitConverter]::ToString([System.Security.Cryptography.SHA256]::HashData($ms.ToArray())).Replace('-','').ToLowerInvariant(); [Console]::Error.Write(('E' * 8192)); $outJson = '{{\"sha256\":\"' + $sha + '\"}}'; [Console]::Out.Write(\"HTTP/1.1 201 Created`r`nContent-Length: $($outJson.Length)`r`n`r`n$outJson\"); exit {exit_code}"
                ),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
            c.spawn().unwrap()
        };
        #[cfg(not(windows))]
        let spawn_mock_ssh = |exit_code: i32| {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.args([
                "-c",
                &format!(
                    "sha=$(sha256sum | awk '{{print $1}}'); head -c 8192 /dev/zero | tr '\\0' 'E' >&2; body=$(printf '{{\"sha256\":\"%s\"}}' \"$sha\"); printf 'HTTP/1.1 201 Created\\r\\nContent-Length: %s\\r\\n\\r\\n%s' \"${{#body}}\" \"$body\"; exit {exit_code}"
                ),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
            c.spawn().unwrap()
        };

        // Cross the 64 KiB chunk-streaming boundary (`70_000` bytes) with full multipart HTTP/1.1 framing.
        let multi_chunk_zip: Vec<u8> = (0..70_000usize).map(|i| (i % 251) as u8).collect();
        let mp_prefix = b"--cst-b\r\nContent-Disposition: form-data; name=\"archive\"; filename=\"a.zip\"\r\nContent-Type: application/zip\r\n\r\n";
        let mp_suffix = b"\r\n--cst-b--\r\n";
        let mp_total = mp_prefix.len() + multi_chunk_zip.len() + mp_suffix.len();
        let req_h = format!(
            "POST /v1/admin/releases?channel=stable&activate=true HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nContent-Type: multipart/form-data; boundary=cst-b\r\nContent-Length: {mp_total}\r\nConnection: close\r\n\r\n"
        );
        let expected_wire_sha = format!(
            "{:x}",
            Sha256::digest(
                [
                    req_h.as_bytes(),
                    mp_prefix.as_slice(),
                    multi_chunk_zip.as_slice(),
                    mp_suffix.as_slice()
                ]
                .concat()
            )
        );
        let (ok_code, ok_body) = exchange_http1_over_child_stdio(
            spawn_mock_ssh(0),
            req_h.as_bytes(),
            mp_prefix,
            &multi_chunk_zip,
            mp_suffix,
            Duration::from_secs(15),
            true,
        )
        .await
        .unwrap();
        assert_eq!(ok_code, 201);
        assert_eq!(
            ok_body,
            format!("{{\"sha256\":\"{expected_wire_sha}\"}}").as_bytes()
        );

        let nonzero_err = exchange_http1_over_child_stdio(
            spawn_mock_ssh(255),
            req_h.as_bytes(),
            mp_prefix,
            b"zip",
            mp_suffix,
            Duration::from_secs(15),
            true,
        )
        .await
        .expect_err("non-zero ssh exit must fail even if HTTP 201 was printed");
        assert!(nonzero_err.contains("异常退出"));

        // Write failure (child closes stdin immediately while caller streams large body) must fail
        // specifically with write-incomplete / broken-stream error rather than timeout!
        #[cfg(windows)]
        let early_close_child = tokio::process::Command::new("pwsh")
            .args([
                "-NoProfile",
                "-Command",
                "[Console]::Out.Write(\"HTTP/1.1 201 Created`r`nContent-Length: 2`r`n`r`n{}\"); exit 0",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let early_close_child = tokio::process::Command::new("/bin/sh")
            .args([
                "-c",
                "exec 0<&-; printf 'HTTP/1.1 201 Created\\r\\nContent-Length: 2\\r\\n\\r\\n{}'; exit 0",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let big_payload = vec![b'Z'; 4 * 1024 * 1024];
        let write_fail_err = exchange_http1_over_child_stdio(
            early_close_child,
            req_h.as_bytes(),
            mp_prefix,
            &big_payload,
            mp_suffix,
            Duration::from_secs(15),
            false,
        )
        .await
        .expect_err("early stdin close during multi-MiB upload must fail");
        assert!(
            write_fail_err.contains("请求发送未完整结束") || write_fail_err.contains("写入流中断"),
            "unexpected write failure message: {write_fail_err}"
        );
        assert!(!write_fail_err.contains("超时"));

        // Hung child exceeding `io_timeout` must be killed and reaped cleanly (`!is_process_alive`).
        #[cfg(windows)]
        let hung_child = tokio::process::Command::new("pwsh")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let hung_child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let hung_pid = hung_child.id().expect("hung child pid");
        let timeout_err = exchange_http1_over_child_stdio(
            hung_child,
            req_h.as_bytes(),
            mp_prefix,
            b"zip",
            mp_suffix,
            Duration::from_millis(200),
            false,
        )
        .await
        .expect_err("hung ssh child must time out and be killed");
        assert!(timeout_err.contains("超时"));
        assert!(!cst_os::is_process_alive(hung_pid));

        let _ = fs::remove_dir_all(&dir);
    }
}
