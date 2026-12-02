# 信息收集接口与事件契约

本文定义 `crates/cst-collect` 的受控词典、统一事件信封、相关性标识模型、八大域事件契约及订阅接口。采集规格见 [SPEC.md](SPEC.md)，纯内存分层见 [ARCHITECTURE.md](ARCHITECTURE.md)。

## 命名与单位准则

1. **全称命名与受控通用词典**：除业界固定标准词（`Id`、`Http`、`Url`、`Os`、`Cpu`、`Gpu`、`Dpi`、`Sse`、`Uac`、`Wmi`、`Mft`、`Tui`、`Gui`、`Cwd`）外，其余字段全部使用完整英文单词（如 `timestamp`、`processName`、`processId`、`crateName`、`modulePath`、`thinkingLevel`、`firstDeltaMs`、`durationMs`），禁用 `ts`、`pid`、`msg`、`err`、`ver` 等简写。
2. **时间、长度与像素口径明确**：
   - `timestamp` 为事件发生时刻带本机时区偏移的毫秒级 RFC3339 字符串；`durationMs` 与 `firstDeltaMs` 均由单调时钟（`Instant`）测量，无法观测时填 `None`（序列化省略或 `null`，禁止填 `0`）。
   - `*Bytes` 固定指 UTF-8 或原始二进制字节数；`*Chars` 固定指 Unicode 标量值（`char`）个数；窗口宽高固定指逻辑像素（`LogicalPixels`）。
3. **编译期精确来源与代写来源分离**：Rust 侧通过宏注入 `env!("CARGO_PKG_NAME")` 作为 `crateName`；Web 前端经服务端代写时固定填 `processName = "server"`、`eventOrigin = "web"`、`crateName = "web-frontend"`。

## 事件域与订阅接口

```rust
#[repr(u16)]
pub enum EventDomain {
    Process   = 1 << 0, // 进程启停、公开系统环境、异构 DPI、字体、单实例锁
    Desktop   = 1 << 1, // GPUI 窗口、DXBC 管线、输入法状态、附件校验、帧尖峰、内置 TUI
    Client    = 1 << 2, // 服务发现、UAC 提权、X-CST-Request-Id、双路 SSE、水位线与发件箱
    Server    = 1 << 3, // HTTP 路由与鉴权拒收、通道门禁、ActivityGate、会话池、收件箱、搜索与导出
    Session   = 1 << 4, // 会话启停/reload、输入、turn_start、agent_start/settled、分支、压缩、复查
    Model     = 1 << 5, // 模型选择、请求开始、重试尝试、响应头、firstDeltaMs、轮次完成与错误
    Tool      = 1 << 6, // 工具参数校验、执行起止、PathGuard/SSRF/BitLocker 门禁、内部子通道
    Lifecycle = 1 << 7, // 配置加载/冲突/损坏回退、资源/MCP、认证刷新、在线升级、遥测投递、Web 事件
}

pub enum EventOrigin {
    NativeProcess,
    WebFrontend,
}

pub trait EventSubscriber: Send + Sync + 'static {
    fn filter(&self) -> SubscriptionFilter;
    fn on_collected_event(&self, event: &CollectedEvent);
}
```

## 统一事件信封（`CollectedEvent`）

| 字段（序列化 camelCase） | Rust 类型 | 必填 | 定义 |
|---|---|---|---|
| `timestamp` | `String` | 是 | 事件发生时的本机时区毫秒级 RFC3339 时间戳 |
| `domain` | `EventDomain` | 是 | 八大采集域之一（小驼峰／小写字符串） |
| `level` | `SeverityLevel` | 是 | `"debug"` \| `"info"` \| `"warn"` \| `"error"` \| `"fatal"` |
| `processName` | `ProcessRole` | 是 | 实际运行进程角色：`"desktop"` \| `"server"` \| `"updater"` |
| `processId` | `u32` | 是 | 实际运行进程的操作系统 PID |
| `processInstanceId` | `&'static str` / `String` | 是 | 当前进程启动时生成的短随机实例标识，区分 PID 复用与多实例并存 |
| `eventOrigin` | `EventOrigin` | 是 | `"native"`（默认）或 `"web"`（服务端代写的浏览器事件） |
| `crateName` | `&'static str` | 是 | `env!("CARGO_PKG_NAME")` 精确子包名（外部库或 Web 为受控标识如 `"gpui"`、`"web-frontend"`） |
| `modulePath` | `&'static str` / `String` | 是 | 源码模块路径 |
| `eventName` | `&'static str` | 是 | 稳定点分事件名 |
| `message` | `String` | 是 | 可读事件说明 |
| `sessionId` | `Option<String>` | 否 | 关联对话会话 UUID |
| `gatewayRequestId` | `Option<String>` | 否 | 上游模型网关响应头请求号（如 `x-oneapi-request-id`） |
| `httpRequestId` | `Option<String>` | 否 | 本机当次 HTTP 请求的 `X-CST-Request-Id`（`[A-Za-z0-9_-]{1,64}`） |
| `toolCallId` | `Option<String>` | 否 | 会话轮次内的工具调用标识 |
| `durationMs` | `Option<u64>` | 否 | 单调时钟测量的动作持续毫秒数 |
| `attributes` | `CollectedPayload` | 否 | 按 `eventName` 严格定义的具名结构化载荷 |
| `error` | `Option<ErrorDetail>` | 否 | `{ errorKind: String, errorCodeNamespace?: String, errorCode?: String, errorMessage: String }` |

## 八大域核心事件清单

| 采集域 | 标准 `eventName` | 生产位置与核心 `attributes` 字段 |
|---|---|---|
| `Process` | `process.start`、`process.environment_ready`、`process.display_changed`、`process.font_loaded`、`process.single_instance_result`、`process.stop` | 各二进制入口与 `cst-os`：`kitVersion`、`isAdmin`、`rootDir`、`dataDir`、`osPlatform`、`osName`、`osVersion`、`osDisplayVersion`、`osArch`、`isWindowsPe`、`logicalWidth`、`logicalHeight`、`dpiScale`、`fontSource`、`wakeupOutcome`、`exitReason`、`stopOrigin` |
| `Desktop` | `desktop.window_ready`、`desktop.view_switched`、`desktop.shader_pipeline_state`、`desktop.ime_state_changed`、`desktop.attachment_rejected`、`desktop.frame_stall`、`desktop.settings_changed`、`tui.command_executed`、`tui.viewport_resized`、`tui.layout_stall` | `cst-desktop`（含接收 `cst-tui` 返回事件）：`activeView`（`gui`/`tui`）、`logicalWidth`、`logicalHeight`、`shaderName`、`pipelineState`（`ready`/`paused`/`device_lost`/`software_fallback`）、`fallbackReason`、`rejectReason`、`attachmentBytes`、`frameDurationMs`、`settingKey`、`commandName`、`columns`、`rows` |
| `Client` | `client.discovery_checked`、`client.server_spawned`、`client.uac_elevation`、`client.http_completed`、`client.sse_state`、`client.watermark_conflict`、`client.outbox_receipt` | `cst-client/{bootstrap,http,sse,runtime}.rs`：`discoveryOutcome`、`serverPort`、`elevationResult`、`sseStream`（`app`/`session`）、`connectionState`、`reconnectAttempt`、`replayGapCount`、`incomingRevision`、`localWatermark`、`receiptStatus` |
| `Server` | `server.http_completed`、`server.http_rejected`、`server.channel_mode_changed`、`server.activity_gate_blocked`、`server.pool_evicted`、`inbox.state_changed`、`search.query_completed`、`export.stage_completed` | `cst-server` 与 `cst-search`：`httpMethod`、`routePath`（已剥离敏感查询参数）、`httpStatus`、`rejectReason`、`channelMode`、`activeAppConnections`、`blockedOperation`、`inboxStatus`、`queryChars`、`matchedSessionCount`、`exportStage`、`exportFormat`、`artifactPath` |
| `Session` | `session.start`、`session.end`、`session.load_recovered`、`session.input`、`session.turn_start`、`session.agent_start`、`session.agent_settled`、`session.branch_switched`、`session.compaction_end`、`session.startup_reconciled` | `cst-kit` 会话桥接（对齐 `pi-session` 全部 11 入口）：`channel`、`sessionGeneration`、`startReason`、`endReason`、`cwd`、`inputSource`、`inputChars`、`attachmentCount`、`contextEntryCount`、`tokensBeforeCompaction`、`triggeredByOverflow`、`compactionOutcome`（`completed`/`skipped`/`failed`）、`reconciledTarget` |
| `Model` | `model.request_start`、`model.attempt_completed`、`model.response_headers`、`model.first_delta`、`model.turn_end` | `cst-kit` 桥接与 `pi-ai` 可选重试回调：`provider`、`modelId`、`thinkingLevel`、`attemptIndex`、`httpStatus`、`firstDeltaMs`、`deltaKind`、`inputTokens`、`outputTokens`、`cacheReadTokens`、`cacheWriteTokens`、`totalTokens`、`estimatedCost`、`currency`、`stopReason`、`contextTokens`、`contextWindowTokens` |
| `Tool` | `tool.validation_failed`、`tool.execution_start`、`tool.execution_end`、`tool.substage_completed`、`tool.guard_rejected`、`tool.ssrf_blocked`、`tool.bitlocker_prompt` | `cst-kit/{kit,tools,diagnostics,storage,bitlocker,runbook}`：`toolName`、`toolScope`、`argumentsSummary`（零恢复密码）、`substageName`、`volumePath`、`indexMode`、`fallbackReason`、`queueWaitMs`、`unreadableCount`、`scanTruncated`、`encodingCounts`、`guardPolicy`、`blockedHost`、`promptAction`、`isError`、`isDegraded`、`isTruncated`、`resultBytes`、`deliveredItemCount`、`runbookPath` |
| `Lifecycle` | `lifecycle.config_loaded`、`lifecycle.config_corrupt_fallback`、`lifecycle.config_conflict`、`lifecycle.resource_loaded`、`auth.oauth_step`、`auth.token_refreshed`、`auth.connection_tested`、`update.phase_changed`、`update.probe_completed`、`update.transaction_step`、`telemetry.flush_completed`、`web.unhandled_error`、`web.worker_state`、`web.api_failure` | `pi-runtime`、`cst-kit`、`cst-updater` 与 `/api/logs/web`：`configFile`、`resourceKind`、`provider`、`testPassed`、`updatePhase`、`targetVersion`、`probeExitCode`、`downloadedBytes`、`archiveBytes`、`backupCount`、`endpointHash`、`acceptedCount`、`workerShardCount`、`routePath` |
