use std::{fs, path::PathBuf};

pub(crate) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pi-session-{name}-{}", pi_ai::uuid_v7()));
    fs::create_dir_all(&dir).unwrap();
    dir
}
