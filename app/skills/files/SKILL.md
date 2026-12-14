---
name: files
description: files 本地文件读取与检索：read 分页读文本与图片、fffind 找路径、ffgrep 搜大日志。Use when 读取配置或日志、查看截图、跨盘找文件或在大日志中搜关键字。
---

# files（read / fffind / ffgrep）

本地文件只读工具集，参数定义见各工具 Schema。所有工具均拒绝网络路径（UNC 与映射盘）、未驻留云占位文件、符号链接、NTFS 备用数据流，以及 `.state/` 和工具包凭据目录与其链接别名。

## 选型与真实能力边界

| 工具 | 适用场景 | 易踩边界与防误判 |
|---|---|---|
| `read` | 读已知路径文本或图片 | 支持 UTF-8 与带 BOM 的 UTF-16 LE/BE。无 BOM UTF-16 仅探测前 512 字节且要求含 ASCII 字符（纯中文无 BOM UTF-16 与 UTF-32 BOM 会报含 NUL 字节）。GBK 等非 UTF-8 文本以替换字符降级解码并置 `encodingDegraded: true`。仅当 `nextOffset` 存在时续读，`firstLineExceedsLimit: true` 且无 `nextOffset` 时禁止重试。图片须 `<= 20 MiB`，BMP 须保留 `.bmp` 扩展名，损坏图片返回 `imageAttached: false` + `degraded: true`（不抛错）。无视觉模型时附省略提示，严禁猜测画面。`codemode` 内单次放宽至 `2 MiB / 20,000 行`（单脚本累计 `16 MiB`） |
| `fffind` | 全电脑（`path: "*"`）或指定目录找路径 | **无 `include` 参数**，按名或后缀过滤用 `pattern`/`ext`，排除目录用 `exclude` 尾 `/` 剪枝。`path` 禁内嵌通配符和相对路径（如 `C:foo`）。管理员本地 NTFS 优先走 `$MFT`+USN，非提权遍历会延后 `Windows/`/`AppData/`/`ProgramData/`/`node_modules/` 等目录。无过滤条件时按路径字典序返回前 `limit` 条。零命中或截断须核对 `truncatedReason`/`partialRoots`/`skippedRoots`/`degraded`（策略拒绝项不计入 `skipped`） |
| `ffgrep` | 指定目录或单文件搜文本 | `path` 禁 `"*"`，单文件模式禁传 `include`/`exclude`。**仅支持 UTF-8、带 BOM 的 UTF-16 LE/BE 与 GB18030**（无 BOM UTF-16 视为二进制：目录模式静默跳过，单文件模式报错）。正则默认不区分大小写，`literal: true` 默认智能大小写，CRLF 行尾已自动剥离单个 `\r`。**超过 `8 KiB` 的单行会整行跳过且不匹配**（如压缩单行 JSON），须改用 `read`。单次调用总读取预算 `256 MiB`（目录模式共用，大于 `256 MiB` 的单文件仅扫前 `256 MiB` 前缀） |

## 报错原因与恢复

| 报错 / 信号 | 真实原因 | 正确处置 |
|---|---|---|
| `timeout` / `truncatedReason: "timeout"` | 非提权全盘、深目录或百 MiB 大日志超出默认 30s | 调高 `timeoutSec`（`90`/`180`），并用 `exclude`（尾 `/` 剪枝）、`modifiedWithinHours` 或缩小 `path` 重查。`ffgrep` 目录模式另可加 `include` |
| `正则表达式语法无效` / `不支持环视或反向引用` | 路径反斜杠、方括号未转义，或使用了 `(?=...)`/`\1` | 纯文本搜索改设 `literal: true`。复杂条件改用普通正则或在 `codemode` 内二次过滤 |
| `truncatedReason: "line_limit"` / 提示跳过 `> 8 KiB` 长行 | 目标为单行压缩日志或超长 JSON，`ffgrep` 整行跳过不匹配 | 严禁据此判定关键词不存在，改用 `read` 读取对应行 |
| `包含二进制空字节` / `未本地驻留的云占位文件` | 命中二进制文件、UTF-32/纯中文无 BOM UTF-16，或 OneDrive 云占位文件 | 二进制文件改用 `ls`/`fffind` 核查体积与元数据。云文件提醒队员确认是否需本地下载 |
| `权限拒绝` / `不支持符号链接` | 命中工具包凭据、`.state/` 或受限符号链接与重解析点 | 立即停止尝试读取该路径，改查真实业务目录 |
