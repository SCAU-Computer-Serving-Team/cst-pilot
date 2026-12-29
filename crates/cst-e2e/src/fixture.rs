//! Fast isolated portable kit fixture backed by a process-wide in-memory asset cache.
//!
//! `cst-os::Storage` intentionally rejects hard-linked files (`nlink > 1`) as a security boundary.
//! To stay fast while strictly preserving that production check:
//! - Small text assets (~80 KB: `VERSION`, `app/prompts/`, 11 `app/skills/`, `app/defaults/`) are
//!   loaded once per process into a `OnceLock` RAM cache and materialized with `nlink == 1` in < 2ms.
//! - Large bundled fonts (19.7 MB under `assets/fonts/`) are omitted by default for L1 headless tests
//!   (saving ~20 MB per test) and materialized on demand via [`KitFixture::with_bundled_fonts`]
//!   for `--health-check` or explicit font-loading scenarios.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::Local;
use serde_json::{Value, json};
use uuid::Uuid;

pub const REQUIRED_FONT_FILES: &[&str] = &[
    "SourceHanSansCN-VF.otf",
    "LICENSE.txt",
    "JetBrainsMonoNLNerdFontMono-Regular.ttf",
    "JetBrainsMonoNLNerdFontMono-Medium.ttf",
    "JetBrainsMono-Regular.ttf",
    "JetBrainsMono-Medium.ttf",
    "JetBrainsMono-OFL.txt",
];

pub const DEFAULT_MOCK_API_KEY: &str = "cst-e2e-mock-deepseek-key-00000000";

/// Host inputs forbidden in offline E2E, including mixed-case Windows names.
pub fn is_host_credential(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    matches!(
        name.as_str(),
        "HF_TOKEN"
            | "COPILOT_GITHUB_TOKEN"
            | "GH_TOKEN"
            | "GITHUB_TOKEN"
            | "CST_PILOT_DATA_DIR"
            | "CST_PILOT_ROOT"
            | "CST_E2E_LIVE_DS_CONSENT"
            | "CST_E2E_LIVE_DS_SESSION_TOKEN"
            | "CST_E2E_LIVE_DS_CONSENT_FILE"
    ) || [
        "_API_KEY",
        "_AUTH_TOKEN",
        "_OAUTH_TOKEN",
        "_API_TOKEN",
        "_BEARER_TOKEN",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
}

/// Resolves the repository root from `CARGO_MANIFEST_DIR` (`<repo>/crates/cst-e2e`).
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/cst-e2e must live two levels below repository root")
        .to_path_buf()
}

/// Resolves the built React 19 SPA static output directory (`src/web/frontend/build/client`) if present.
pub fn repo_web_static_dir() -> Option<PathBuf> {
    let dir = repo_root().join("src/web/frontend/build/client");
    dir.join("index.html").is_file().then_some(dir)
}

/// Base directory for ephemeral E2E working kits.
///
/// Honors `CST_E2E_TMP_ROOT`; otherwise prefers `E:\tmp\<YYYY-MM-DD>\cst-e2e` when `E:\tmp` exists,
/// falling back to the OS temporary directory.
pub fn e2e_work_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("CST_E2E_TMP_ROOT") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    let preferred = PathBuf::from(r"E:\tmp");
    if preferred.is_dir() {
        return preferred.join(today).join("cst-e2e");
    }
    std::env::temp_dir().join("cst-e2e").join(today)
}

struct CachedFile {
    rel_path: PathBuf,
    bytes: Vec<u8>,
}

static SHARED_TEXT_ASSETS: OnceLock<Result<Vec<CachedFile>, String>> = OnceLock::new();
static SHARED_FONT_ASSETS: OnceLock<Result<Vec<CachedFile>, String>> = OnceLock::new();
static SHARED_PWSH_ASSETS: OnceLock<Result<Vec<CachedFile>, String>> = OnceLock::new();

fn read_asset(src: &Path, rel_path: impl Into<PathBuf>) -> Result<CachedFile, String> {
    let bytes = fs::read(src).map_err(|e| format!("无法读取测试资产 {}: {e}", src.display()))?;
    Ok(CachedFile {
        rel_path: rel_path.into(),
        bytes,
    })
}

fn load_shared_text_assets() -> Result<Vec<CachedFile>, String> {
    let repo = repo_root();
    let mut files = Vec::new();

    files.push(CachedFile {
        rel_path: PathBuf::from("VERSION"),
        bytes: format!("cst-pilot v{}\n", env!("CARGO_PKG_VERSION")).into_bytes(),
    });

    files.push(read_asset(
        &repo.join("app/prompts/AGENTS.md"),
        "app/prompts/AGENTS.md",
    )?);
    files.push(read_asset(
        &repo.join("app/tools/pwsh-bootstrap.ps1"),
        "app/tools/pwsh-bootstrap.ps1",
    )?);

    for skill in cst_os::REQUIRED_SKILL_NAMES {
        let rel = format!("app/skills/{skill}/SKILL.md");
        files.push(read_asset(&repo.join(&rel), rel)?);
    }

    let defaults_src = repo.join("app/defaults");
    if defaults_src.is_dir() {
        for entry in
            fs::read_dir(&defaults_src).map_err(|e| format!("无法读取 app/defaults: {e}"))?
        {
            let entry = entry.map_err(|e| format!("读取 app/defaults 目录项失败: {e}"))?;
            let path = entry.path();
            if path.is_file() {
                let rel = PathBuf::from("app/defaults").join(entry.file_name());
                files.push(read_asset(&path, rel)?);
            }
        }
    }

    Ok(files)
}

fn load_shared_pwsh_assets() -> Result<Vec<CachedFile>, String> {
    let pwsh_src = repo_root().join("app/tools/pwsh");
    if !pwsh_src.join("cst-pwsh.exe").is_file() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut stack = vec![pwsh_src.clone()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)
            .map_err(|e| format!("无法读取内置 PowerShell 运行时目录 {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| format!("读取内置 PowerShell 运行时目录项失败: {e}"))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("读取运行时元数据失败 {}: {e}", path.display()))?;
            if cst_os::is_reparse_or_symlink(&meta) {
                return Err(format!(
                    "内置 PowerShell 运行时包含非法链接: {}",
                    path.display()
                ));
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let sub = path
                    .strip_prefix(&pwsh_src)
                    .map_err(|_| "计算运行时相对路径失败".to_owned())?;
                files.push(read_asset(
                    &path,
                    PathBuf::from("app/tools/pwsh").join(sub),
                )?);
            }
        }
    }
    Ok(files)
}

fn load_shared_font_assets() -> Result<Vec<CachedFile>, String> {
    let fonts_src = repo_root().join("assets/fonts");
    let mut files = Vec::with_capacity(REQUIRED_FONT_FILES.len());
    for font in REQUIRED_FONT_FILES {
        let src = fonts_src.join(font);
        if !src.is_file() {
            return Err(format!(
                "缺少共享字体文件 {}，请先运行 `node src/web/frontend/scripts/prepare-fonts.mjs`。",
                src.display()
            ));
        }
        files.push(read_asset(&src, PathBuf::from("app/fonts").join(font))?);
    }
    Ok(files)
}

fn materialize_cached_files(root: &Path, files: &[CachedFile]) -> Result<(), String> {
    for file in files {
        let dst = root.join(&file.rel_path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建目标目录 {}: {e}", parent.display()))?;
        }
        fs::write(&dst, &file.bytes)
            .map_err(|e| format!("无法写入测试资产 {}: {e}", dst.display()))?;
    }
    Ok(())
}

fn sanitize_case_slug(case_name: &str) -> String {
    let slug: String = case_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(36)
        .collect();
    if slug.is_empty() {
        "case".to_owned()
    } else {
        slug
    }
}

/// Isolated per-test CST Pilot kit directory with RAM-cached read-only `app/` assets (`nlink == 1`).
pub struct KitFixture {
    root: PathBuf,
    keep_on_drop: bool,
}

impl KitFixture {
    /// Creates a fast isolated kit without copying 19.7 MB fonts (ideal for L1 headless E2E).
    pub fn new(case_name: &str) -> Result<Self, String> {
        Self::create_inner(case_name, false)
    }

    /// Creates an isolated kit including bundled fonts under `app/fonts/` (for `--health-check` & L2).
    pub fn with_bundled_fonts(case_name: &str) -> Result<Self, String> {
        Self::create_inner(case_name, true)
    }

    fn create_inner(case_name: &str, include_fonts: bool) -> Result<Self, String> {
        let text_assets = SHARED_TEXT_ASSETS
            .get_or_init(load_shared_text_assets)
            .as_ref()
            .map_err(Clone::clone)?;

        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let dir_name = format!("kit-{}-{short_id}", sanitize_case_slug(case_name));
        let raw_root = e2e_work_root().join("kits").join(dir_name);
        let keep_on_drop = std::env::var("CST_E2E_KEEP_TMP").is_ok_and(|v| v == "1");

        // Guard ensures partial kit directories are cleaned up if any asset copy fails.
        struct PartialDirGuard {
            path: PathBuf,
            armed: bool,
        }
        impl Drop for PartialDirGuard {
            fn drop(&mut self) {
                if self.armed {
                    let _ = fs::remove_dir_all(&self.path);
                }
            }
        }
        let mut guard = PartialDirGuard {
            path: raw_root.clone(),
            armed: !keep_on_drop,
        };

        for sub in [
            "app/fonts",
            "data/config",
            "data/sessions",
            "data/exports",
            "data/logs",
            "artifacts",
            ".state",
        ] {
            fs::create_dir_all(raw_root.join(sub))
                .map_err(|e| format!("无法初始化测试工具包目录 {sub}: {e}"))?;
        }

        materialize_cached_files(&raw_root, text_assets)?;
        let pwsh_assets = SHARED_PWSH_ASSETS
            .get_or_init(load_shared_pwsh_assets)
            .as_ref()
            .map_err(Clone::clone)?;
        if !pwsh_assets.is_empty() {
            materialize_cached_files(&raw_root, pwsh_assets)?;
        }
        if include_fonts {
            let font_assets = SHARED_FONT_ASSETS
                .get_or_init(load_shared_font_assets)
                .as_ref()
                .map_err(Clone::clone)?;
            materialize_cached_files(&raw_root, font_assets)?;
        }

        let canonical = raw_root
            .canonicalize()
            .map_err(|e| format!("无法规范化测试工具包路径 {}: {e}", raw_root.display()))?;
        let root = cst_os::strip_windows_verbatim_prefix(&canonical);
        guard.armed = false;

        Ok(Self { root, keep_on_drop })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config_dir(&self) -> PathBuf {
        self.root.join("data/config")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("data/sessions")
    }

    /// Recursively lists all persisted `.jsonl` session files under `data/sessions/`.
    pub fn session_jsonl_files(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![self.sessions_dir()];
        while let Some(dir) = stack.pop() {
            let entries = fs::read_dir(&dir).expect("enumerate isolated sessions");
            for entry in entries {
                let path = entry.expect("read isolated session entry").path();
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => panic!("inspect isolated session entry: {err:?}"),
                };
                assert!(
                    !cst_os::is_reparse_or_symlink(&meta),
                    "unexpected session link"
                );
                if meta.is_dir() {
                    stack.push(path);
                } else if path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                    out.push(path);
                }
            }
        }
        out
    }

    pub fn exports_dir(&self) -> PathBuf {
        self.root.join("data/exports")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("data/logs")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.join(".state")
    }

    pub fn artifacts_dir(&self) -> PathBuf {
        self.root.join("artifacts")
    }

    pub fn write_config_json(&self, file_name: &str, value: &Value) -> Result<PathBuf, String> {
        let target = self.config_dir().join(file_name);
        let bytes = serde_json::to_vec_pretty(value)
            .map_err(|e| format!("序列化 {file_name} 失败: {e}"))?;
        fs::write(&target, bytes).map_err(|e| format!("写入 {} 失败: {e}", target.display()))?;
        Ok(target)
    }

    /// Configures the built-in `deepseek` provider to point to the local OpenAI-SSE mock server.
    /// Uses CST Pilot's native loopback endpoint override with zero production code changes.
    pub fn configure_mock_deepseek(&self, mock_base_url: &str) -> Result<(), String> {
        self.write_config_json(
            "auth.json",
            &json!({
                "deepseek": {
                    "type": "api_key",
                    "key": DEFAULT_MOCK_API_KEY
                }
            }),
        )?;
        self.write_config_json(
            "models.json",
            &json!({
                "providers": {
                    "deepseek": {
                        "baseUrl": mock_base_url.trim_end_matches('/')
                    }
                }
            }),
        )?;
        Ok(())
    }

    /// Points `deepseek` at the local RAM-only [`crate::live_ds_gate::LiveDsEnforcingProxy`]
    /// using a non-secret placeholder key so the real `DEEPSEEK_API_KEY` is never written to disk.
    pub fn configure_live_proxy_deepseek(&self, proxy_base_url: &str) -> Result<(), String> {
        self.write_config_json(
            "auth.json",
            &json!({
                "deepseek": {
                    "type": "api_key",
                    "key": "cst-e2e-live-proxy-ram-only"
                }
            }),
        )?;
        self.write_config_json(
            "models.json",
            &json!({
                "providers": {
                    "deepseek": {
                        "baseUrl": proxy_base_url.trim_end_matches('/')
                    }
                }
            }),
        )?;
        Ok(())
    }
}

impl Drop for KitFixture {
    fn drop(&mut self) {
        if !self.keep_on_drop {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "enumerate isolated sessions")]
    fn inaccessible_journal_is_not_an_empty_session_set() {
        let fixture = KitFixture::new("missing-sessions").unwrap();
        fs::remove_dir(fixture.sessions_dir()).unwrap();
        fixture.session_jsonl_files();
    }

    #[test]
    fn kit_fixture_materializes_assets_and_isolates_writable_zones() {
        let f1 = KitFixture::new("fixture-a").expect("first fixture");
        let f2 = KitFixture::with_bundled_fonts("fixture-b").expect("font fixture");

        assert_ne!(f1.root(), f2.root());
        assert!(f1.root().join("VERSION").is_file());
        assert!(f1.root().join("app/prompts/AGENTS.md").is_file());
        assert!(!f1.root().join("app/fonts/SourceHanSansCN-VF.otf").exists());
        assert!(f2.root().join("app/fonts/SourceHanSansCN-VF.otf").is_file());

        f1.configure_mock_deepseek("http://127.0.0.1:41234")
            .expect("configure mock deepseek");
        assert!(f1.config_dir().join("auth.json").is_file());
        assert!(!f2.config_dir().join("auth.json").exists());
    }
}
