use std::{fs, path::PathBuf};

use cst_kit::SKILL_NAMES;
use uuid::Uuid;

pub(crate) struct TempKit(pub(crate) PathBuf);

impl TempKit {
    pub(crate) fn new(prefix: &str, prompt: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("app/prompts")).unwrap();
        fs::create_dir_all(dir.join("data/config")).unwrap();
        fs::write(dir.join("VERSION"), "cst-pilot v0.9.5\n").unwrap();
        fs::write(dir.join("app/prompts/APPEND_SYSTEM.md"), prompt).unwrap();
        for name in SKILL_NAMES {
            let p = dir.join(format!("app/skills/{name}/SKILL.md"));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(
                p,
                format!("---\nname: {name}\ndescription: {name}\n---\n指南。"),
            )
            .unwrap();
        }
        Self(dir.canonicalize().unwrap())
    }
}

impl Drop for TempKit {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
