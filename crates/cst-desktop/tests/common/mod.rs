use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

pub(crate) struct KitTempFixture {
    pub(crate) root: PathBuf,
}

impl KitTempFixture {
    pub(crate) fn create() -> Self {
        let root = std::env::temp_dir().join(format!("cst-desktop-test-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("agent/home")).unwrap();
        Self { root }
    }
}

impl Drop for KitTempFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
