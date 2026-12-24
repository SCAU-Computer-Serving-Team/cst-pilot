use std::path::PathBuf;

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

const OFFICIAL_RUNTIME_PUBLIC_KEY_B64: &str = "DWWitg4ipNgyWT/Yvpukel2sxQzP9plFgnv++do188E=";
const PWSH_PROTOCOL_VERSION: u32 = 1;
const PWSH_RUNTIME_PLATFORM: &str = "win-x64";

fn main() {
    println!("cargo:rerun-if-env-changed=CST_PWSH_RUNTIME_PUBLIC_KEY");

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

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    // The target's verifier selects the matching marker. Cargo profile names do not
    // determine debug_assertions for a dependency with a package override.
    for dev in [0, 1] {
        let marker = format!(
            "CST_PWSH_RUNTIME_V1\nkey_fingerprint={fingerprint}\nplatform={PWSH_RUNTIME_PLATFORM}\nprotocol={PWSH_PROTOCOL_VERSION}\ndev_exempt={dev}\nEND_CST_PWSH_RUNTIME_V1\n",
        );
        std::fs::write(out_dir.join(format!("pwsh-runtime-{dev}.marker")), marker)
            .expect("write pwsh runtime marker");
    }
}
