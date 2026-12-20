use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use cst_os::{
    FileIdentity, is_reparse_or_symlink, pin_directory_handle, try_open_read_in_pinned_dir,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use url::Url;
use zip::ZipArchive;

use crate::manifest::{
    Archive, MAX_MANIFEST_BYTES, ReleaseKey, SignedManifest, is_disabled_update_sentinel,
    validate_release_url, version,
};

/// Built-in official CSTOA offline voice-pack manifest endpoint.
pub const OFFICIAL_VOICE_MANIFEST_URL: &str =
    "https://www.cstoa.top/api/agent/releases/voice/latest";

/// Distinct Ed25519 signature domain prefixes isolating voice-pack manifests from main app releases.
pub const VOICE_MANIFEST_DOMAIN: &[u8] = b"cst-pilot-voice-manifest-v1\n";
pub const VOICE_SUMS_DOMAIN: &[u8] = b"cst-pilot-voice-sums-v1\n";

/// Maximum voice-pack archive size (512 MiB compressed), unpacked size (1 GiB),
/// file count, and directory recursion depth.
pub const MAX_VOICE_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_VOICE_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_VOICE_FILES: usize = 2_000;
pub const MAX_VOICE_DIR_DEPTH: usize = 8;

/// Canonical relative filename of the signed manifest persisted inside `data/voice/current/`.
pub const VOICE_SIGNED_MANIFEST_FILE: &str = "manifest.signed.json";
/// Canonical relative path of the offline STT worker executable inside the voice pack.
pub const VOICE_WORKER_REL_PATH: &str = "cst-stt.exe";
/// Canonical relative path of the Silero VAD ONNX model inside the voice pack.
pub const VOICE_VAD_REL_PATH: &str = "vad/silero_vad.onnx";
/// Canonical relative path of the ASR token table inside the voice pack.
pub const VOICE_TOKENS_REL_PATH: &str = "model/tokens.txt";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VoicePackageManifest {
    pub schema_version: u32,
    pub platform: String,
    pub version: String,
    pub built_at: String,
    pub model_id: String,
    pub model_name: String,
    #[serde(default)]
    pub release_notes: String,
    pub archive: Archive,
    pub sha256_sums: String,
    pub sha256_signature: String,
}

#[derive(Clone)]
pub struct VerifiedVoiceRelease {
    pub info: VoicePackageManifest,
    pub sums: BTreeMap<String, String>,
    envelope: Vec<u8>,
}

impl VerifiedVoiceRelease {
    pub fn info(&self) -> &VoicePackageManifest {
        &self.info
    }

    pub fn sums(&self) -> &BTreeMap<String, String> {
        &self.sums
    }

    pub fn envelope(&self) -> &[u8] {
        &self.envelope
    }

    pub fn is_newer_than(&self, installed_version: &str) -> Result<bool, String> {
        Ok(version(&self.info.version)? > version(installed_version)?)
    }
}

#[derive(Clone, Debug)]
pub struct VerifiedInstalledVoicePack {
    pub info: VoicePackageManifest,
    pub root_dir: PathBuf,
    pub worker_exe: PathBuf,
    pub total_bytes: u64,
}

/// Verified voice-pack directory holding pinned read-only directory/file handles to prevent
/// TOCTOU file replacement between Ed25519/SHA-256 verification and worker launch.
pub struct VerifiedPinnedVoicePack {
    pub installed: VerifiedInstalledVoicePack,
    pub worker_identity: FileIdentity,
    _pinned_dirs: Vec<File>,
    _pinned_files: Vec<File>,
}

/// Resolves the compile-time voice-pack manifest URL under the same trust root as app updates.
pub fn resolve_compiled_voice_manifest_url_from_opt(
    voice_url_env: Option<&str>,
    update_url_env: Option<&str>,
    public_key_env: Option<&str>,
) -> Result<Url, String> {
    if voice_url_env.is_some_and(is_disabled_update_sentinel)
        || update_url_env.is_some_and(is_disabled_update_sentinel)
        || public_key_env.is_some_and(is_disabled_update_sentinel)
    {
        return Err("当前构建未启用离线语音包在线下载。".into());
    }

    let candidate = if let Some(explicit) = voice_url_env.map(str::trim).filter(|s| !s.is_empty()) {
        explicit.to_owned()
    } else if let Some(update_raw) = update_url_env.map(str::trim).filter(|s| !s.is_empty()) {
        let trimmed = update_raw.trim_end_matches('/');
        let base = trimmed
            .strip_suffix("/latest")
            .or_else(|| trimmed.strip_suffix("/beta"));
        if let Some(prefix) = base {
            format!("{prefix}/voice/latest")
        } else {
            return Err(
                "自定义更新地址无法推导语音包清单地址，请显式配置 CST_VOICE_MANIFEST_URL。".into(),
            );
        }
    } else {
        OFFICIAL_VOICE_MANIFEST_URL.to_owned()
    };

    let parsed = validate_release_url(&candidate)?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("语音包清单地址不允许包含查询参数或片段。".into());
    }
    Ok(parsed)
}

pub fn compiled_voice_manifest_url() -> Result<Url, String> {
    resolve_compiled_voice_manifest_url_from_opt(
        option_env!("CST_VOICE_MANIFEST_URL"),
        option_env!("CST_UPDATE_MANIFEST_URL"),
        option_env!("CST_UPDATE_PUBLIC_KEY"),
    )
}

fn is_lower_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_windows_reserved_device_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a relative path inside a voice-pack archive (`/`-separated, portable Windows-safe
/// filenames, no traversal, no reserved device names, no trailing dots/spaces).
pub fn validate_voice_rel_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.len() > 240
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.contains('\0')
        || path.eq_ignore_ascii_case(VOICE_SIGNED_MANIFEST_FILE)
    {
        return Err("语音包文件路径无效。".into());
    }
    let mut depth = 0usize;
    for seg in path.split('/') {
        depth += 1;
        if depth > MAX_VOICE_DIR_DEPTH {
            return Err("语音包目录层级超出安全上限。".into());
        }
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("语音包路径包含非法目录跳转。".into());
        }
        if seg.ends_with('.') || seg.ends_with(' ') || seg.starts_with(' ') {
            return Err("语音包文件名包含非法首尾空格或句点。".into());
        }
        if is_windows_reserved_device_name(seg) {
            return Err("语音包路径包含 Windows 保留设备名。".into());
        }
        if seg.bytes().any(|b| {
            !(0x20..0x7f).contains(&b)
                || matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*')
        }) {
            return Err("语音包路径包含非法或不可移植字符。".into());
        }
    }
    Ok(())
}

/// Shared completeness check enforced by both `xtask build-voice-pack` and runtime verification.
pub fn validate_required_voice_entries<'a>(
    rel_paths: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    let mut has_worker = false;
    let mut has_vad = false;
    let mut has_tokens = false;
    let mut has_encoder = false;
    let mut has_decoder = false;
    let mut has_joiner = false;

    for rel in rel_paths {
        if rel == VOICE_WORKER_REL_PATH {
            has_worker = true;
        } else if rel == VOICE_VAD_REL_PATH {
            has_vad = true;
        } else if rel == VOICE_TOKENS_REL_PATH {
            has_tokens = true;
        } else if let Some(name) = rel.strip_prefix("model/")
            && !name.contains('/')
            && name.ends_with(".onnx")
        {
            if name.starts_with("encoder") {
                has_encoder = true;
            } else if name.starts_with("decoder") {
                has_decoder = true;
            } else if name.starts_with("joiner") {
                has_joiner = true;
            }
        }
    }

    if !has_worker {
        return Err("语音包缺少核心识别程序 cst-stt.exe。".into());
    }
    if !has_vad {
        return Err("语音包缺少静音检测模型 vad/silero_vad.onnx。".into());
    }
    if !has_tokens {
        return Err("语音包缺少词表文件 model/tokens.txt。".into());
    }
    if !has_encoder || !has_decoder || !has_joiner {
        return Err("语音包缺少完整的离线识别模型（encoder/decoder/joiner .onnx）。".into());
    }
    Ok(())
}

/// Validates metadata fields and archive limits shared by packager and client verifier.
pub fn validate_voice_manifest_fields(info: &VoicePackageManifest) -> Result<(), String> {
    if info.schema_version != 1
        || info.platform != "windows-x86_64"
        || info.model_id.trim().is_empty()
        || info.model_id.len() > 128
        || info.model_name.trim().is_empty()
        || info.model_name.len() > 128
        || info.release_notes.len() > 16 * 1024
        || info.sha256_sums.len() > 2 * 1024 * 1024
        || info.archive.size == 0
        || info.archive.size > MAX_VOICE_ARCHIVE_BYTES
        || info.archive.unpacked_size == 0
        || info.archive.unpacked_size > MAX_VOICE_UNPACKED_BYTES
        || !is_lower_sha256_hex(&info.archive.sha256)
    {
        return Err("语音包清单不受支持或超过资源限制。".into());
    }
    version(&info.version)?;
    chrono::DateTime::parse_from_rfc3339(&info.built_at).map_err(|_| "语音包构建时间无效。")?;
    validate_release_url(&info.archive.url)?;
    Ok(())
}

pub fn parse_voice_sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut sums = BTreeMap::new();
    let mut names = BTreeSet::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (hash, path) = line.split_once("  ").ok_or("语音包校验清单格式无效。")?;
        if !is_lower_sha256_hex(hash) {
            return Err("语音包校验清单摘要格式无效。".into());
        }
        validate_voice_rel_path(path)?;
        if !names.insert(path.to_ascii_lowercase())
            || sums.insert(path.to_owned(), hash.to_owned()).is_some()
        {
            return Err("语音包校验清单存在重复或大小写冲突。".into());
        }
        if sums.len() > MAX_VOICE_FILES {
            return Err("语音包文件数量超出限制。".into());
        }
    }
    for path in sums.keys() {
        let mut prefix = String::new();
        let parts: Vec<_> = path.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            if names.contains(&prefix.to_ascii_lowercase()) {
                return Err("语音包清单存在文件与目录同名冲突。".into());
            }
        }
    }
    validate_required_voice_entries(sums.keys().map(String::as_str))?;
    Ok(sums)
}

/// Verifies a double-signed voice-pack manifest envelope with domain separation.
pub fn verify_voice_manifest(
    key: &ReleaseKey,
    envelope: &[u8],
) -> Result<VerifiedVoiceRelease, String> {
    if envelope.len() > MAX_MANIFEST_BYTES {
        return Err("语音包清单超过大小限制。".into());
    }
    let signed: SignedManifest =
        serde_json::from_slice(envelope).map_err(|_| "语音包清单格式无效。")?;
    key.verify_domain_signature(
        VOICE_MANIFEST_DOMAIN,
        signed.payload.as_bytes(),
        &signed.signature,
    )?;
    let info: VoicePackageManifest =
        serde_json::from_str(&signed.payload).map_err(|_| "语音包清单字段无效。")?;
    validate_voice_manifest_fields(&info)?;
    key.verify_domain_signature(
        VOICE_SUMS_DOMAIN,
        info.sha256_sums.as_bytes(),
        &info.sha256_signature,
    )?;
    let sums = parse_voice_sums(&info.sha256_sums)?;
    Ok(VerifiedVoiceRelease {
        info,
        sums,
        envelope: envelope.to_vec(),
    })
}

fn sha256_reader_bounded(
    file: &mut File,
    max_bytes: u64,
    cancel: Option<&CancellationToken>,
) -> Result<(String, u64), String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err("语音包校验已取消。".into());
        }
        let n = file.read(&mut buf).map_err(|_| "读取语音包文件失败。")?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .filter(|v| *v <= max_bytes)
            .ok_or("语音包文件校验超出体积上限。")?;
        hasher.update(&buf[..n]);
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

fn collect_relative_files_bounded(
    base: &Path,
    current: &Path,
    depth: usize,
    allowed_dirs: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    if depth > MAX_VOICE_DIR_DEPTH {
        return Err("语音包目录层级超出安全上限。".into());
    }
    let entries = fs::read_dir(current).map_err(|_| "无法遍历语音包目录。")?;
    for entry in entries {
        let entry = entry.map_err(|_| "无法读取语音包目录项。")?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|_| "无法读取语音包条目属性。")?;
        if is_reparse_or_symlink(&meta) {
            return Err("语音包目录禁止包含符号链接或重解析点。".into());
        }
        let rel = path
            .strip_prefix(base)
            .map_err(|_| "语音包路径越界。")?
            .to_string_lossy()
            .replace('\\', "/");
        if meta.file_type().is_dir() {
            if !allowed_dirs.contains(&rel) {
                return Err("语音包目录包含未登记子目录。".into());
            }
            collect_relative_files_bounded(base, &path, depth + 1, allowed_dirs, out)?;
        } else if meta.file_type().is_file() {
            if out.len() > MAX_VOICE_FILES {
                return Err("语音包文件数量超出安全上限。".into());
            }
            out.insert(rel);
        } else {
            return Err("语音包目录包含非法文件类型。".into());
        }
    }
    Ok(())
}

fn expected_subdirs(sums: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    for rel in sums.keys() {
        let mut prefix = String::new();
        let parts: Vec<_> = rel.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            dirs.insert(prefix.clone());
        }
    }
    dirs
}

/// Verifies an installed voice-pack directory (`data/voice/current/`) against the trusted Ed25519
/// key while pinning directory and file handles (preventing delete/rename/write races across the
/// check-to-launch window).
pub fn verify_installed_voice_dir_pinned(
    key: &ReleaseKey,
    current_dir: &Path,
) -> Result<VerifiedPinnedVoicePack, String> {
    let root_meta =
        fs::symlink_metadata(current_dir).map_err(|_| "未找到已安装的离线语音包目录。")?;
    if is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
        return Err("语音包目录包含非法链接或重解析点。".into());
    }
    let (root_handle, root_id) = pin_directory_handle(current_dir)?;

    let manifest_path = current_dir.join(VOICE_SIGNED_MANIFEST_FILE);
    let Some((mut manifest_file, _manifest_id, manifest_len)) = try_open_read_in_pinned_dir(
        &root_handle,
        &manifest_path,
        OsStr::new(VOICE_SIGNED_MANIFEST_FILE),
    )?
    else {
        return Err("未找到已安装的语音包签名清单。".into());
    };
    if manifest_len == 0 || manifest_len > MAX_MANIFEST_BYTES as u64 {
        return Err("语音包签名清单体积无效或超出上限。".into());
    }
    let mut envelope = Vec::with_capacity(manifest_len as usize);
    (&mut manifest_file)
        .take((MAX_MANIFEST_BYTES as u64).saturating_add(1))
        .read_to_end(&mut envelope)
        .map_err(|_| "读取语音包签名清单失败。")?;
    if envelope.is_empty() || envelope.len() > MAX_MANIFEST_BYTES {
        return Err("语音包签名清单超过大小限制。".into());
    }

    let verified = verify_voice_manifest(key, &envelope)?;
    let (total_bytes, worker_identity, pinned_dirs, pinned_files) =
        verify_voice_tree_pinned(current_dir, root_handle, &verified.sums, None)?;

    if total_bytes != verified.info.archive.unpacked_size {
        return Err("语音包目录总体积与清单声明不一致。".into());
    }
    let current_id = FileIdentity::from_path(current_dir)?;
    if current_id != root_id {
        return Err("校验期间语音包目录真实身份发生变化。".into());
    }

    let worker_exe = current_dir.join(VOICE_WORKER_REL_PATH);
    Ok(VerifiedPinnedVoicePack {
        installed: VerifiedInstalledVoicePack {
            info: verified.info,
            root_dir: current_dir.to_path_buf(),
            worker_exe,
            total_bytes,
        },
        worker_identity,
        _pinned_dirs: pinned_dirs,
        _pinned_files: pinned_files,
    })
}

/// Verifies an installed voice-pack directory (`data/voice/current/`) against the trusted Ed25519 key.
pub fn verify_installed_voice_dir(
    key: &ReleaseKey,
    current_dir: &Path,
) -> Result<VerifiedInstalledVoicePack, String> {
    Ok(verify_installed_voice_dir_pinned(key, current_dir)?.installed)
}

fn verify_voice_tree_pinned(
    dir: &Path,
    root_handle: File,
    sums: &BTreeMap<String, String>,
    cancel: Option<&CancellationToken>,
) -> Result<(u64, FileIdentity, Vec<File>, Vec<File>), String> {
    let allowed_dirs = expected_subdirs(sums);
    let mut disk_files = BTreeSet::new();
    collect_relative_files_bounded(dir, dir, 0, &allowed_dirs, &mut disk_files)?;
    disk_files.remove(VOICE_SIGNED_MANIFEST_FILE);

    if disk_files.len() != sums.len() {
        return Err("语音包文件清单与磁盘内容不一致。".into());
    }

    let mut dir_handles: BTreeMap<String, File> = BTreeMap::new();
    dir_handles.insert(String::new(), root_handle);
    for subdir in &allowed_dirs {
        let full_sub = dir.join(subdir);
        let sub_meta = fs::symlink_metadata(&full_sub).map_err(|_| "缺少语音包必需子目录。")?;
        if is_reparse_or_symlink(&sub_meta) || !sub_meta.is_dir() {
            return Err("语音包子目录包含非法链接或重解析点。".into());
        }
        let (h, _) = pin_directory_handle(&full_sub)?;
        dir_handles.insert(subdir.clone(), h);
    }

    let mut total_bytes = 0u64;
    let mut worker_identity: Option<FileIdentity> = None;
    let mut pinned_files = Vec::with_capacity(sums.len());

    for (rel, expected_hash) in sums {
        if !disk_files.contains(rel) {
            return Err("语音包缺少必要文件，请重新下载安装。".into());
        }
        let (parent_rel, file_name) = match rel.rsplit_once('/') {
            Some((p, n)) => (p, n),
            None => ("", rel.as_str()),
        };
        let parent_handle = dir_handles
            .get(parent_rel)
            .ok_or("语音包父目录锁定句柄缺失。")?;
        let full = dir.join(rel);
        let Some((mut file, file_id, file_len)) =
            try_open_read_in_pinned_dir(parent_handle, &full, OsStr::new(file_name))?
        else {
            return Err("语音包缺少必要文件，请重新下载安装。".into());
        };
        if file_len > MAX_VOICE_UNPACKED_BYTES {
            return Err("语音包单文件体积超出限制。".into());
        }
        let (actual, size) = sha256_reader_bounded(&mut file, MAX_VOICE_UNPACKED_BYTES, cancel)?;
        if actual != *expected_hash || size != file_len {
            return Err("语音包文件安全校验未通过，请重新下载安装。".into());
        }
        total_bytes = total_bytes
            .checked_add(size)
            .filter(|v| *v <= MAX_VOICE_UNPACKED_BYTES)
            .ok_or("语音包体积超出上限。")?;
        if rel == VOICE_WORKER_REL_PATH {
            worker_identity = Some(file_id);
        }
        pinned_files.push(file);
    }

    let worker_id = worker_identity.ok_or("语音包缺少核心识别程序 cst-stt.exe。")?;
    let pinned_dirs: Vec<File> = dir_handles.into_values().collect();
    Ok((total_bytes, worker_id, pinned_dirs, pinned_files))
}

/// Verifies every listed file in `dir` matches `sums` and no unlisted files exist.
pub fn verify_voice_tree(
    dir: &Path,
    sums: &BTreeMap<String, String>,
    cancel: Option<&CancellationToken>,
) -> Result<u64, String> {
    let (root_handle, _) = pin_directory_handle(dir)?;
    let (total_bytes, _, _, _) = verify_voice_tree_pinned(dir, root_handle, sums, cancel)?;
    Ok(total_bytes)
}

/// Safely extracts a verified zip archive into `dest_dir`, writes `manifest.signed.json`,
/// and verifies every extracted file's SHA-256 against `release.sums`.
pub fn extract_and_verify_voice_archive(
    zip_path: &Path,
    dest_dir: &Path,
    release: &VerifiedVoiceRelease,
    cancel: &CancellationToken,
) -> Result<u64, String> {
    if dest_dir.exists() {
        fs::remove_dir_all(dest_dir).map_err(|_| "无法清理旧语音包暂存目录。")?;
    }
    fs::create_dir_all(dest_dir).map_err(|_| "无法创建语音包解包目录。")?;

    let file = File::open(zip_path).map_err(|_| "无法打开已下载的语音包归档。")?;
    let mut archive = ZipArchive::new(file).map_err(|_| "语音包归档格式损坏。")?;
    if archive.len() > MAX_VOICE_FILES * 2 {
        return Err("语音包归档条目数量超出上限。".into());
    }

    let mut total_unpacked = 0u64;
    let mut buf = [0u8; 64 * 1024];
    for idx in 0..archive.len() {
        if cancel.is_cancelled() {
            return Err("语音包解包已取消。".into());
        }
        let mut entry = archive
            .by_index(idx)
            .map_err(|_| "读取语音包归档条目失败。")?;
        let raw_name = entry.name().replace('\\', "/");
        if entry.is_dir() || raw_name.ends_with('/') {
            continue;
        }
        if entry.is_symlink() {
            return Err("语音包归档禁止包含符号链接。".into());
        }
        validate_voice_rel_path(&raw_name)?;
        if !release.sums.contains_key(&raw_name) {
            return Err("语音包归档包含未登记文件，已拒绝安装。".into());
        }
        let target = dest_dir.join(&raw_name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| "创建语音包子目录失败。")?;
        }
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|_| "写入语音包解包文件失败或存在重复条目。")?;
        loop {
            if cancel.is_cancelled() {
                return Err("语音包解包已取消。".into());
            }
            let n = entry
                .read(&mut buf)
                .map_err(|_| "解压语音包文件内容失败。")?;
            if n == 0 {
                break;
            }
            total_unpacked = total_unpacked
                .checked_add(n as u64)
                .filter(|v| {
                    *v <= release.info.archive.unpacked_size && *v <= MAX_VOICE_UNPACKED_BYTES
                })
                .ok_or("语音包解包体积超出清单声明上限。")?;
            out.write_all(&buf[..n])
                .map_err(|_| "写入语音包解包文件失败，请检查磁盘空间。")?;
        }
        out.sync_all().map_err(|_| "落盘语音包文件失败。")?;
    }

    let manifest_dest = dest_dir.join(VOICE_SIGNED_MANIFEST_FILE);
    fs::write(&manifest_dest, release.envelope()).map_err(|_| "写入语音包签名清单失败。")?;

    let verified_bytes = verify_voice_tree(dest_dir, &release.sums, Some(cancel))?;
    if verified_bytes != release.info.archive.unpacked_size {
        return Err("语音包解包总体积与清单声明不一致。".into());
    }
    Ok(verified_bytes)
}

/// Helper for tests and `xtask`: signs payload/sums with an Ed25519 signing key using domain separation.
pub fn sign_voice_domain(
    signing_key: &ed25519_dalek::SigningKey,
    domain: &[u8],
    data: &[u8],
) -> String {
    use ed25519_dalek::Signer;
    let mut msg = Vec::with_capacity(domain.len() + data.len());
    msg.extend_from_slice(domain);
    msg.extend_from_slice(data);
    let sig = signing_key.sign(&msg);
    STANDARD.encode(sig.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use zip::write::SimpleFileOptions;

    fn sample_signing_key() -> (SigningKey, ReleaseKey) {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let rk = ReleaseKey::from_bytes(&sk.verifying_key().to_bytes()).unwrap();
        (sk, rk)
    }

    fn build_signed_voice_zip(
        sk: &SigningKey,
        dir: &Path,
        files: &[(&str, &[u8])],
    ) -> (PathBuf, Vec<u8>) {
        let zip_path = dir.join("voice.zip");
        let mut sums_lines = Vec::new();
        let mut unpacked_size = 0u64;
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            for (rel, content) in files {
                zw.start_file(*rel, opts).unwrap();
                zw.write_all(content).unwrap();
                let h = format!("{:x}", Sha256::digest(content));
                sums_lines.push(format!("{h}  {rel}"));
                unpacked_size += content.len() as u64;
            }
            zw.finish().unwrap();
        }
        let zip_bytes = fs::read(&zip_path).unwrap();
        let zip_sha = format!("{:x}", Sha256::digest(&zip_bytes));
        let sha256_sums = sums_lines.join("\n") + "\n";
        let sha256_signature = sign_voice_domain(sk, VOICE_SUMS_DOMAIN, sha256_sums.as_bytes());
        let manifest = VoicePackageManifest {
            schema_version: 1,
            platform: "windows-x86_64".into(),
            version: "1.0.0".into(),
            built_at: "2026-12-19T00:00:00Z".into(),
            model_id: "x-asr-zh-en-int8".into(),
            model_name: "X-ASR 中英离线语音模型".into(),
            release_notes: "初始离线语音包".into(),
            archive: Archive {
                url: "https://www.cstoa.top/api/agent/releases/voice/1.0.0/voice.zip".into(),
                size: zip_bytes.len() as u64,
                unpacked_size,
                sha256: zip_sha,
            },
            sha256_sums,
            sha256_signature,
        };
        let payload = serde_json::to_string(&manifest).unwrap();
        let signature = sign_voice_domain(sk, VOICE_MANIFEST_DOMAIN, payload.as_bytes());
        let envelope = serde_json::to_vec(&SignedManifest { payload, signature }).unwrap();
        (zip_path, envelope)
    }

    #[test]
    fn voice_manifest_url_derives_from_update_origin_or_official() {
        assert_eq!(
            resolve_compiled_voice_manifest_url_from_opt(None, None, None)
                .unwrap()
                .as_str(),
            OFFICIAL_VOICE_MANIFEST_URL
        );
        assert_eq!(
            resolve_compiled_voice_manifest_url_from_opt(
                None,
                Some("https://example.com/api/agent/releases/beta"),
                None,
            )
            .unwrap()
            .as_str(),
            "https://example.com/api/agent/releases/voice/latest"
        );
        assert!(
            resolve_compiled_voice_manifest_url_from_opt(
                None,
                Some("https://example.com/custom.json"),
                None,
            )
            .is_err()
        );
        assert!(
            resolve_compiled_voice_manifest_url_from_opt(Some("disabled"), None, None).is_err()
        );
    }

    #[test]
    fn voice_manifest_extract_verify_and_tamper_detection() {
        let tmp = std::env::temp_dir().join(format!("cst-voice-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let (sk, rk) = sample_signing_key();
        let (zip_path, envelope) = build_signed_voice_zip(
            &sk,
            &tmp,
            &[
                ("cst-stt.exe", b"MZ-fake-worker"),
                ("model/encoder.int8.onnx", b"enc"),
                ("model/decoder.onnx", b"dec"),
                ("model/joiner.int8.onnx", b"joi"),
                ("model/tokens.txt", b"<blk> 0\n"),
                ("vad/silero_vad.onnx", b"onnx-vad"),
            ],
        );

        let verified = verify_voice_manifest(&rk, &envelope).unwrap();
        assert_eq!(verified.info().version, "1.0.0");

        let dest = tmp.join("current");
        let bytes = extract_and_verify_voice_archive(
            &zip_path,
            &dest,
            &verified,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(bytes, verified.info().archive.unpacked_size);

        let installed = verify_installed_voice_dir(&rk, &dest).unwrap();
        assert_eq!(installed.worker_exe, dest.join("cst-stt.exe"));

        // Tamper with cst-stt.exe -> verification MUST fail.
        fs::write(dest.join("cst-stt.exe"), b"MZ-tampered").unwrap();
        assert!(verify_installed_voice_dir(&rk, &dest).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn voice_manifest_rejects_incomplete_package_and_windows_reserved_paths() {
        let (sk, rk) = sample_signing_key();
        let tmp = std::env::temp_dir().join(format!("cst-voice-inc-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let (_, incomplete_env) = build_signed_voice_zip(
            &sk,
            &tmp,
            &[("cst-stt.exe", b"bin"), ("vad/silero_vad.onnx", b"vad")],
        );
        assert!(verify_voice_manifest(&rk, &incomplete_env).is_err());

        assert!(validate_voice_rel_path("model/A.onnx.").is_err());
        assert!(validate_voice_rel_path("model/CON.onnx").is_err());
        assert!(validate_voice_rel_path("model/aux ").is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn voice_manifest_rejects_main_release_domain_replay() {
        let (sk, rk) = sample_signing_key();
        let tmp = std::env::temp_dir().join(format!("cst-voice-dom-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let (_, envelope) = build_signed_voice_zip(
            &sk,
            &tmp,
            &[
                ("cst-stt.exe", b"bin"),
                ("model/encoder.int8.onnx", b"enc"),
                ("model/decoder.onnx", b"dec"),
                ("model/joiner.int8.onnx", b"joi"),
                ("model/tokens.txt", b"<blk> 0\n"),
                ("vad/silero_vad.onnx", b"vad"),
            ],
        );
        verify_voice_manifest(&rk, &envelope).unwrap();
        assert_eq!(
            rk.verify(&envelope).err().as_deref(),
            Some("升级签名验证失败。")
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
