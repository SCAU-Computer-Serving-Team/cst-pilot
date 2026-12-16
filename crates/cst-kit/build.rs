use std::path::PathBuf;

use sha2::{Digest, Sha256};

fn main() {
    const BOOTSTRAP: &str = "../../app/tools/pwsh-bootstrap.ps1";
    println!("cargo:rerun-if-changed={BOOTSTRAP}");
    let bytes = std::fs::read(BOOTSTRAP).expect("read PowerShell bootstrap");
    let mut marker = b"CST_PWSH_BOOTSTRAP_SHA256_V1\n".to_vec();
    marker.extend_from_slice(&Sha256::digest(bytes));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    std::fs::write(out_dir.join("pwsh-bootstrap.sha256"), marker).expect("write bootstrap digest");
}
