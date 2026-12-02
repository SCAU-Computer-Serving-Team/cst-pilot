# 日志格式与接口契约

本文定义 `crates/cst-log` 落盘的分片文件命名、JSONL 顶层行结构、`8 KiB` 有界裁剪规则、宿主与 Web 接口及检索约定。日志规格见 [SPEC.md](SPEC.md)，上游八大域采集事件契约见 [../collect/API.md](../collect/API.md)。

## 分片文件命名规则

所有文件位于 `<data_dir>/logs/<YYYY-MM-DD>/` 下，文件名仅允许以下受控格式（清理器严格按此白名单识别）：

| 文件名格式 | 用途 |
|---|---|
| `desktop-<pid>.<seq>.jsonl` | `cst-pilot.exe` 运行实例第 `<seq>` 片日志（`<seq>` 从 `0` 递增，单片上限 `8 MiB`） |
| `server-<pid>.<seq>.jsonl` | `cst-server.exe` 运行实例第 `<seq>` 片日志 |
| `updater-<pid>.<seq>.jsonl` | `cst-updater.exe` 运行实例第 `<seq>` 片同步直写日志 |
| `web-<serverPid>.<seq>.jsonl` | `cst-server.exe` 代写的同源 Web 前端运行日志 |
| `crash-<role>-<pid>[.<seq>].jsonl` | 进程 Panic 观察钩子在已验证当日目录句柄下独占新建的独立崩溃记录文件（首条省略 `.<seq>`，同进程后续冲突自 `.1` 递增至 `.15`） |

## JSONL 顶层行结构与 `8 KiB` 裁剪规则

每行一个 UTF-8（无 BOM）紧凑 JSON 对象并以 `\n` 结尾，编码后整行上限 `8192` 字节（`8 KiB`）。单条记录超出 `8 KiB` 时，投影器按 `error.errorMessage` → `attributes` 大字符串字段 → `message` 顺序按 UTF-8 字符边界截断，保证输出合法 JSON 并在顶层附加 `logTruncated: true` 与 `originalBytes`（与业务工具自身的 `attributes.isTruncated` 严格区分）。

| 字段名 | 类型 | 必填 | 定义与取值约束 |
|---|---|---|---|
| `timestamp` | `string` | 是 | 事件发生时刻带本机时区偏移的毫秒级 RFC3339 时间戳 |
| `level` | `string` | 是 | `"debug"`、`"info"`、`"warn"`、`"error"`、`"fatal"` |
| `domain` | `string` | 是 | `"process"`、`"desktop"`、`"client"`、`"server"`、`"session"`、`"model"`、`"tool"`、`"lifecycle"`、`"diagnostic"` |
| `processName` | `string` | 是 | 实际写入进程角色：`"desktop"`、`"server"`、`"updater"` |
| `processId` | `number` | 是 | 实际写入进程的操作系统 PID（`u32`） |
| `processInstanceId` | `string` | 是 | 当前运行实例唯一短标识 |
| `eventOrigin` | `string` | 是 | `"native"`（原生进程产生）或 `"web"`（浏览器端上报经服务端代写） |
| `crateName` | `string` | 是 | 编译期 `env!("CARGO_PKG_NAME")` 子包名（外部库或前端为受控名如 `"gpui"`、`"web-frontend"`，未知填 `"unknown"`） |
| `modulePath` | `string` | 是 | 源码模块路径（Panic 无位置信息时填 `"unknown"`） |
| `eventName` | `string` | 是 | 稳定点分事件名（见 [../collect/API.md](../collect/API.md#八大域核心事件清单)；常规代码日志为 `"diagnostic.log"`；Panic 观察为 `"process.panic_observed"`） |
| `message` | `string` | 是 | 可读事件或异常说明 |
| `sessionId` | `string` | 否 | 关联对话会话 UUID |
| `gatewayRequestId` | `string` | 否 | 上游模型网关响应头请求号（仅限本地日志与遥测草稿使用，禁止上传远端遥测） |
| `httpRequestId` | `string` | 否 | 当次本机 HTTP 请求的 `X-CST-Request-Id`（`[A-Za-z0-9_-]{1,64}`） |
| `toolCallId` | `string` | 否 | 会话轮次内的工具调用标识 |
| `durationMs` | `number` | 否 | 单调时钟测量的动作持续毫秒数 |
| `logTruncated` | `boolean` | 否 | 仅当本行因超出 `8 KiB` 被日志投影器裁剪时置 `true`（同步附 `originalBytes: number`） |
| `attributes` | `object` | 否 | 对应 `eventName` 的具名结构化载荷 |
| `error` | `object` | 否 | `{ "errorKind": string, "errorCodeNamespace"?: string, "errorCode"?: string, "errorMessage": string }` |
| `panic` | `object` | 否 | 仅 `process.panic_observed` 携带：`{ "sourceLocation": string, "threadName": string, "payloadKind"?: "static_str" \| "string" \| "other" }`（不输出原始 Panic 载荷正文） |

单行记录示例：

```json
{"timestamp":"2026-12-02T21:05:10.112+08:00","level":"info","domain":"model","processName":"server","processId":18420,"processInstanceId":"srv_9f3a1c","eventOrigin":"native","crateName":"cst-kit","modulePath":"cst_kit::collect_bridge","eventName":"model.turn_end","message":"模型推理轮次完成","sessionId":"6bc5458b-d5b5-4266-84ec-d5e3c6e98672","gatewayRequestId":"202612022105089912","durationMs":2140,"attributes":{"provider":"cstoa","modelId":"deepseek-chat","thinkingLevel":"medium","firstDeltaMs":412,"inputTokens":4820,"outputTokens":396,"cacheReadTokens":3904,"cacheWriteTokens":0,"totalTokens":9120,"estimatedCost":null,"currency":"CNY","stopReason":"tool_use","contextTokens":9120,"contextWindowTokens":65536}}
{"timestamp":"2026-12-02T21:05:11.405+08:00","level":"warn","domain":"tool","processName":"server","processId":18420,"processInstanceId":"srv_9f3a1c","eventOrigin":"native","crateName":"cst-kit","modulePath":"cst_kit::storage::engine","eventName":"tool.execution_end","message":"存储扫描回退至并行目录遍历","sessionId":"6bc5458b-d5b5-4266-84ec-d5e3c6e98672","toolCallId":"call_09f1","durationMs":392,"attributes":{"toolName":"ls","toolScope":null,"argumentsSummary":{"path":"C:\\Program Files"},"volumePath":"C:\\","indexMode":"walk","fallbackReason":"not_elevated","isError":false,"isDegraded":true,"isTruncated":false,"resultBytes":2840}}
{"timestamp":"2026-12-02T21:05:14.009+08:00","level":"fatal","domain":"diagnostic","processName":"desktop","processId":16208,"processInstanceId":"app_4b81e0","eventOrigin":"native","crateName":"cst-tui","modulePath":"unknown","eventName":"process.panic_observed","message":"观测到线程未捕获 Panic","panic":{"sourceLocation":"crates/cst-tui/src/conversation.rs:859:38","threadName":"main","payloadKind":"string"}}
```

## 宿主接口与运行配置

### 1. 路径与过滤配置

| 接口 / 变量 | 说明 |
|---|---|
| `KitLayout::logs_dir(&self) -> PathBuf` | 返回 `<data_dir>/logs` |
| `KitLayout::daily_logs_dir(&self, local_date: &str) -> PathBuf` | 返回 `<data_dir>/logs/<YYYY-MM-DD>` |
| `CST_LOG` | 落盘过滤指令（`trace` 自动归并至 `debug`；非法片段忽略并回退默认 `info`，第三方 `hyper`、`reqwest`、`h2`、`rustls` 默认 `warn`）。不影响遥测输入 |

### 2. Rust 初始化与关闭接口（`crates/cst-log`）

```rust
pub enum FlushOutcome {
    Flushed,
    TimedOut { remaining_records: usize },
    ReadOnlyFallback,
    IoFailed,
}

pub struct LogOptions {
    pub process_role: ProcessRole,
    pub layout: KitLayout,
    pub retention_days: u16,              // 默认 14（容量优先）
    pub max_total_bytes: u64,             // 默认 256 * 1024 * 1024
    pub max_slice_bytes: u64,             // 默认 8 * 1024 * 1024
    pub max_queue_bytes: usize,           // 默认 8 * 1024 * 1024
    pub filter_override: Option<String>,  // 命令行显式 --log-filter 覆盖
    pub install_panic_observer: bool,     // 默认 true
    pub install_diagnostic_bridge: bool,  // 常驻二进制入口按需启用 tracing/log 桥接
}

impl LoggerHandle {
    pub fn init(options: LogOptions) -> (Arc<CollectionHub>, Self);
    pub fn init_sync(options: LogOptions) -> (Arc<CollectionHub>, Self);
    pub fn flush_and_close(&self, timeout: Duration) -> FlushOutcome;
    pub fn resume_accepting(&self);
    pub fn ring_snapshot(&self) -> Vec<String>; // 供只读介质诊断提取
    pub fn dropped_records(&self) -> u64;
}
```

### 3. Web 运行态上报路由契约（`POST /api/logs/web`）

- **鉴权与限额**：强制核验 `CallerIdentity::Web`、同源 `Origin`、`X-CST-Web-Request` 请求头与当前有效会话 Cookie epoch；读取请求体前限制最大 `8 KiB`，按会话 epoch 限流 `10` 条／秒。
- **服务端字段锁定**：仅接受 `level` 为 `"debug" | "info" | "warn" | "error"`（拒绝前端伪造 `"fatal"`）与受控 `eventName`（`web.unhandled_error`、`web.worker_state`、`web.api_failure`）；`processName`（`"server"`）、`eventOrigin`（`"web"`）与 `crateName`（`"web-frontend"`）由服务端固定注入，可选 `sessionId` 须通过存在性与格式校验。
- **防递归约定**：前端上报请求自身失败或返回 `429`/`503` 时静默丢弃，严禁再次触发 `web.api_failure`。

## AI 筛选约定

由于 JSON 对象字段顺序不做跨版本承诺，多条件组合查询统一采用结构化解析或独立单字段预筛（完整模板见 [.agents/skills/cst-logs/SKILL.md](../../.agents/skills/cst-logs/SKILL.md)）：

| 排查目标 | `ffgrep` 预筛路径 | 单条件正则 `pattern` |
|---|---|---|
| 当日全部告警、错误与 Panic 记录 | `<logs_dir>/<YYYY-MM-DD>` | `"level":"(warn\|error\|fatal)"` |
| 指定子包全部日志（如 `cst-tui`） | `<logs_dir>/<YYYY-MM-DD>` | `"crateName":"cst-tui"` |
| 单次本机跨进程 HTTP 请求配对 | `<logs_dir>/<YYYY-MM-DD>` | `"httpRequestId":"<请求号>"` |
| 单场会话全链路记录 | `<logs_dir>/<YYYY-MM-DD>` | `"sessionId":"<会话UUID>"` |
