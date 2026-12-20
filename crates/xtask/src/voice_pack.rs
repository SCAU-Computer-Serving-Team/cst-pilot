use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use cst_os::{FileIdentity, is_reparse_or_symlink, pin_directory_handle};
use cst_updater::manifest::{Archive, SignedManifest, validate_release_url, version};
use cst_updater::voice_manifest::{
    MAX_VOICE_ARCHIVE_BYTES, MAX_VOICE_FILES, MAX_VOICE_UNPACKED_BYTES, VOICE_MANIFEST_DOMAIN,
    VOICE_SUMS_DOMAIN, VOICE_VAD_REL_PATH, VOICE_WORKER_REL_PATH, VoicePackageManifest,
    sign_voice_domain, validate_required_voice_entries, validate_voice_manifest_fields,
    validate_voice_rel_path, verify_voice_manifest,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;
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
    let mut ver = "1.0.0".to_owned();
    let mut model_id = "x-asr-zh-en-int8".to_owned();
    let mut model_name = "X-ASR 中英离线语音模型".to_owned();
    let mut release_notes = "内置 Silero VAD 与 X-ASR 中英离线识别模型。".to_owned();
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

fn validate_hotwords_against_vocab(hotwords_text: &str, vocab_text: &str) -> Result<(), String> {
    let pieces: BTreeSet<&str> = vocab_text
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|tok| !tok.is_empty())
        .collect();
    let max_piece_chars = pieces.iter().map(|p| p.chars().count()).max().unwrap_or(0);

    for (line_idx, raw_line) in hotwords_text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut phrase_tokens = Vec::new();
        for tok in trimmed.split_whitespace() {
            if let Some(score_raw) = tok.strip_prefix(':') {
                let score = score_raw.parse::<f32>().map_err(|_| {
                    format!("hotwords.txt 第 {} 行权重格式无效：{tok}", line_idx + 1)
                })?;
                if !(-20.0..=20.0).contains(&score) {
                    return Err(format!(
                        "hotwords.txt 第 {} 行权重须在 -20 到 20 之间：{tok}",
                        line_idx + 1
                    ));
                }
                break;
            }
            if tok.starts_with('#') {
                break;
            }
            phrase_tokens.push(tok);
        }
        if phrase_tokens.is_empty() {
            return Err(format!("hotwords.txt 第 {} 行缺少有效热词。", line_idx + 1));
        }
        for word in phrase_tokens {
            let candidates = [
                format!("▁{word}"),
                format!("▁{}", word.to_uppercase()),
                format!("▁{}", word.to_lowercase()),
            ];
            let ok = candidates
                .iter()
                .any(|cand| can_segment_piece(cand, &pieces, max_piece_chars));
            if !ok {
                return Err(format!(
                    "hotwords.txt 第 {} 行包含词表无法完整编码的词片：{word}",
                    line_idx + 1
                ));
            }
        }
    }
    Ok(())
}

fn can_segment_piece(text: &str, pieces: &BTreeSet<&str>, max_piece_chars: usize) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n == 0 || max_piece_chars == 0 {
        return false;
    }
    let mut dp = vec![false; n + 1];
    dp[0] = true;
    for i in 0..n {
        if !dp[i] {
            continue;
        }
        let end_max = (i + max_piece_chars).min(n);
        let mut candidate = String::new();
        for j in i..end_max {
            candidate.push(chars[j]);
            if pieces.contains(candidate.as_str()) {
                dp[j + 1] = true;
            }
        }
    }
    dp[n]
}

fn read_pinned_input(
    path: &Path,
    label: &str,
    max_bytes: u64,
    key_id: Option<&FileIdentity>,
) -> Result<(Vec<u8>, FileIdentity), String> {
    let (mut file, id, len) = release::open_regular_file_pinned(path, label)?;
    if let Some(kid) = key_id
        && *kid == id
    {
        return Err(format!(
            "安全阻断：{label} 与签名私钥指向同一文件，拒绝打包。"
        ));
    }
    if len == 0 || len > max_bytes {
        return Err(format!(
            "{label} 体积（{len} 字节）无效或超出上限（{max_bytes} 字节）。"
        ));
    }
    let mut buf = Vec::with_capacity(len as usize);
    (&mut file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取 {label} 失败：{e}"))?;
    if buf.is_empty() || buf.len() as u64 > max_bytes {
        return Err(format!("{label} 实际读取体积超出上限。"));
    }
    Ok((buf, id))
}

fn ensure_output_target_safe(
    target: &Path,
    key_path: Option<&Path>,
    key_id: Option<&FileIdentity>,
    input_ids: &[FileIdentity],
) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(target) {
        if is_reparse_or_symlink(&meta) || !meta.is_file() {
            return Err(format!(
                "输出目标包含符号链接、重解析点或非普通文件：{}",
                target.display()
            ));
        }
        let target_id = FileIdentity::from_path(target)?;
        if let Some(kid) = key_id
            && *kid == target_id
        {
            return Err("安全阻断：输出目标与签名私钥指向同一文件，拒绝覆盖。".into());
        }
        if input_ids.contains(&target_id) {
            return Err(format!(
                "安全阻断：输出目标与打包输入文件重叠：{}",
                target.display()
            ));
        }
    }
    if let Some(kp) = key_path {
        let kp_canon = kp.canonicalize().ok();
        let target_parent_canon = target.parent().and_then(|p| p.canonicalize().ok());
        if let (Some(k_c), Some(tp_c), Some(name)) =
            (kp_canon, target_parent_canon, target.file_name())
        {
            let candidate = tp_c.join(name);
            if candidate == k_c {
                return Err("安全阻断：输出目标路径与签名私钥重合，拒绝覆盖。".into());
            }
        }
    }
    Ok(())
}

fn atomic_publish_bytes(out_dir: &Path, final_path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp_name = format!(".voice-pack-stage-{}.tmp", Uuid::new_v4());
    let tmp_path = out_dir.join(tmp_name);
    let write_res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("创建暂存输出文件失败：{e}"))?;
        f.write_all(bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("写入暂存输出文件失败：{e}"))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    // Same-directory rename replaces an existing file without unlinking it first.
    if let Err(e) = fs::rename(&tmp_path, final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("原子发布输出文件失败：{e}"));
    }
    Ok(())
}

pub fn run_build_voice_pack(args: impl Iterator<Item = String>) -> Result<(), String> {
    let cfg = parse_args(args)?;

    // 1. Resolve and pin signing key FIRST so every input/output is checked against its FileIdentity.
    let key_path = cfg
        .private_key_file
        .or_else(|| std::env::var_os(release::ENV_PRIVATE_KEY_FILE).map(PathBuf::from));
    let loaded_key = match key_path.as_deref() {
        Some(kp) => Some(release::load_signing_key(kp)?),
        None => None,
    };
    let key_id = loaded_key.as_ref().map(|(_, _, _, _, id)| id);

    // 2. Validate model_dir and out_dir (reject symlinks/reparse points).
    let model_dir_meta =
        fs::symlink_metadata(&cfg.model_dir).map_err(|e| format!("无法读取模型目录元数据：{e}"))?;
    if is_reparse_or_symlink(&model_dir_meta) || !model_dir_meta.is_dir() {
        return Err("模型目录包含符号链接、重解析点或不是目录。".into());
    }
    let _pinned_model_dir = pin_directory_handle(&cfg.model_dir)?;

    fs::create_dir_all(&cfg.out_dir).map_err(|e| format!("无法创建输出目录：{e}"))?;
    let out_dir_meta =
        fs::symlink_metadata(&cfg.out_dir).map_err(|e| format!("无法读取输出目录元数据：{e}"))?;
    if is_reparse_or_symlink(&out_dir_meta) || !out_dir_meta.is_dir() {
        return Err("输出目录包含符号链接、重解析点或不是目录。".into());
    }
    let _pinned_out_dir = pin_directory_handle(&cfg.out_dir)?;

    // 3. Read all inputs via pinned regular-file handles and collect their identities.
    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut input_ids: Vec<FileIdentity> = Vec::new();
    let mut total_unpacked: u64 = 0;

    let (worker_bytes, worker_id) = read_pinned_input(
        &cfg.worker_exe,
        "语音识别程序 cst-stt.exe",
        MAX_VOICE_UNPACKED_BYTES,
        key_id,
    )?;
    total_unpacked = total_unpacked
        .checked_add(worker_bytes.len() as u64)
        .filter(|&n| n <= MAX_VOICE_UNPACKED_BYTES)
        .ok_or("语音包未压缩总体积超出上限。")?;
    input_ids.push(worker_id);
    entries.insert(VOICE_WORKER_REL_PATH.to_owned(), worker_bytes);

    let (vad_bytes, vad_id) = read_pinned_input(
        &cfg.vad_file,
        "静音检测模型 silero_vad.onnx",
        MAX_VOICE_UNPACKED_BYTES,
        key_id,
    )?;
    total_unpacked = total_unpacked
        .checked_add(vad_bytes.len() as u64)
        .filter(|&n| n <= MAX_VOICE_UNPACKED_BYTES)
        .ok_or("语音包未压缩总体积超出上限。")?;
    input_ids.push(vad_id);
    entries.insert(VOICE_VAD_REL_PATH.to_owned(), vad_bytes);

    let mut has_bpe_vocab = false;
    let mut tokens_content: Option<String> = None;
    let mut vocab_content_for_check: Option<String> = None;
    let mut hotwords_content_for_check: Option<String> = None;

    for entry in fs::read_dir(&cfg.model_dir).map_err(|e| format!("无法读取模型目录：{e}"))?
    {
        let entry = entry.map_err(|e| format!("读取模型目录项失败：{e}"))?;
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("读取模型条目元数据失败：{e}"))?;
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
        if is_reparse_or_symlink(&meta) || !meta.is_file() {
            return Err(format!(
                "安全阻断：模型目录条目 {name} 为符号链接或非普通文件。"
            ));
        }
        let rel = format!("model/{name}");
        validate_voice_rel_path(&rel)?;
        let (bytes, fid) = read_pinned_input(
            &path,
            &format!("模型文件 {name}"),
            MAX_VOICE_UNPACKED_BYTES,
            key_id,
        )?;
        total_unpacked = total_unpacked
            .checked_add(bytes.len() as u64)
            .filter(|&n| n <= MAX_VOICE_UNPACKED_BYTES)
            .ok_or("语音包未压缩总体积超出上限。")?;
        input_ids.push(fid);
        if name == "bpe.vocab" {
            has_bpe_vocab = true;
            vocab_content_for_check = Some(
                String::from_utf8(bytes.clone())
                    .map_err(|_| "model/bpe.vocab 必须为 UTF-8 编码。")?,
            );
        }
        if name == "tokens.txt" {
            tokens_content = Some(
                String::from_utf8(bytes.clone())
                    .map_err(|_| "model/tokens.txt 必须为 UTF-8 编码。")?,
            );
        }
        if name == "hotwords.txt" {
            hotwords_content_for_check = Some(
                String::from_utf8(bytes.clone())
                    .map_err(|_| "model/hotwords.txt 必须为 UTF-8 编码。".to_owned())?,
            );
        }
        entries.insert(rel, bytes);
    }

    if !has_bpe_vocab && let Some(tokens) = tokens_content {
        let vocab = generate_vocab_from_tokens(&tokens);
        vocab_content_for_check = Some(vocab.clone());
        let vocab_bytes = vocab.into_bytes();
        let _ = total_unpacked
            .checked_add(vocab_bytes.len() as u64)
            .filter(|&n| n <= MAX_VOICE_UNPACKED_BYTES)
            .ok_or("语音包未压缩总体积超出上限。")?;
        entries.insert("model/bpe.vocab".to_owned(), vocab_bytes);
    }

    // 4. Enforce shared completeness and hotwords/vocab validity BEFORE creating archive.
    if entries.len() > MAX_VOICE_FILES {
        return Err(format!("语音包文件数超过上限 {MAX_VOICE_FILES}。"));
    }
    validate_required_voice_entries(entries.keys().map(String::as_str))?;
    if let (Some(hw), Some(vocab)) = (&hotwords_content_for_check, &vocab_content_for_check) {
        validate_hotwords_against_vocab(hw, vocab)?;
    }

    let zip_name = format!("cst-pilot-voice-{}-windows-x86_64.zip", cfg.version);
    let zip_path = cfg.out_dir.join(&zip_name);
    let out_manifest = cfg.out_dir.join("voice-manifest.signed.json");
    ensure_output_target_safe(&zip_path, key_path.as_deref(), key_id, &input_ids)?;
    if loaded_key.is_some() {
        ensure_output_target_safe(&out_manifest, key_path.as_deref(), key_id, &input_ids)?;
    }

    // 5. Build zip in memory/staging and verify compressed size + key-leak + manifest round-trip
    // BEFORE publishing any file to final output paths.
    let tmp_zip_path = cfg
        .out_dir
        .join(format!(".voice-zip-stage-{}.zip", Uuid::new_v4()));
    let mut sums_lines = Vec::with_capacity(entries.len());
    let mut unpacked_size = 0u64;
    let build_zip_res = (|| -> Result<(), String> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_zip_path)
            .map_err(|e| format!("无法创建暂存语音包 zip：{e}"))?;
        let mut zw = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (rel, bytes) in &entries {
            zw.start_file(rel, opts)
                .map_err(|e| format!("写入 zip 条目 {rel} 失败：{e}"))?;
            zw.write_all(bytes)
                .map_err(|e| format!("写入 zip 数据 {rel} 失败：{e}"))?;
            let hash = format!("{:x}", Sha256::digest(bytes));
            sums_lines.push(format!("{hash}  {rel}"));
            unpacked_size = unpacked_size.saturating_add(bytes.len() as u64);
        }
        zw.finish()
            .map_err(|e| format!("完成语音包 zip 失败：{e}"))?;
        Ok(())
    })();
    if let Err(err) = build_zip_res {
        let _ = fs::remove_file(&tmp_zip_path);
        return Err(err);
    }

    let zip_bytes = match fs::read(&tmp_zip_path) {
        Ok(b) => b,
        Err(e) => {
            let _ = fs::remove_file(&tmp_zip_path);
            return Err(format!("读取暂存 zip 失败：{e}"));
        }
    };
    let _ = fs::remove_file(&tmp_zip_path);

    if zip_bytes.is_empty() || zip_bytes.len() as u64 > MAX_VOICE_ARCHIVE_BYTES {
        return Err(format!(
            "语音包归档体积（{} 字节）超出上限（{MAX_VOICE_ARCHIVE_BYTES} 字节）。",
            zip_bytes.len()
        ));
    }

    let zip_sha = format!("{:x}", Sha256::digest(&zip_bytes));
    let sha256_sums = sums_lines.join("\n") + "\n";

    if let Some((sk, release_key, _pub_b64, seed, _kid)) = loaded_key {
        release::verify_no_signing_key_leak(&seed, &zip_bytes, &cfg.release_notes)?;
        let sha256_signature = sign_voice_domain(&sk, VOICE_SUMS_DOMAIN, sha256_sums.as_bytes());
        let manifest = VoicePackageManifest {
            schema_version: 1,
            platform: "windows-x86_64".to_owned(),
            version: cfg.version.clone(),
            built_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            model_id: cfg.model_id,
            model_name: cfg.model_name,
            release_notes: cfg.release_notes,
            archive: Archive {
                url: cfg.archive_url,
                size: zip_bytes.len() as u64,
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
        // Round-trip verify with client verification logic before publishing artifacts.
        verify_voice_manifest(&release_key, &manifest_bytes)?;

        atomic_publish_bytes(&cfg.out_dir, &zip_path, &zip_bytes)?;
        atomic_publish_bytes(&cfg.out_dir, &out_manifest, &manifest_bytes)?;
        println!(
            "[xtask] build-voice-pack PASS (signed): zip={} ({} bytes), manifest={}",
            zip_path.display(),
            zip_bytes.len(),
            out_manifest.display()
        );
    } else {
        if out_manifest
            .try_exists()
            .map_err(|e| format!("检查签名清单失败：{e}"))?
        {
            return Err("输出目录已有签名清单，请另选无签名包输出目录。".into());
        }
        atomic_publish_bytes(&cfg.out_dir, &zip_path, &zip_bytes)?;
        println!(
            "[xtask] build-voice-pack PASS (unsigned keyless build): zip={} ({} bytes, sha256={zip_sha})",
            zip_path.display(),
            zip_bytes.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn pack_enforces_runtime_score_bounds() {
        for score in ["-21", "21", "NaN", "inf"] {
            assert!(validate_hotwords_against_vocab(&format!("AB :{score}"), "▁AB").is_err());
        }
        validate_hotwords_against_vocab("AB :20\nAB :-20", "▁AB").unwrap();
    }

    #[test]
    fn keyless_pack_checks_vocab_count_and_signed_output() {
        let tmp = std::env::temp_dir().join(format!("xtask-voice-check-{}", Uuid::new_v4()));
        let (worker, model, vad) = setup_minimal_model_dir(&tmp);
        let out = tmp.join("out");
        let build = || {
            run_build_voice_pack(
                [
                    "--worker",
                    worker.to_str().unwrap(),
                    "--model-dir",
                    model.to_str().unwrap(),
                    "--vad",
                    vad.to_str().unwrap(),
                    "--out-dir",
                    out.to_str().unwrap(),
                ]
                .into_iter()
                .map(str::to_owned),
            )
        };
        fs::write(model.join("bpe.vocab"), [0xff]).unwrap();
        assert!(build().unwrap_err().contains("UTF-8"));
        fs::remove_file(model.join("bpe.vocab")).unwrap();
        let zip = out.join("cst-pilot-voice-1.0.0-windows-x86_64.zip");
        atomic_publish_bytes(&out, &zip, b"first").unwrap();
        atomic_publish_bytes(&out, &zip, b"old").unwrap();
        fs::write(out.join("voice-manifest.signed.json"), b"signed").unwrap();
        assert!(build().unwrap_err().contains("签名清单"));
        assert_eq!(fs::read(&zip).unwrap(), b"old");
        fs::remove_file(out.join("voice-manifest.signed.json")).unwrap();
        // Six required files plus the generated vocabulary.
        for i in 6..MAX_VOICE_FILES {
            fs::write(model.join(format!("additional-{i}.onnx")), b"x").unwrap();
        }
        assert!(build().unwrap_err().contains("文件数"));
        assert_eq!(fs::read(&zip).unwrap(), b"old");
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn rejects_private_key_aliased_as_vad_or_contained_in_payload() {
        let tmp = std::env::temp_dir().join(format!("xtask-voice-sec-{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let (worker, model_dir, vad) = setup_minimal_model_dir(&tmp);
        let key_path = tmp.join("test-release.key");
        let _ = release::generate_keypair_file(&key_path).unwrap();
        let out_dir = tmp.join("out");

        // 1. Key file aliased directly as --vad must be rejected.
        let err = run_build_voice_pack(
            [
                "--worker",
                worker.to_str().unwrap(),
                "--model-dir",
                model_dir.to_str().unwrap(),
                "--vad",
                key_path.to_str().unwrap(),
                "--out-dir",
                out_dir.to_str().unwrap(),
                "--private-key-file",
                key_path.to_str().unwrap(),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap_err();
        assert!(err.contains("同一文件"), "unexpected err: {err}");

        // 2. Key contents copied into a model file must be rejected by secret scanner.
        let key_text = fs::read_to_string(&key_path).unwrap();
        fs::write(model_dir.join("encoder.int8.onnx"), key_text.as_bytes()).unwrap();
        let err2 = run_build_voice_pack(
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
        .unwrap_err();
        assert!(err2.contains("私钥材料"), "unexpected err2: {err2}");
        assert!(!out_dir.join("voice-manifest.signed.json").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_incomplete_model_dir_and_unsegmentable_hotwords() {
        let tmp = std::env::temp_dir().join(format!("xtask-voice-inc-{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let (worker, model_dir, vad) = setup_minimal_model_dir(&tmp);
        let out_dir = tmp.join("out");

        // Hotword `BA` cannot be segmented when vocab only has `▁AB`.
        fs::write(model_dir.join("hotwords.txt"), "BA :2.0\n").unwrap();
        let hw_err = run_build_voice_pack(
            [
                "--worker",
                worker.to_str().unwrap(),
                "--model-dir",
                model_dir.to_str().unwrap(),
                "--vad",
                vad.to_str().unwrap(),
                "--out-dir",
                out_dir.to_str().unwrap(),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap_err();
        assert!(
            hw_err.contains("hotwords.txt"),
            "unexpected hw_err: {hw_err}"
        );

        // Empty model dir must fail completeness check.
        let empty_dir = tmp.join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        let inc_err = run_build_voice_pack(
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
        assert!(inc_err.contains("缺少"), "unexpected inc_err: {inc_err}");

        let _ = fs::remove_dir_all(&tmp);
    }
}
