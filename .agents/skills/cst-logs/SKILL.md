---
name: cst-logs
description: Inspect and filter CST-Pilot structured JSONL runtime logs under data/logs/YYYY-MM-DD/*.jsonl by severity level (warn, error, fatal), crateName source, domain, httpRequestId, sessionId, or eventName. Use whenever debugging a bug, crash, panic, slow or degraded tool, UI/TUI anomaly, HTTP/SSE error, or update failure in CST-Pilot.
---

# CST-Pilot 运行日志检索（cst-logs）

本项目的运行日志采用单行紧凑 UTF-8 JSONL（`.jsonl`）格式，按本机时区日期分目录、按运行实例分片存储，单片上限 `8 MiB`、单行上限 `8 KiB`，作为普通文件直接开放读取。完整契约见 `doc/log/API.md` 与 `doc/collect/API.md`。

## 1. 准确解析日志目录路径与探针行为

与 `cst_os::KitLayout` 路径优先级严格一致：

1. 先确定工具包根目录 `<root>`：若设置了 `CST_PILOT_ROOT` 取其值，否则取当前仓库或可执行文件所在根目录。
2. 再按优先级确定数据目录 `<data_dir>`：
   - 命令行显式 `--data-dir <path>` 优先级最高（绝对路径直接采用，相对路径解析为 `<root>/<path>`）。
   - 未传 `--data-dir` 时读取非空环境变量 `CST_PILOT_DATA_DIR`。
   - 两者均未设置时默认为 `<root>/data`。
3. 当日日志目录固定为 `<data_dir>/logs/<YYYY-MM-DD>/`。
4. **只读探针零写入**：`cst-pilot.exe`（`--help`、`--health-check`）、`cst-server.exe`（`--help`、`--key-fingerprint`、`--health-check`）与 `cst-updater.exe`（`--help`、`--key-fingerprint`）均在初始化日志前直接退出，不创建目录与分片。
5. **注意 `.gitignore` 影响**：仓库 `.gitignore` 忽略了 `/data/`。内置 `fffind` / `ffgrep` 已关闭 `.gitignore` 可直接扫描；外部终端使用 `rg` 时需显式传入 `data/logs/<YYYY-MM-DD>` 并附带 `--no-ignore-vcs`。

| 分片文件名模式 | 产生来源与覆盖内容 |
|---|---|
| `desktop-<pid>.<seq>.jsonl` | `cst-pilot.exe`：GPUI 窗口、DXBC 着色器、输入法状态、附件校验、帧卡顿、内置 TUI、客户端连接与发件箱 |
| `server-<pid>.<seq>.jsonl` | `cst-server.exe`：HTTP/SSE 路由、门禁、会话池、模型流（含 `firstDeltaMs`）、14 个开放工具及子阶段、安全守卫拦截、配置回退、认证与遥测 |
| `updater-<pid>.<seq>.jsonl` | `cst-updater.exe`：在线升级验签、文件替换事务与回滚（全程同步直写） |
| `web-<serverPid>.<seq>.jsonl` | `cst-server.exe` 代写（`eventOrigin: "web"`）：Web 前端未捕获错误、`SharedWorker` 状态与接口失败 |
| `crash-<role>-<pid>[.<seq>].jsonl` | 线程触发 Panic 时由独立钩子按已验证目录句柄独占新建的 `process.panic_observed` 崩溃记录（不含原始敏感载荷） |

## 2. 明确无简写顶层字段

- 时间、级别与域：`timestamp`、`level`（`"debug"` | `"info"` | `"warn"` | `"error"` | `"fatal"`）、`domain`
- 进程与来源：`processName`、`processId`、`processInstanceId`、`eventOrigin`（`"native"` | `"web"`）、`crateName`（编译期精确 Cargo 包名；无法归属的旧诊断填 `"unknown"`）、`modulePath`
- 事件与裁剪：`eventName`、`message`、`logTruncated`（超出 `8 KiB` 被裁剪时为 `true`）、`originalBytes`（裁剪前编码字节数）
- 链路与耗时：`sessionId`、`gatewayRequestId`、`httpRequestId`（当次本机 HTTP 请求跨进程配对号）、`toolCallId`、`durationMs`
- 载荷与异常：`attributes`、`error`（`{ errorKind, errorCodeNamespace?, errorCode?, errorMessage }`）、`panic`（`{ sourceLocation, threadName, payloadKind? }`）

> **双端请求配对提示**：默认 `CST_LOG=info` 下，`cst-server` 记录常规 API 的 `server.http_completed`，客户端 `client.http_roundtrip` 的 `2xx` 成功响应位于 `debug` 级（非 `2xx` 与网络错误位于 `warn` / `error` 级）。需逐跳比对成功请求耗时时，设置 `CST_LOG=info,cst-client=debug` 或 `--log-filter debug`。

## 3. 按分级与 `crateName` 排查顺序

固定按 `fatal`（先看 `crash-*.jsonl` 与致命错误）→ `error` → `warn` → `info` 顺序缩小范围：

| 故障表现 | 优先筛选的 `crateName` | 目标分片前缀 |
|---|---|---|
| 窗口、设置、着色器、图片超限被拒、渲染卡顿 | `cst-desktop`、`gpui` | `desktop-*.jsonl` |
| 内置终端排版、工具行、斜杠命令、终端崩溃 | `cst-tui`、`cst-desktop` | `desktop-*.jsonl`、`crash-desktop-*.jsonl` |
| 跨端状态不同步、水位线冲突、发件箱或 SSE 断连 | `cst-client`、`cst-server` | `desktop-*.jsonl` + `server-*.jsonl`（用 `httpRequestId` 配对） |
| 工具报错／降级／超时、`$MFT`／IOCTL 回退、`PathGuard`／SSRF 拦截 | `cst-kit` | `server-*.jsonl` |
| 模型流中断、网关错误、参数校验、压缩或配置损坏回退 | `pi-ai`、`pi-agent`、`pi-session`、`pi-runtime` | `server-*.jsonl` |
| 在线升级、验签或重启替换失败 | `cst-updater`、`cst-kit` | `updater-*.jsonl` + `server-*.jsonl` |

## 4. 标准检索方式

### 方式 A：单条件 `ffgrep` 预筛（不依赖 JSON 字段顺序）

- 查当日全部告警、错误与崩溃：`ffgrep({ path: "data/logs/<YYYY-MM-DD>", pattern: "\"level\":\"(warn|error|fatal)\"" })`
- 查指定子包：`ffgrep({ path: "data/logs/<YYYY-MM-DD>", pattern: "\"crateName\":\"cst-kit\"" })`
- 查单场会话：`ffgrep({ path: "data/logs/<YYYY-MM-DD>", pattern: "\"sessionId\":\"<会话UUID>\"" })`

### 方式 B：PowerShell 多条件结构化过滤（容忍异常尾行并标注文件与行号）

```powershell
$root = if ($env:CST_PILOT_ROOT) { $env:CST_PILOT_ROOT } else { (Get-Location).Path }
$dataDir = if ($env:CST_PILOT_DATA_DIR) {
  if ([IO.Path]::IsPathRooted($env:CST_PILOT_DATA_DIR)) { $env:CST_PILOT_DATA_DIR } else { Join-Path $root $env:CST_PILOT_DATA_DIR }
} else { Join-Path $root 'data' }
$dayDir = Join-Path $dataDir ("logs/" + (Get-Date -Format 'yyyy-MM-dd'))

Get-ChildItem -Path $dayDir -Filter '*.jsonl' -File -ErrorAction SilentlyContinue | ForEach-Object {
  $file = $_.Name; $lineNo = 0
  Get-Content -LiteralPath $_.FullName -Encoding UTF8 | ForEach-Object {
    $lineNo++
    try {
      $rec = $_ | ConvertFrom-Json -ErrorAction Stop
      if ($rec.level -in @('warn', 'error', 'fatal')) {
        [pscustomobject]@{
          File = "$file`:$lineNo"; Time = $rec.timestamp; Level = $rec.level
          Crate = $rec.crateName; Event = $rec.eventName; Ms = $rec.durationMs
          Message = $rec.message; Err = $rec.error.errorMessage; Panic = $rec.panic.sourceLocation
        }
      }
    } catch {
      [pscustomobject]@{ File = "$file`:$lineNo"; Time = ''; Level = 'CORRUPT_TAIL'; Crate = ''; Event = ''; Ms = $null; Message = $_; Err = ''; Panic = '' }
    }
  }
} | Format-Table -AutoSize
```
