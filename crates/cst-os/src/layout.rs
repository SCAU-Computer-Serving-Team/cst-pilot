use std::path::{Path, PathBuf};

/// Canonical relative path of the bundled system prompt under `app/prompts/`.
pub const SYSTEM_PROMPT_REL_PATH: &str = "app/prompts/AGENTS.md";

/// Legacy relative path kept temporarily for two-stage in-place updater migration (ADR-055).
pub const LEGACY_SYSTEM_PROMPT_REL_PATH: &str = "app/prompts/APPEND_SYSTEM.md";

/// Single source of truth for all bundled CST Pilot skills under `app/skills/<name>/SKILL.md`.
pub const REQUIRED_SKILL_NAMES: &[&str] = &[
    "disk",
    "ls",
    "files",
    "sys",
    "startup",
    "eventlog",
    "driver",
    "runbook",
    "bitlocker",
    "web-search",
    "codemode",
    "pwsh",
];

/// Canonical four-zone path layout of a portable CST Pilot kit directory:
/// - `app/`: read-only program binaries, prompts, skills, fonts, telemetry assets, defaults, tools
/// - `data/` (overridable via `CST_PILOT_DATA_DIR`): persistent user data
/// - `artifacts/`: user-facing deliverables
/// - `.state/`: ephemeral runtime state, locks, update staging, and temp files
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitLayout {
    root: PathBuf,
    data_dir: PathBuf,
}

impl KitLayout {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let canonical = root
            .as_ref()
            .canonicalize()
            .map_err(|_| "工具包目录无法读取。".to_owned())?;
        if !canonical.is_dir() {
            return Err("工具包根路径必须是目录。".to_owned());
        }
        let data_dir = resolve_data_dir(&canonical);
        Ok(Self {
            root: canonical,
            data_dir,
        })
    }

    pub fn with_data_dir(
        root: impl AsRef<Path>,
        data_dir: impl Into<PathBuf>,
    ) -> Result<Self, String> {
        let canonical = root
            .as_ref()
            .canonicalize()
            .map_err(|_| "工具包目录无法读取。".to_owned())?;
        if !canonical.is_dir() {
            return Err("工具包根路径必须是目录。".to_owned());
        }
        let raw_data = data_dir.into();
        let resolved_data = if raw_data.is_absolute() {
            raw_data
        } else {
            canonical.join(raw_data)
        };
        Ok(Self {
            root: canonical,
            data_dir: resolved_data,
        })
    }

    pub fn from_unchecked(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let data_dir = resolve_data_dir(&root);
        Self { root, data_dir }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn display_root(&self) -> PathBuf {
        strip_windows_verbatim_prefix(&self.root)
    }

    /// True when running directly inside the source repository (`Cargo.toml` at root).
    pub fn is_dev_workspace(&self) -> bool {
        self.root.join("Cargo.toml").is_file()
    }

    // ---- Program read-only zone (`app/`) ----

    pub fn app_dir(&self) -> PathBuf {
        self.root.join("app")
    }

    pub fn prompts_dir(&self) -> PathBuf {
        self.app_dir().join("prompts")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.app_dir().join("skills")
    }

    pub fn defaults_dir(&self) -> PathBuf {
        self.app_dir().join("defaults")
    }

    pub fn telemetry_assets_dir(&self) -> PathBuf {
        self.app_dir().join("telemetry")
    }

    pub fn licenses_dir(&self) -> PathBuf {
        self.app_dir().join("licenses")
    }

    pub fn tools_dir(&self) -> PathBuf {
        self.app_dir().join("tools")
    }

    /// Bundled fonts live under `app/fonts/`. Inside a source checkout without copied fonts,
    /// fall back to `<repo>/assets/fonts/`.
    pub fn fonts_dir(&self) -> PathBuf {
        let app_fonts = self.app_dir().join("fonts");
        if app_fonts.is_dir() || !self.is_dev_workspace() {
            app_fonts
        } else {
            let dev_fonts = self.root.join("assets").join("fonts");
            if dev_fonts.is_dir() {
                dev_fonts
            } else {
                app_fonts
            }
        }
    }

    /// Relative path (under `root`) to the active fonts directory for `Storage::pin_directory`.
    pub fn fonts_relative_dir(&self) -> &'static Path {
        if self.app_dir().join("fonts").is_dir() || !self.is_dev_workspace() {
            Path::new("app/fonts")
        } else if self.root.join("assets").join("fonts").is_dir() {
            Path::new("assets/fonts")
        } else {
            Path::new("app/fonts")
        }
    }

    pub fn desktop_exe(&self) -> PathBuf {
        self.root.join("cst-pilot.exe")
    }

    pub fn server_exe(&self) -> PathBuf {
        self.app_dir().join("cst-server.exe")
    }

    pub fn updater_exe(&self) -> PathBuf {
        self.app_dir().join("cst-updater.exe")
    }

    // ---- Persistent user data zone (`data/`, overridable via `CST_PILOT_DATA_DIR`) ----

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn display_data_dir(&self) -> PathBuf {
        strip_windows_verbatim_prefix(&self.data_dir)
    }

    pub fn config_dir(&self) -> PathBuf {
        self.data_dir.join("config")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    pub fn inbox_dir(&self) -> PathBuf {
        self.data_dir.join("inbox")
    }

    pub fn exports_dir(&self) -> PathBuf {
        self.data_dir.join("exports")
    }

    pub fn telemetry_data_dir(&self) -> PathBuf {
        self.data_dir.join("telemetry")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn voice_dir(&self) -> PathBuf {
        self.data_dir.join("voice")
    }

    pub fn voice_current_dir(&self) -> PathBuf {
        self.voice_dir().join("current")
    }

    pub fn daily_logs_dir(&self, local_date: &str) -> PathBuf {
        self.logs_dir().join(local_date)
    }

    /// Rejects `CST_PILOT_DATA_DIR` overrides that place `data_dir` or `logs_dir` inside
    /// reserved read-only `app/`, ephemeral `.state/`, or directly on the kit root itself.
    pub fn validate_logs_data_dir(&self) -> Result<(), String> {
        let root_norm = normalize_lexical_for_compare(&strip_windows_verbatim_prefix(&self.root));
        let app_norm =
            normalize_lexical_for_compare(&strip_windows_verbatim_prefix(&self.app_dir()));
        let state_norm =
            normalize_lexical_for_compare(&strip_windows_verbatim_prefix(&self.state_dir()));
        let data_clean = strip_windows_verbatim_prefix(&self.data_dir);
        let data_norm = normalize_lexical_for_compare(&data_clean);
        let logs_norm = normalize_lexical_for_compare(&data_clean.join("logs"));

        if data_norm.is_empty() || data_norm == root_norm {
            return Err("用户数据目录不能直接指向工具包根目录。".to_owned());
        }
        for candidate in [&data_norm, &logs_norm] {
            if path_is_equal_or_descendant(candidate, &app_norm)
                || path_is_equal_or_descendant(candidate, &state_norm)
            {
                return Err("日志与用户数据目录不能位于 app/ 或 .state/ 保留区。".to_owned());
            }
        }

        if let Ok(actual_data) = self.data_dir.canonicalize() {
            let actual_norm =
                normalize_lexical_for_compare(&strip_windows_verbatim_prefix(&actual_data));
            if actual_norm == root_norm {
                return Err("用户数据目录真实路径不能指向工具包根目录。".to_owned());
            }
            for reserved in [self.app_dir(), self.state_dir()] {
                if let Ok(actual_reserved) = reserved.canonicalize() {
                    let res_norm = normalize_lexical_for_compare(&strip_windows_verbatim_prefix(
                        &actual_reserved,
                    ));
                    if path_is_equal_or_descendant(&actual_norm, &res_norm) {
                        return Err(
                            "日志与用户数据目录真实路径不能落入 app/ 或 .state/ 保留区。"
                                .to_owned(),
                        );
                    }
                }
            }
        }

        Ok(())
    }

    // ---- Ephemeral runtime zone (`.state/`) & deliverables (`artifacts/`) ----

    pub fn state_dir(&self) -> PathBuf {
        self.root.join(".state")
    }

    pub fn locks_dir(&self) -> PathBuf {
        self.state_dir().join("locks")
    }

    pub fn update_dir(&self) -> PathBuf {
        self.state_dir().join("update")
    }

    pub fn voice_staging_dir(&self) -> PathBuf {
        self.state_dir().join("voice")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.state_dir().join("tmp")
    }

    pub fn server_json_path(&self) -> PathBuf {
        self.state_dir().join("server.json")
    }

    pub fn ui_hints_path(&self) -> PathBuf {
        self.state_dir().join("ui-hints.json")
    }

    pub fn artifacts_dir(&self) -> PathBuf {
        self.root.join("artifacts")
    }

    pub fn normalized_key(&self) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(self.root.to_string_lossy().to_lowercase())
        } else {
            self.root.clone()
        }
    }
}

fn resolve_data_dir(root: &Path) -> PathBuf {
    if let Ok(explicit) = std::env::var("CST_PILOT_DATA_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            return if p.is_absolute() { p } else { root.join(p) };
        }
    }
    root.join("data")
}

fn normalize_lexical_for_compare(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        use std::path::Component;
        match comp {
            Component::Prefix(p) => {
                let s = p.as_os_str().to_string_lossy();
                parts.push(if cfg!(windows) {
                    s.to_lowercase()
                } else {
                    s.into_owned()
                });
            }
            Component::RootDir => {
                if parts.is_empty() {
                    parts.push(String::new());
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                parts.push(if cfg!(windows) {
                    s.to_lowercase()
                } else {
                    s.into_owned()
                });
            }
        }
    }
    parts.join("/")
}

fn path_is_equal_or_descendant(candidate: &str, ancestor: &str) -> bool {
    if ancestor.is_empty() {
        return false;
    }
    candidate == ancestor
        || (candidate.len() > ancestor.len()
            && candidate.starts_with(ancestor)
            && candidate.as_bytes()[ancestor.len()] == b'/')
}

pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

pub fn normalize_canonical_path_for_hash(path: &Path) -> Result<String, String> {
    let canonical = path
        .canonicalize()
        .map_err(|_| "目录无法解析真实路径。".to_owned())?;
    let cleaned = strip_windows_verbatim_prefix(&canonical);
    let raw = cleaned.to_string_lossy();
    if cfg!(windows) {
        Ok(raw.to_lowercase())
    } else {
        Ok(raw.into_owned())
    }
}

fn looks_like_kit_root(dir: &Path) -> bool {
    dir.join(SYSTEM_PROMPT_REL_PATH).is_file() || dir.join(LEGACY_SYSTEM_PROMPT_REL_PATH).is_file()
}

/// Resolve kit root strictly from `CST_PILOT_ROOT`, executable location (`<kit>` or `<kit>/app`),
/// or current working directory. Never reads `PI_CODING_AGENT_DIR` or `~/.pi/agent`.
pub fn resolve_kit_root() -> Result<PathBuf, String> {
    if let Ok(raw) = std::env::var("CST_PILOT_ROOT") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_dir() {
                return Ok(candidate);
            }
            return Err("CST_PILOT_ROOT 指向的目录不存在。".to_owned());
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        if looks_like_kit_root(exe_dir) {
            return Ok(exe_dir.to_path_buf());
        }
        if exe_dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("app"))
            && let Some(parent) = exe_dir.parent()
            && looks_like_kit_root(parent)
        {
            return Ok(parent.to_path_buf());
        }
    }
    let current = std::env::current_dir().map_err(|_| "无法读取当前工作目录".to_owned())?;
    if looks_like_kit_root(&current) {
        return Ok(current);
    }
    Err("无法定位工具包根目录（缺少 app/prompts/AGENTS.md）。".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_layout_uses_data_and_app_zones() {
        let root = std::env::temp_dir().join(format!("cst-layout-rel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("app/prompts")).unwrap();
        let layout = KitLayout::with_data_dir(&root, root.join("data")).unwrap();
        assert!(!layout.is_dev_workspace());
        assert_eq!(layout.app_dir(), layout.root().join("app"));
        assert_eq!(layout.config_dir(), layout.data_dir().join("config"));
        assert_eq!(layout.sessions_dir(), layout.data_dir().join("sessions"));
        assert_eq!(layout.inbox_dir(), layout.data_dir().join("inbox"));
        assert_eq!(layout.exports_dir(), layout.data_dir().join("exports"));
        assert_eq!(
            layout.telemetry_data_dir(),
            layout.data_dir().join("telemetry")
        );
        assert_eq!(layout.logs_dir(), layout.data_dir().join("logs"));
        assert_eq!(
            layout.daily_logs_dir("2026-12-02"),
            layout.data_dir().join("logs").join("2026-12-02")
        );
        assert!(layout.validate_logs_data_dir().is_ok());
        assert!(
            KitLayout::with_data_dir(&root, root.join("app/sub"))
                .unwrap()
                .validate_logs_data_dir()
                .is_err()
        );
        assert!(
            KitLayout::with_data_dir(&root, root.join(".state/custom"))
                .unwrap()
                .validate_logs_data_dir()
                .is_err()
        );
        assert!(
            KitLayout::with_data_dir(&root, &root)
                .unwrap()
                .validate_logs_data_dir()
                .is_err()
        );
        assert_eq!(layout.locks_dir(), layout.root().join(".state/locks"));
        assert_eq!(
            layout.server_exe(),
            layout.root().join("app/cst-server.exe")
        );
        assert_eq!(
            layout.updater_exe(),
            layout.root().join("app/cst-updater.exe")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn dev_workspace_defaults_data_dir_to_data() {
        let root = std::env::temp_dir().join(format!("cst-layout-dev-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("assets/fonts")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        let layout = KitLayout::new(&root).unwrap();
        assert!(layout.is_dev_workspace());
        if std::env::var_os("CST_PILOT_DATA_DIR").is_none() {
            assert_eq!(layout.data_dir(), layout.root().join("data"));
            assert_eq!(layout.config_dir(), layout.root().join("data/config"));
        }
        assert_eq!(layout.fonts_dir(), layout.root().join("assets/fonts"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn kit_root_detection_accepts_agents_and_legacy_prompt() {
        let root = std::env::temp_dir().join(format!("cst-layout-root-{}", uuid::Uuid::new_v4()));
        let prompts = root.join("app/prompts");
        std::fs::create_dir_all(&prompts).unwrap();
        assert!(!looks_like_kit_root(&root));

        let legacy = prompts.join("APPEND_SYSTEM.md");
        std::fs::write(&legacy, "legacy").unwrap();
        assert!(looks_like_kit_root(&root));

        std::fs::remove_file(&legacy).unwrap();
        assert!(!looks_like_kit_root(&root));

        std::fs::write(prompts.join("AGENTS.md"), "agents").unwrap();
        assert!(looks_like_kit_root(&root));

        let _ = std::fs::remove_dir_all(root);
    }
}
