use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use cst_updater::manifest::{Archive, SignedManifest, validate_release_url, version};
use cst_updater::voice_manifest::{
    MAX_VOICE_ARCHIVE_BYTES, MAX_VOICE_FILES, MAX_VOICE_UNPACKED_BYTES, VOICE_MANIFEST_DOMAIN,
    VOICE_SUMS_DOMAIN, VOICE_VAD_REL_PATH, VOICE_WORKER_REL_PATH, VoicePackageManifest,
    sign_voice_domain, validate_required_voice_entries, validate_voice_manifest_fields,
    validate_voice_rel_path, verify_voice_manifest,
};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::release;

struct BuildVoicePackArgs {
    worker_exe: PathBuf,
    model_dir: PathBuf,
    vad_file: PathBuf,
    out_dir: PathBuf,
    version: String,
    model_id: String,
    model_name: String,
    release_notes: String,
    archive_url: String,
    private_key_file: Option<PathBuf>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<BuildVoicePackArgs, String> {
    let mut worker_exe: Option<PathBuf> = None;
    let mut model_dir: Option<PathBuf> = None;
    let mut vad_file: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut ver = "1.1.0".to_owned();
    let mut model_id = "x-asr-480ms-streaming-zh-en-int8".to_owned();
    let mut model_name = "X-ASR 中英流式语音模型".to_owned();
    let mut release_notes = "内置 Silero VAD 与 X-ASR 480ms 中英实时流式识别模型。".to_owned();
    let mut archive_url: Option<String> = None;
    let mut private_key_file: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--worker" => {
                worker_exe = Some(PathBuf::from(args.next().ok_or("--worker 需要路径。")?))
            }
            "--model-dir" => {
                model_dir = Some(PathBuf::from(
                    args.next().ok_or("--model-dir 需要目录路径。")?,
                ))
            }
            "--vad" => vad_file = Some(PathBuf::from(args.next().ok_or("--vad 需要文件路径。")?)),
            "--out-dir" => {
                out_dir = Some(PathBuf::from(
                    args.next().ok_or("--out-dir 需要目录路径。")?,
                ))
            }
            "--version" => ver = args.next().ok_or("--version 需要版本号。")?,
            "--model-id" => model_id = args.next().ok_or("--model-id 需要模型标识。")?,
            "--model-name" => model_name = args.next().ok_or("--model-name 需要模型名称。")?,
            "--notes" => release_notes = args.next().ok_or("--notes 需要说明文本。")?,
            "--archive-url" => {
                archive_url = Some(args.next().ok_or("--archive-url 需要 HTTPS 地址。")?)
            }
            "--private-key-file" => {
                private_key_file = Some(PathBuf::from(
                    args.next().ok_or("--private-key-file 需要私钥路径。")?,
                ))
            }
            other => return Err(format!("未知的 build-voice-pack 参数：{other}")),
        }
    }

    version(&ver)?;
    if model_id.trim().is_empty() || model_id.len() > 128 {
        return Err("--model-id 不能为空且长度不得超过 128 字节。".into());
    }
    if model_name.trim().is_empty() || model_name.len() > 128 {
        return Err("--model-name 不能为空且长度不得超过 128 字节。".into());
    }
    if release_notes.len() > 16 * 1024 {
        return Err("--notes 长度超出 16 KiB 上限。".into());
    }
    let worker_exe = worker_exe.ok_or("缺少 --worker <cst-stt.exe>。")?;
    let model_dir = model_dir.ok_or("缺少 --model-dir <model-dir>。")?;
    let vad_file = vad_file.ok_or("缺少 --vad <silero_vad.onnx>。")?;
    let out_dir = out_dir.ok_or("缺少 --out-dir <dir>。")?;
    let archive_url = archive_url.unwrap_or_else(|| {
        format!(
            "{}/voice/{ver}/cst-pilot-voice-{ver}-windows-x86_64.zip",
            release::DEFAULT_PUBLIC_BASE_URL
        )
    });
    validate_release_url(&archive_url)?;

    Ok(BuildVoicePackArgs {
        worker_exe,
        model_dir,
        vad_file,
        out_dir,
        version: ver,
        model_id,
        model_name,
        release_notes,
        archive_url,
        private_key_file,
    })
}

fn generate_vocab_from_tokens(tokens_text: &str) -> String {
    let mut out = String::with_capacity(tokens_text.len());
    for line in tokens_text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(tok), Some(idx)) = (parts.next(), parts.next()) else {
            continue;
        };
        if tok == "<blk>" || tok == "<sos/eos>" || tok == "<unk>" {
            continue;
        }
        out.push_str(tok);
        out.push_str(" -");
        out.push_str(idx);
        out.push('\n');
    }
    out
}

enum EntrySource {
    File(PathBuf),
    Bytes(Vec<u8>),
}

fn sha256_file(path: &Path) -> Result<(String, u64), String> {
    let mut file = File::open(path).map_err(|e| format!("打开文件失败 {}：{e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取文件失败 {}：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size = size.saturating_add(n as u64);
    }
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn write_zip_entry(
    zw: &mut ZipWriter<File>,
    rel: &str,
    src: &EntrySource,
) -> Result<(String, u64), String> {
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zw.start_file(rel, opts)
        .map_err(|e| format!("写入 zip 条目 {rel} 失败：{e}"))?;

    let mut hasher = Sha256::new();
    let size = match src {
        EntrySource::Bytes(bytes) => {
            zw.write_all(bytes)
                .map_err(|e| format!("写入 zip 数据 {rel} 失败：{e}"))?;
            hasher.update(bytes);
            bytes.len() as u64
        }
        EntrySource::File(path) => {
            let mut file = File::open(path)
                .map_err(|e| format!("读取输入文件 {} 失败：{e}", path.display()))?;
            let mut buf = [0u8; 64 * 1024];
            let mut total = 0u64;
            loop {
                let n = file
                    .read(&mut buf)
                    .map_err(|e| format!("读取输入文件 {} 失败：{e}", path.display()))?;
                if n == 0 {
                    break;
                }
                zw.write_all(&buf[..n])
                    .map_err(|e| format!("写入 zip 数据 {rel} 失败：{e}"))?;
                hasher.update(&buf[..n]);
                total = total.saturating_add(n as u64);
            }
            total
        }
    };
    Ok((format!("{:x}", hasher.finalize()), size))
}

pub fn run_build_voice_pack(args: impl Iterator<Item = String>) -> Result<(), String> {
    let cfg = parse_args(args)?;

    let key_path = cfg
        .private_key_file
        .or_else(|| std::env::var_os(release::ENV_PRIVATE_KEY_FILE).map(PathBuf::from));
    let loaded_key = match key_path.as_deref() {
        Some(kp) => Some(release::load_signing_key(kp)?),
        None => None,
    };

    if !cfg.worker_exe.is_file() {
        return Err(format!("找不到识别程序：{}", cfg.worker_exe.display()));
    }
    if !cfg.vad_file.is_file() {
        return Err(format!("找不到静音检测模型：{}", cfg.vad_file.display()));
    }
    if !cfg.model_dir.is_dir() {
        return Err(format!("找不到模型目录：{}", cfg.model_dir.display()));
    }
    fs::create_dir_all(&cfg.out_dir).map_err(|e| format!("无法创建输出目录：{e}"))?;

    let mut entries: BTreeMap<String, EntrySource> = BTreeMap::new();
    entries.insert(
        VOICE_WORKER_REL_PATH.to_owned(),
        EntrySource::File(cfg.worker_exe),
    );
    entries.insert(
        VOICE_VAD_REL_PATH.to_owned(),
        EntrySource::File(cfg.vad_file),
    );

    let mut has_bpe_vocab = false;
    let mut tokens_content: Option<String> = None;

    for entry in fs::read_dir(&cfg.model_dir).map_err(|e| format!("无法读取模型目录：{e}"))?
    {
        let entry = entry.map_err(|e| format!("读取模型目录项失败：{e}"))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let keep = name.ends_with(".onnx")
            || name == "tokens.txt"
            || name == "bpe.vocab"
            || name == "hotwords.txt";
        if !keep {
            continue;
        }
        let rel = format!("model/{name}");
        validate_voice_rel_path(&rel)?;

        if name == "bpe.vocab" {
            has_bpe_vocab = true;
            let _ = fs::read_to_string(&path).map_err(|_| "model/bpe.vocab 必须为 UTF-8 编码。")?;
        } else if name == "tokens.txt" {
            tokens_content = Some(
                fs::read_to_string(&path).map_err(|_| "model/tokens.txt 必须为 UTF-8 编码。")?,
            );
        } else if name == "hotwords.txt" {
            let _ =
                fs::read_to_string(&path).map_err(|_| "model/hotwords.txt 必须为 UTF-8 编码。")?;
        }
        entries.insert(rel, EntrySource::File(path));
    }

    if !has_bpe_vocab && let Some(tokens) = tokens_content {
        entries.insert(
            "model/bpe.vocab".to_owned(),
            EntrySource::Bytes(generate_vocab_from_tokens(&tokens).into_bytes()),
        );
    }

    if entries.len() > MAX_VOICE_FILES {
        return Err(format!("语音包文件数超过上限 {MAX_VOICE_FILES}。"));
    }
    validate_required_voice_entries(entries.keys().map(String::as_str))?;

    let zip_name = format!("cst-pilot-voice-{}-windows-x86_64.zip", cfg.version);
    let zip_path = cfg.out_dir.join(&zip_name);
    let out_manifest = cfg.out_dir.join("voice-manifest.signed.json");

    let mut sums_lines = Vec::with_capacity(entries.len());
    let mut unpacked_size = 0u64;
    {
        let file = File::create(&zip_path)
            .map_err(|e| format!("无法创建语音包 zip {}：{e}", zip_path.display()))?;
        let mut zw = ZipWriter::new(file);
        for (rel, src) in &entries {
            let (hash, size) = write_zip_entry(&mut zw, rel, src)?;
            sums_lines.push(format!("{hash}  {rel}"));
            unpacked_size = unpacked_size
                .checked_add(size)
                .filter(|&n| n <= MAX_VOICE_UNPACKED_BYTES)
                .ok_or("语音包未压缩总体积超出上限。")?;
        }
        let mut inner = zw
            .finish()
            .map_err(|e| format!("完成语音包 zip 失败：{e}"))?;
        inner
            .flush()
            .map_err(|e: io::Error| format!("刷新语音包 zip 失败：{e}"))?;
    }

    let (zip_sha, zip_size) = sha256_file(&zip_path)?;
    if zip_size == 0 || zip_size > MAX_VOICE_ARCHIVE_BYTES {
        let _ = fs::remove_file(&zip_path);
        return Err(format!(
            "语音包归档体积（{zip_size} 字节）超出上限（{MAX_VOICE_ARCHIVE_BYTES} 字节）。"
        ));
    }

    let sha256_sums = sums_lines.join("\n") + "\n";

    if let Some((sk, release_key, _pub_b64, _seed, _kid)) = loaded_key {
        let sha256_signature = sign_voice_domain(&sk, VOICE_SUMS_DOMAIN, sha256_sums.as_bytes());
        let manifest = VoicePackageManifest {
            schema_version: 1,
            platform: "windows-x86_64".to_owned(),
            version: cfg.version,
            built_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            model_id: cfg.model_id,
            model_name: cfg.model_name,
            release_notes: cfg.release_notes,
            archive: Archive {
                url: cfg.archive_url,
                size: zip_size,
                unpacked_size,
                sha256: zip_sha,
            },
            sha256_sums,
            sha256_signature,
        };
        validate_voice_manifest_fields(&manifest)?;
        let payload = serde_json::to_string(&manifest).map_err(|_| "清单序列化失败。")?;
        let signature = sign_voice_domain(&sk, VOICE_MANIFEST_DOMAIN, payload.as_bytes());
        let signed = SignedManifest { payload, signature };
        let manifest_bytes =
            serde_json::to_vec_pretty(&signed).map_err(|_| "签名清单序列化失败。")?;
        verify_voice_manifest(&release_key, &manifest_bytes)?;
        fs::write(&out_manifest, &manifest_bytes)
            .map_err(|e| format!("写入签名清单失败 {}：{e}", out_manifest.display()))?;

        println!(
            "[xtask] build-voice-pack PASS (signed): zip={} ({zip_size} bytes), manifest={}",
            zip_path.display(),
            out_manifest.display()
        );
    } else {
        println!(
            "[xtask] build-voice-pack PASS (unsigned keyless build): zip={} ({zip_size} bytes, sha256={zip_sha})",
            zip_path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn setup_minimal_model_dir(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let model_dir = root.join("model_src");
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("encoder.int8.onnx"), b"enc").unwrap();
        fs::write(model_dir.join("decoder.onnx"), b"dec").unwrap();
        fs::write(model_dir.join("joiner.int8.onnx"), b"joi").unwrap();
        fs::write(model_dir.join("tokens.txt"), b"<blk> 0\n\xe2\x96\x81AB 1\n").unwrap();
        let worker = root.join("cst-stt.exe");
        fs::write(&worker, b"MZ-worker").unwrap();
        let vad = root.join("silero_vad.onnx");
        fs::write(&vad, b"vad-bytes").unwrap();
        (worker, model_dir, vad)
    }

    #[test]
    fn build_signed_voice_pack_round_trips_and_rejects_incomplete_model_dir() {
        let tmp = std::env::temp_dir().join(format!("xtask-voice-pack-{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let (worker, model_dir, vad) = setup_minimal_model_dir(&tmp);
        let key_path = tmp.join("test-release.key");
        let _ = release::generate_keypair_file(&key_path).unwrap();
        let out_dir = tmp.join("out");

        run_build_voice_pack(
            [
                "--worker",
                worker.to_str().unwrap(),
                "--model-dir",
                model_dir.to_str().unwrap(),
                "--vad",
                vad.to_str().unwrap(),
                "--out-dir",
                out_dir.to_str().unwrap(),
                "--private-key-file",
                key_path.to_str().unwrap(),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        assert!(
            out_dir
                .join("cst-pilot-voice-1.1.0-windows-x86_64.zip")
                .is_file()
        );
        assert!(out_dir.join("voice-manifest.signed.json").is_file());

        // Empty model dir must fail completeness check.
        let empty_dir = tmp.join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        let err = run_build_voice_pack(
            [
                "--worker",
                worker.to_str().unwrap(),
                "--model-dir",
                empty_dir.to_str().unwrap(),
                "--vad",
                vad.to_str().unwrap(),
                "--out-dir",
                out_dir.to_str().unwrap(),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap_err();
        assert!(err.contains("缺少"), "unexpected err: {err}");

        let _ = fs::remove_dir_all(&tmp);
    }
}
