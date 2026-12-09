---
name: files
description: files 本地读取与检索：read 分页读文本与图片、fffind 找路径、ffgrep 搜大日志。Use when 读取配置文件/日志/截图、跨盘找文件或在大日志中搜关键字。
---

# files（read / fffind / ffgrep）

## 选型与完成判据

| 工具 | 用途 | 关键机制与完成判据 |
|---|---|---|
| `read` | 读已知路径文本或图片 | 支持 UTF-8 与带 BOM 的 UTF-16 LE/BE；无 BOM 的 UTF-16 按开头字节估测。单次默认 `limit: 2000` 并受 `50 KiB` 约束，分页仍会扫描全文，仅当 `nextOffset` 存在时传 `offset: nextOffset` 续读；`firstLineExceedsLimit: true` 且无 `nextOffset` 时禁止重试。含二进制空字节直接报错。支持 PNG/JPEG/GIF/WebP/BMP（<= 20 MiB），无视觉能力时严禁猜测画面内容 |
| `fffind` | 全电脑（`path: "*"`）或指定目录找路径 | `kind: "dir"` 不可与 `ext`、`minSizeMiB`/`maxSizeMiB` 或 `sortBy: "size"` 同传。返回 `matches[].path` 统一为正斜杠绝对路径；零命中时核对 `partialRoots`/`skippedRoots` |
| `ffgrep` | 指定目录或单文件正则/字面搜索 | 行尾含 `\r`/空格时正则 `$` 改写 `\s*$`。目录模式跳过 >10 MiB 单文件（计入 `skippedLargeFiles`），需对大日志单文件直调 `ffgrep`（支持 UTF-8/UTF-16/GB18030 流式扫 256 MiB，单行上限 8 KiB） |

## 超时与访问红线

- `fffind` / `ffgrep` 默认 `timeoutSec: 30`（上限 `180`），全电脑 `path: "*"` 时各卷独立计时。普通权限全盘遍历、万级深目录或百 MiB 大日志流式检索若触发 `"timeout"`，主动调高 `timeoutSec`（`90`/`180`）并用 `include`/`exclude`（尾 `/` 剪枝）或 `modifiedWithinHours` 收窄范围。
- 拒读 UNC、网络盘、未驻留云文件、NTFS 备用数据流、`.state/` 及工具包敏感配置（`auth.json`、`models.json`、`identity.json` 等）与其链接别名。
