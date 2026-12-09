use std::collections::HashSet;
use std::fs;
use std::path::Path;

use cst_kit::tools::path_guard::{PathGuard, PathGuardSession, VerifiedReadPath};
use cst_os::KitLayout;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FILE_CACHE_TTL: Duration = Duration::from_secs(30);
const FILE_SCAN_LIMIT: usize = 4_000;
const FILE_SCAN_MAX_DEPTH: usize = 6;

struct CachedFiles {
    at: Instant,
    root: String,
    files: Vec<String>,
}

#[derive(Clone, Default)]
pub struct ProjectFileCache {
    inner: Arc<Mutex<Option<CachedFiles>>>,
}

impl ProjectFileCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn list(&self, layout: &KitLayout, root: &Path) -> Vec<String> {
        let policy = PathGuard::from_layout(layout.clone()).session();
        let Ok(root) = policy.check_path(root) else {
            return Vec::new();
        };
        let excluded_logs = resolve_logs_exclusion_prefixes(layout);
        if is_under_excluded_logs(root.as_ref(), &excluded_logs) {
            return Vec::new();
        }
        let root_str = root.as_ref().to_string_lossy().into_owned();
        {
            let guard = self.inner.lock().expect("file cache lock");
            if let Some(cached) = &*guard
                && cached.root == root_str
                && cached.at.elapsed() < FILE_CACHE_TTL
            {
                let files = cached.files.clone();
                drop(guard);
                return files
                    .into_iter()
                    .filter(|file| {
                        let candidate = root.as_ref().join(file);
                        !is_under_excluded_logs(&candidate, &excluded_logs)
                            && policy.check_path(&candidate).is_ok_and(|verified| {
                                !is_under_excluded_logs(verified.as_ref(), &excluded_logs)
                            })
                    })
                    .collect();
            }
        }

        let skip: HashSet<&'static str> = [
            "node_modules",
            ".git",
            "dist",
            "build",
            "out",
            "coverage",
            "vendor",
            "tmp",
        ]
        .into_iter()
        .collect();

        let mut files = Vec::new();
        Self::walk(&root, "", 0, &skip, &excluded_logs, &policy, &mut files);
        files.sort();

        *self.inner.lock().expect("file cache lock") = Some(CachedFiles {
            at: Instant::now(),
            root: root_str,
            files: files.clone(),
        });
        files
    }

    fn walk(
        dir: &VerifiedReadPath,
        prefix: &str,
        depth: usize,
        skip: &HashSet<&'static str>,
        excluded_logs: &[String],
        policy: &PathGuardSession,
        files: &mut Vec<String>,
    ) {
        if files.len() >= FILE_SCAN_LIMIT || depth > FILE_SCAN_MAX_DEPTH {
            return;
        }
        let Ok(entries) = fs::read_dir(dir.as_ref()) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            if files.len() >= FILE_SCAN_LIMIT {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let entry_path = entry.path();
            if is_under_excluded_logs(&entry_path, excluded_logs) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if !skip.contains(name.as_str())
                    && let Ok(verified) = policy.check_path(&entry_path)
                    && !is_under_excluded_logs(verified.as_ref(), excluded_logs)
                {
                    Self::walk(
                        &verified,
                        &format!("{prefix}{name}/"),
                        depth + 1,
                        skip,
                        excluded_logs,
                        policy,
                        files,
                    );
                }
            } else if ft.is_file() {
                let rel = format!("{prefix}{name}");
                if policy
                    .check_path(&entry_path)
                    .is_ok_and(|verified| !is_under_excluded_logs(verified.as_ref(), excluded_logs))
                {
                    files.push(rel);
                }
            }
        }
    }
}

fn normalize_path_key(path: &Path) -> String {
    let cleaned = cst_os::strip_windows_verbatim_prefix(path);
    let unified = cleaned.to_string_lossy().replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn resolve_logs_exclusion_prefixes(layout: &KitLayout) -> Vec<String> {
    let mut out = Vec::with_capacity(2);
    let raw_logs = layout.logs_dir();
    out.push(normalize_path_key(&raw_logs));
    if let Ok(canon) = raw_logs.canonicalize() {
        let k = normalize_path_key(&canon);
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

fn is_under_excluded_logs(candidate: &Path, excluded_prefixes: &[String]) -> bool {
    let key = normalize_path_key(candidate);
    excluded_prefixes.iter().any(|prefix| {
        !prefix.is_empty()
            && (key == *prefix
                || (key.len() > prefix.len()
                    && key.starts_with(prefix)
                    && key.as_bytes()[prefix.len()] == b'/'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_layout_from_every_scan_root_without_hiding_project_files() {
        struct TempRoot(std::path::PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = TempRoot(
            std::env::temp_dir().join(format!("cst-file-policy-{}", uuid::Uuid::new_v4())),
        );
        let project = root.0.join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("auth.json"), "{}").unwrap();
        for data in ["data", "custom-user-root"] {
            let layout = KitLayout::with_data_dir(&root.0, data).unwrap();
            let config = layout.config_dir();
            let state = layout.state_dir();
            fs::create_dir_all(&config).unwrap();
            fs::create_dir_all(&state).unwrap();
            for name in [
                "auth.json",
                "models.json",
                "mcp-auth.json",
                "web-search.json",
                "tui.json",
            ] {
                fs::write(config.join(name), "{}").unwrap();
            }
            fs::write(state.join("server.json"), "{}").unwrap();
            let daily_logs = layout.daily_logs_dir("2026-12-02");
            fs::create_dir_all(&daily_logs).unwrap();
            let slice_file = daily_logs.join("server-1234.0.jsonl");
            fs::write(&slice_file, "{\"level\":\"info\"}\n").unwrap();

            let cache = ProjectFileCache::new();
            assert!(cache.list(&layout, &state).is_empty());
            assert!(cache.list(&layout, &layout.logs_dir()).is_empty());
            assert!(cache.list(&layout, &daily_logs).is_empty());
            assert_eq!(cache.list(&layout, &config), ["tui.json"]);
            assert_eq!(cache.list(&layout, layout.data_dir()), ["config/tui.json"]);
            assert_eq!(cache.list(&layout, &project), ["auth.json"]);
            assert!(
                PathGuard::from_layout(layout.clone())
                    .session()
                    .open_file(&slice_file)
                    .is_ok(),
                "PathGuard must keep log slices readable as ordinary files"
            );
        }
    }
}
