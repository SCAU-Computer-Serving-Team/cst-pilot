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
        root.join("app/prompts/APPEND_SYSTEM.md"),
        "CST Pilot 固定诊断规则。",
    )
    .unwrap();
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
