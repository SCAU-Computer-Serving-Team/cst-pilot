use std::collections::HashSet;

/// Built-in curated computer-repair hotwords (all validated to encode cleanly without `<unk>`
/// against X-ASR-zh-en SentencePiece vocabulary).
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
pub const DEFAULT_IT_HOTWORDS: &str = "\
BitLocker :2.5
PowerShell :2.5
NVMe :2.0
BIOS :2.0
UEFI :2.0
VMD :2.0
HDMI :2.0
Realtek :2.0
SysMain :2.0
Runbook :2.5
DISM :2.5
DHCP :2.0
DNS :2.0
DRAM :2.5
XMP :2.0
Proxy :2.0
hosts :2.0
Chrome :2.0
Windows :1.5
RTX :2.0
Laptop :1.5
SSD :2.0
HID :2.0
disk :2.0
核 显 :2.0
排 障 :2.0
坏 道 :2.0
自 检 灯 :2.0
";

/// Generates a 2-column SentencePiece `.vocab` text file from `tokens.txt` for sherpa-onnx
/// `modified_beam_search` hotword encoding.
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
pub fn generate_vocab_from_tokens(tokens_text: &str) -> String {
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

#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
fn can_segment_into_vocab(word: &str, pieces: &HashSet<&str>, max_piece_chars: usize) -> bool {
    if word.is_empty() || max_piece_chars == 0 {
        return false;
    }
    let candidates = [
        format!("▁{word}"),
        format!("▁{}", word.to_uppercase()),
        format!("▁{}", word.to_lowercase()),
    ];
    candidates.iter().any(|cand| {
        let chars: Vec<char> = cand.chars().collect();
        let n = chars.len();
        let mut dp = vec![false; n + 1];
        dp[0] = true;
        for i in 0..n {
            if !dp[i] {
                continue;
            }
            let end_max = (i + max_piece_chars).min(n);
            let mut slice = String::new();
            for j in i..end_max {
                slice.push(chars[j]);
                if pieces.contains(slice.as_str()) {
                    dp[j + 1] = true;
                }
            }
        }
        dp[n]
    })
}

/// Filters hotwords lines using full SentencePiece vocabulary segmentation (matching sherpa-onnx's
/// `bpe` encoder) and strict `:score` validation so no entry can emit `<unk>` and silently disable
/// the entire hotwords list.
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
pub fn filter_hotwords_by_vocab(hotwords_text: &str, vocab_text: &str) -> String {
    let pieces: HashSet<&str> = vocab_text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|tok| !tok.is_empty())
        .collect();
    let max_piece_chars = pieces.iter().map(|p| p.chars().count()).max().unwrap_or(0);

    let mut kept = Vec::new();
    for raw_line in hotwords_text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut words = Vec::new();
        let mut score_valid = true;
        let mut score = None;
        for tok in trimmed.split_whitespace() {
            if let Some(score_str) = tok.strip_prefix(':') {
                score = Some(tok);
                score_valid = score_str
                    .parse::<f32>()
                    .is_ok_and(|v| v.is_finite() && (-20.0..=20.0).contains(&v));
                break;
            }
            if tok.starts_with('#') {
                break;
            }
            words.push(tok);
        }
        if !score_valid || words.is_empty() {
            continue;
        }
        if words
            .iter()
            .all(|w| can_segment_into_vocab(w, &pieces, max_piece_chars))
        {
            if let Some(score) = score {
                words.push(score);
            }
            kept.push(words.join(" "));
        }
    }
    if kept.is_empty() {
        String::new()
    } else {
        kept.join("\n") + "\n"
    }
}

fn is_ascii_identifier_or_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '/' | '\\' | '.')
}

/// Replaces standalone ASCII/English terms only when surrounded by non-identifier/non-path
/// boundaries (and skips shell/CLI command contexts such as `netsh winhttp show proxy`).
fn replace_ascii_term_bounded(input: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut prefix_len = 0usize;
    while let Some(pos) = rest.find(from) {
        let abs_start = prefix_len + pos;
        let abs_end = abs_start + from.len();
        let prev = input[..abs_start].chars().next_back();
        let next = input[abs_end..].chars().next();
        let left_ok = prev.is_none_or(|c| !is_ascii_identifier_or_path_char(c));
        let right_ok = next.is_none_or(|c| !is_ascii_identifier_or_path_char(c));
        let in_cli_command = is_likely_cli_command_context(input, abs_start);
        out.push_str(&rest[..pos]);
        if left_ok && right_ok && !in_cli_command {
            out.push_str(to);
        } else {
            out.push_str(from);
        }
        rest = &rest[pos + from.len()..];
        prefix_len = abs_end;
    }
    out.push_str(rest);
    out
}

fn is_likely_cli_command_context(full: &str, abs_start: usize) -> bool {
    // Check whether the contiguous ASCII-command span preceding `abs_start` starts with a known
    // lowercase CLI command token (e.g. `netsh winhttp show proxy`, `git config ...`).
    let before = &full[..abs_start];
    let trimmed = before.trim_end_matches(' ');
    if trimmed.is_empty() {
        return false;
    }
    let last_segment = trimmed
        .rsplit(|c: char| {
            !c.is_ascii_alphanumeric() && !matches!(c, ' ' | '-' | '_' | '.' | '/' | '\\' | ':')
        })
        .next()
        .unwrap_or("")
        .trim();
    let mut words = last_segment.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    matches!(
        first,
        "netsh"
            | "ipconfig"
            | "sc"
            | "reg"
            | "dism"
            | "sfc"
            | "bcdedit"
            | "diskpart"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "git"
            | "curl"
            | "ssh"
            | "set"
            | "export"
    )
}

/// Cleans raw ASR output: removes redundant spaces around CJK punctuation and between CJK characters,
/// collapses spaced single uppercase letters (`D H C P` -> `DHCP`), and normalizes common IT repair
/// terms without mangling shell commands, identifiers, paths, or ordinary English words.
pub fn clean_transcript(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let is_cjk_punct = |c: char| {
        matches!(
            c,
            '，' | '。' | '？' | '！' | '、' | '：' | '；' | '（' | '）' | '《' | '》'
        )
    };
    let is_cjk = |c: char| ('\u{4E00}'..='\u{9FFF}').contains(&c);

    for (idx, &ch) in chars.iter().enumerate() {
        if ch == ' ' {
            let prev = idx.checked_sub(1).and_then(|i| chars.get(i)).copied();
            let next = chars.get(idx + 1).copied();
            let drop_space = match (prev, next) {
                (Some(p), _) if is_cjk_punct(p) => true,
                (_, Some(n)) if is_cjk_punct(n) => true,
                (Some(p), Some(n)) if is_cjk(p) && is_cjk(n) => true,
                _ => false,
            };
            if drop_space {
                continue;
            }
        }
        out.push(ch);
    }

    // Collapse isolated single ASCII uppercase letters separated by spaces (e.g. "D H C P" -> "DHCP")
    let tokens: Vec<&str> = out.split(' ').collect();
    let mut merged: Vec<String> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].len() == 1 && tokens[i].as_bytes()[0].is_ascii_uppercase() {
            let mut j = i;
            let mut acro = String::new();
            while j < tokens.len()
                && tokens[j].len() == 1
                && tokens[j].as_bytes()[0].is_ascii_uppercase()
            {
                acro.push_str(tokens[j]);
                j += 1;
            }
            if acro.len() >= 2 {
                merged.push(acro);
                i = j;
                continue;
            }
        }
        merged.push(tokens[i].to_owned());
        i += 1;
    }
    let mut text = merged.join(" ");

    const ASCII_BOUNDED_REPLACEMENTS: &[(&str, &str)] = &[
        ("big locker", "BitLocker"),
        ("bit locker", "BitLocker"),
        ("real tech", "Realtek"),
        ("Realtech", "Realtek"),
        ("SYS main", "SysMain"),
        ("sys main", "SysMain"),
        ("run book", "Runbook"),
        ("powershell", "PowerShell"),
        ("Powershell", "PowerShell"),
        ("bios", "BIOS"),
        ("wifi", "Wi-Fi"),
        ("Wifi", "Wi-Fi"),
        ("WiFi", "Wi-Fi"),
        ("Windows update", "Windows Update"),
        ("internet", "Internet"),
        ("proxy", "Proxy"),
    ];
    for (from, to) in ASCII_BOUNDED_REPLACEMENTS {
        text = replace_ascii_term_bounded(&text, from, to);
    }

    const CJK_REPLACEMENTS: &[(&str, &str)] = &[
        ("host文件", "hosts文件"),
        ("host 文件", "hosts 文件"),
        ("和弦被禁用", "核显被禁用"),
        ("主板自剪灯", "主板自检灯"),
        ("机械硬盘坏到", "机械硬盘坏道"),
        ("故障根音", "故障根因"),
        ("排账过程", "排障过程"),
        ("C 盘", "C盘"),
        ("U 盘", "U盘"),
    ];
    for (from, to) in CJK_REPLACEMENTS {
        text = text.replace(from, to);
    }
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_cjk_punctuation_acronyms_and_repair_terms() {
        assert_eq!(
            clean_transcript("帮我看看 C 盘 的 big locker 和 D H C P 配置， 再查一下 host 文件。"),
            "帮我看看 C盘的 BitLocker 和 DHCP 配置，再查一下 hosts 文件。"
        );
    }

    #[test]
    fn preserves_cli_commands_identifiers_and_ordinary_english_words() {
        for command in ["export proxy=http://127.0.0.1", "git proxy"] {
            assert_eq!(clean_transcript(command), command);
        }
        assert_eq!(
            clean_transcript("运行 netsh winhttp show proxy 看一下 http_proxy 和 symbiosis。"),
            "运行 netsh winhttp show proxy 看一下 http_proxy 和 symbiosis。"
        );
        assert_eq!(
            clean_transcript("请检查 bios 和 proxy 设置"),
            "请检查 BIOS 和 Proxy 设置"
        );
    }

    #[test]
    fn hotword_output_contains_only_checked_tokens() {
        let filtered = filter_hotwords_by_vocab(
            "AB :2.0 # note\nAB # comment\nAB :1.0 unchecked\nAB :nan",
            "▁AB -1\n",
        );
        assert_eq!(filtered, "AB :2.0\nAB\nAB :1.0\n");
    }

    #[test]
    fn filters_unsegmentable_hotwords_and_invalid_scores() {
        let vocab = "▁AB -1\n▁Bit -2\nLocker -3\n";
        let raw = "AB :2.0\nBA :2.0\nBitLocker :2.5\nDDR5 :2.0\nAB :nan\n";
        let filtered = filter_hotwords_by_vocab(raw, vocab);
        assert!(filtered.contains("AB :2.0"));
        assert!(filtered.contains("BitLocker :2.5"));
        assert!(!filtered.contains("BA"));
        assert!(!filtered.contains("DDR5"));
        assert!(!filtered.contains(":nan"));
    }

    #[test]
    fn generates_vocab_skipping_special_tokens() {
        let tokens = "<blk> 0\n<sos/eos> 1\n▁的 15\n";
        assert_eq!(generate_vocab_from_tokens(tokens), "▁的 -15\n");
    }
}
