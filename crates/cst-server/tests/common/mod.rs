use std::{
    fs,
    path::{Path, PathBuf},
};

use cst_kit::SKILL_NAMES;

pub(crate) fn write_kit_resources(root: &Path) {
    for name in SKILL_NAMES {
        let p = root.join(format!("app/skills/{name}/SKILL.md"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            p,
            format!("---\nname: {name}\ndescription: {name} 工具指南\n---\n维护指南。"),
        )
        .unwrap();
    }
    fs::create_dir_all(root.join("app/prompts")).unwrap();
    fs::write(
        root.join("app/prompts/AGENTS.md"),
        "CST Pilot 固定诊断规则。",
    )
    .unwrap();
}

#[allow(dead_code)]
pub(crate) fn stage_pwsh_runtime(root: &Path) {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let src = workspace_root.join("app/tools/pwsh");
    assert!(
        src.join("cst-pwsh.exe").is_file(),
        "missing built-in PowerShell 7 runtime at {}",
        src.display()
    );
    fn copy_dir_recursive(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dst = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir_recursive(&entry.path(), &dst);
            } else {
                fs::copy(entry.path(), &dst).unwrap();
            }
        }
    }
    copy_dir_recursive(&src, &root.join("app/tools/pwsh"));
}

pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let root = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        Self(root.canonicalize().unwrap())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
