---
name: eventlog
description: eventlog 事件日志查询：近期告警、开关机与蓝屏、应用崩溃、服务故障、磁盘事件、安全审计、自定义查询与原文。Use when 排查异常重启、蓝屏、闪退、服务启动失败或磁盘报错。
---

# eventlog

只读 Windows 事件日志工具（`{ "<scope>": { ... }, "elapsedMs": N }`），超时上限 30 秒，失败时缩小 `hours` 或改用 `query` 指定 `logName` 与 `ids`。

## 场景与预设范围

| `scope` | 通道与内置条件 | 完成判据与防误判 |
|---|---|---|
| `recent` | `System` + `Application` 的 `warn`/`error` | 方向不明时初筛；注意高刷事件可能冲刷 `System` 通道 |
| `boot` | `System`：ID `12,13,6005,6006,6009,41,6008,1001,1074,19,7045` 或 `WHEA-Logger`（`kind: "unexpected"` 仅 `41,6008`；`"bluescreen"` 仅 `1001`/WHEA） | 7045 为装新服务，19 可能是更新或硬件，须看 `provider` 与 `msg` |
| `crash` | `Application`：`Application Error/1000`、`.NET Runtime/1026`（Error），及 `WER/1001`、`Hang/1002`、`SideBySide/33,35` | 剔除无关 WER 噪音，按 `app` 聚合故障模块与异常代码 |
| `service` | `System`：`Service Control Manager` 18 个失败 ID（7000–7043） | 支持 `name` 过滤 |
| `disk` | `System`：ID `7,11,50,51,55,98,129,140,153,157` | 核对盘符与控制器告警 |
| `security` | `Security`：4624/4625/4740（需管理员；普通权限返回 `admin: false`、`degraded: true`） | 非管理员不查该通道，不把空列表判为无异常 |
| `query` | 自定义通道（默认 `System`）与 `ids`/`provider`/`level`/`msg` | 预设未覆盖时使用（如 `Setup`、`TaskScheduler`） |
| `detail` | 必传 `logName`，再从 `recordId` 和 `id` 中选一项（单条原文上限 20,000 字） | 出现 `msgTruncated` 或 `outputTruncated` 不可声称已读完整原文 |

## 口径与截断判读

- **环形日志覆盖（`coverageTruncated`）**：当通道现存最早事件晚于请求起点（如高频 WHEA 刷屏顶掉旧记录），返回 `coverageTruncated: true`、`channelCoverage[]` 与 `degraded: true`。此时空结果或短跨度仅说明历史已丢失，**严禁**断言“过去几天无异常”或“故障刚突发”。
- **`noMatch: true`**：仅在无报错、无不可读、未截断、通道留存覆盖完整窗口且 `total === 0` 时成立。
- **`countsTruncated: true`**：仅收录了最先遇到的 100 个 `(provider, id)` 组，不代表已收齐最高频项，需缩小 `hours` 重查。
- **时区与截断**：`events[].time` 为本机时区 RFC3339，`msg` 列表预览限 200 字；`scanTruncated: true`（触及 10 万条上限）或 `unreadable > 0` 均置 `degraded: true`。
