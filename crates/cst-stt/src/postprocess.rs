use std::collections::HashSet;

/// Built-in curated PC-troubleshooting and general technical hotwords (254 entries; all validated
/// to encode cleanly without `<unk>` against X-ASR-zh-en SentencePiece vocabulary, and A/B-tuned
/// across 3 rounds on 160 utterances to maximize technical term recall with 0 false positives on
/// ordinary Chinese).
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
pub const DEFAULT_IT_HOTWORDS: &str = "\
BitLocker :2.5
PowerShell :2.5
AppData :2.5
CredSSP :2.5
SysMain :2.2
Runbook :2.5
DISM :2.2
NTFS :2.0
exFAT :2.2
BCD :1.8
EFI :1.8
UEFI :2.0
BIOS :2.0
TPM :1.8
Defender :2.0
OneDrive :2.2
Registry :2.0
Regedit :2.2
WinRE :2.2
DirectX :2.2
WSL :2.0
Hyper V :2.0
macOS :2.2
Linux :2.0
Ubuntu :2.0
Debian :2.0
systemd :2.2
chmod :2.0
crontab :2.2
PowerToys :2.2
Rufus :2.0
Ventoy :2.2
NVMe :2.2
SATA :2.0
PCIe :2.2
PCIE :2.0
RAID :1.6
AHCI :2.2
VMD :2.0
SMART :1.8
SSD :2.0
HDD :2.0
CPU :1.8
GPU :1.8
NPU :2.2
VRAM :2.2
DRAM :2.8
DDR :2.0
XMP :2.0
HDMI :2.0
DisplayPort :2.2
Thunderbolt :2.2
USB :1.6
HID :2.0
Bluetooth :2.0
Wi-Fi :2.0
Realtek :2.2
Intel :1.8
AMD :1.8
NVIDIA :2.2
RTX :2.0
Ryzen :2.2
GeForce :2.2
Radeon :2.2
CUDA :2.2
Vulkan :2.2
OpenGL :2.2
ThinkPad :2.0
MacBook :2.0
DHCP :2.0
DNS :2.0
TCP :1.8
UDP :1.8
ICMP :2.0
ARP :1.8
NAT :1.8
VLAN :2.0
VPN :1.6
TUN :2.0
HTTP :1.8
HTTPS :2.0
TLS :2.0
SSL :2.0
SSH :2.0
SFTP :2.2
SMB :2.0
RDP :2.0
Proxy :2.0
Firewall :2.0
hosts :2.0
OAuth :2.2
JWT :2.0
API :1.8
SDK :1.8
GraphQL :2.2
gRPC :2.2
WebSocket :2.2
CORS :2.0
CDN :1.8
Cloudflare :2.2
Nginx :2.2
WireGuard :2.2
OpenVPN :2.4
Tailscale :2.2
ZeroTier :2.2
Clash :2.0
Mihomo :2.0
Wireshark :2.2
Fiddler :2.2
Postman :2.0
Git :1.6
GitHub :2.2
GitLab :2.2
Docker :2.0
Kubernetes :2.4
Python :2.0
Rust :1.8
TypeScript :2.2
JavaScript :2.2
React :2.0
Vue :1.8
Vite :2.6
FastAPI :2.2
Tailwind :2.2
Prisma :2.0
Supabase :2.2
Vercel :2.0
Wrangler :2.2
Cargo :2.0
npm :2.0
PNPM :2.4
conda :2.0
winget :2.2
curl :2.2
wget :2.0
ipconfig :2.2
ifconfig :2.2
netsh :2.2
netstat :2.2
tracert :2.2
nslookup :2.5
sfc :2.0
chkdsk :2.2
diskpart :2.2
bcdedit :2.2
robocopy :2.2
FFmpeg :2.2
UUID :2.0
GPG :2.0
VSCode :2.2
Cursor :2.0
Copilot :2.0
Chrome :2.0
Edge :1.8
Firefox :2.0
SQL :1.8
MySQL :2.2
PostgreSQL :2.4
SQLite :2.2
Redis :2.0
MongoDB :2.2
Kafka :2.0
JSON :2.0
YAML :2.0
TOML :2.0
XML :2.0
CSV :1.8
Markdown :2.0
LLM :2.0
MCP :2.0
RAG :2.4
ONNX :2.2
OpenAI :2.2
Anthropic :2.2
Claude :2.0
Gemini :2.0
DeepSeek :2.2
Ollama :2.2
PyTorch :2.2
TensorFlow :2.2
核 显 :1.6
独 显 :1.6
显 存 :1.8
排 障 :2.0
坏 道 :1.6
坏 块 :1.6
掉 盘 :2.0
蓝 屏 :1.6
黑 屏 :1.5
花 屏 :1.8
闪 退 :1.5
降 频 :1.6
限 频 :2.0
超 频 :1.6
跨 域 :1.6
死 锁 :1.6
自 检 灯 :2.0
实 时 保 护 :2.2
下 载 目 录 :2.0
注 册 表 :2.0
组 策 略 :2.0
环 境 变 量 :2.0
根 证 书 :2.0
证 书 校 验 :1.8
扩 展 坞 :2.0
无 线 网 :1.8
无 线 网 卡 :2.0
路 由 器 :2.0
交 换 机 :1.8
子 网 掩 码 :2.0
设 备 管 理 器 :2.0
任 务 管 理 器 :2.0
资 源 管 理 器 :2.0
事 件 查 看 器 :2.0
凭 据 管 理 器 :2.0
命 令 提 示 符 :2.0
磁 盘 管 理 :2.0
分 区 表 :2.0
引 导 分 区 :2.0
系 统 盘 :1.8
卷 影 复 制 :2.0
硬 件 加 速 :2.0
端 口 占 用 :2.0
端 口 转 发 :1.8
内 网 穿 透 :2.0
防 火 墙 :1.8
安 全 模 式 :2.0
恢 复 密 钥 :2.0
固 态 硬 盘 :2.0
机 械 硬 盘 :2.0
散 热 硅 脂 :2.0
驱 动 冲 突 :2.0
显 卡 驱 动 :1.8
网 卡 驱 动 :1.8
声 卡 驱 动 :1.8
固 件 升 级 :1.8
重 装 系 统 :2.0
双 系 统 :1.8
虚 拟 机 :1.8
系 统 映 像 :2.0
系 统 补 丁 :1.8
蓝 屏 转 储 :2.0
开 机 自 启 :1.8
自 启 动 项 :2.0
只 读 校 验 :2.0
内 核 隔 离 :2.0
虚 拟 化 :1.8
反 向 代 理 :2.0
负 载 均 衡 :2.0
数 据 库 :1.8
内 存 泄 漏 :2.0
堆 栈 溢 出 :2.0
断 点 调 试 :2.0
热 更 新 :1.8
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

    #[test]
    fn default_hotwords_are_well_formed_deduplicated_and_digit_free() {
        let mut seen = HashSet::new();
        let mut count = 0usize;
        for raw_line in DEFAULT_IT_HOTWORDS.lines() {
            let line = raw_line.trim();
            assert!(!line.is_empty(), "blank line in DEFAULT_IT_HOTWORDS");
            let mut parts = line.rsplitn(2, " :");
            let score_str = parts
                .next()
                .expect("every default hotword line must end with ` :score`");
            let phrase = parts
                .next()
                .expect("every default hotword line must contain phrase before ` :score`")
                .trim();
            assert!(!phrase.is_empty(), "empty phrase in {line}");
            assert!(
                !phrase.chars().any(|c| c.is_ascii_digit()),
                "X-ASR bpe.vocab has no ASCII digits; remove digits from {phrase}"
            );
            let score: f32 = score_str
                .parse()
                .unwrap_or_else(|_| panic!("invalid score in {line}"));
            assert!(
                score.is_finite() && (0.5..=5.0).contains(&score),
                "score out of safe range in {line}"
            );
            assert!(
                seen.insert(phrase),
                "duplicate hotword entry in DEFAULT_IT_HOTWORDS: {phrase}"
            );
            count += 1;
        }
        assert!(count >= 200, "expected expanded technical hotwords list");
    }
}
