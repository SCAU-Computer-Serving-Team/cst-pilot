use std::path::PathBuf;

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

const OFFICIAL_RUNTIME_PUBLIC_KEY_B64: &str = "DWWitg4ipNgyWT/Yvpukel2sxQzP9plFgnv++do188E=";
const PWSH_PROTOCOL_VERSION: u32 = 1;
const PWSH_RUNTIME_PLATFORM: &str = "win-x64";

fn main() {
    println!("cargo:rerun-if-env-changed=CST_PWSH_RUNTIME_PUBLIC_KEY");
    println!("cargo:rerun-if-env-changed=CST_PWSH_ALLOW_UNSIGNED_DEV");
    println!("cargo:rerun-if-env-changed=PROFILE");

    let key_b64 = std::env::var("CST_PWSH_RUNTIME_PUBLIC_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| OFFICIAL_RUNTIME_PUBLIC_KEY_B64.to_owned());
    let key_bytes = STANDARD
        .decode(&key_b64)
        .expect("CST_PWSH_RUNTIME_PUBLIC_KEY must be valid Base64");
    assert_eq!(
        key_bytes.len(),
        32,
        "CST_PWSH_RUNTIME_PUBLIC_KEY must decode to 32-byte Ed25519 key"
    );
    let fingerprint = format!("{:x}", Sha256::digest(&key_bytes))[..16].to_owned();

    let is_debug = std::env::var("PROFILE").as_deref() == Ok("debug");
    let dev_exempt = is_debug || std::env::var("CST_PWSH_ALLOW_UNSIGNED_DEV").as_deref() == Ok("1");

    let marker = format!(
        "CST_PWSH_RUNTIME_V1\nkey_fingerprint={fingerprint}\nplatform={PWSH_RUNTIME_PLATFORM}\nprotocol={PWSH_PROTOCOL_VERSION}\ndev_exempt={}\nEND_CST_PWSH_RUNTIME_V1\n",
        if dev_exempt { 1 } else { 0 }
    );
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    std::fs::write(out_dir.join("pwsh-runtime.marker"), marker.as_bytes())
        .expect("write pwsh runtime marker");
}
