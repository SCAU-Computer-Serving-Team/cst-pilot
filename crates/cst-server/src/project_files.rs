use std::collections::HashSet;
use std::fs;
use std::path::Path;

use cst_kit::tools::path_guard::{PathGuard, PathGuardSession};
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
        let root_str = root.to_string_lossy().into_owned();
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
                    .filter(|file| policy.check_path(root.join(file)).is_ok())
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
        Self::walk(&root, "", 0, &skip, &policy, &mut files);
        files.sort();

        *self.inner.lock().expect("file cache lock") = Some(CachedFiles {
            at: Instant::now(),
            root: root_str,
            files: files.clone(),
        });
        files
    }

    fn walk(
        dir: &Path,
        prefix: &str,
        depth: usize,
        skip: &HashSet<&'static str>,
        policy: &PathGuardSession,
        files: &mut Vec<String>,
    ) {
        if files.len() >= FILE_SCAN_LIMIT || depth > FILE_SCAN_MAX_DEPTH {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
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
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if !skip.contains(name.as_str())
                    && let Ok(verified) = policy.check_path(entry.path())
                {
                    Self::walk(
                        &verified,
                        &format!("{prefix}{name}/"),
                        depth + 1,
                        skip,
                        policy,
                        files,
                    );
                }
            } else if ft.is_file() {
                let rel = format!("{prefix}{name}");
                if policy.check_path(entry.path()).is_ok() {
                    files.push(rel);
                }
            }
        }
    }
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
            let cache = ProjectFileCache::new();
            assert!(cache.list(&layout, &state).is_empty());
            assert_eq!(cache.list(&layout, &config), ["tui.json"]);
            assert_eq!(cache.list(&layout, layout.data_dir()), ["config/tui.json"]);
            assert_eq!(cache.list(&layout, &project), ["auth.json"]);
        }
    }
}
