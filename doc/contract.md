# 信息收集契约

本文定义 CST Pilot `0.2` 版本化遥测的字段语义、身份算法与隐私边界。传输协议见 [telemetry/API.md](telemetry/API.md)。

## 记录与在线状态边界

1. **会话快照（`type: "session"`）**：按回答结束（`agent_settled`）、每 30 秒定时、正常关闭与启动恢复保存并经双端独立队列上传至 CSTOA 与 `timserver_1`。同一实例共用 `recordId` 并递增 `revision`，服务端只保留最新有效快照，不重复累加。
2. **数值口径**：计数为非负整数，耗时单位为毫秒；缺失值用 `null` 或省略，禁止补 `0`。
3. **进程心跳（`heartbeat`）**：仅报告安装/环境标识、进程 `runId`、递增 `sequence`、活动态（`idle` / `busy` / `closed`）、最后活动时刻与当前快照版本数组，不含对话或工具正文。接收端超 90 秒无更新标记失联，不推断崩溃或推进时长。

## 公共与信封字段

| 归属 | 字段 | 含义 |
|---|---|---|
| 记录公共 | `v` / `type` / `recordId` | 协议版本 `"0.2"` / `"session"` / 去重主键 UUID |
| 记录公共 | `kitVersion` / `revision` / `final` | 发行版本（取自根目录 `VERSION`）/ 递增正整数版本 / 是否最终关闭态 |
| 上传信封 | `v` / `batchId` / `sentAt` | `"0.2"` / 批次 UUID / 客户端 ISO 8601 发送时刻 |
| 上传信封 | `records` / `heartbeat` | 最多 50 条、总请求体 ≤ 1 MiB（纯心跳允许 `[]`）/ 可选进程状态对象 |

凭据与签名只放 HTTP 请求头，不进入信封或记录正文。

## 身份来源与算法

`installationId`（UUID）与 32 字节随机 `identityKey` 首次运行时写入 `data/telemetry/identity.json`（`identityKey` 仅留本地）；只读介质无法落盘时标识保持 `null`。环境标识派生公式（原始 `MachineGuid` 不落盘、不上传）：

```text
message = UTF-8(JSON.stringify(["environment", MachineGuid.trim().toLowerCase()]))
environmentId = HMAC-SHA256(identityKey, message)
```

| 字段 | 来源 | 规则与边界 |
|---|---|---|
| `identity.installationId` | 客户端 | 同 U 盘换机保持不变；复制已初始化目录会继承同一 ID |
| `identity.environmentId` / `environmentSource` | 客户端 | 64 位小写十六进制（`"windows-machine-guid"`）或 `null`（WinPE / 不可用时为 `"unavailable"`）；不同工具包密钥独立，不跨工具包关联电脑，不采账户 SID |
| `mid` / `deviceId` | 服务端覆写 | 经 OA 内省确认的学号与设备 ID（安装签名上传为 `null`）；仅代表本次凭据持有人，不回填历史记录 |
| `receivedAt` / `ip` | 服务端覆写 | 首次接收 UTC ISO 8601 / 来源 IPv4 `/24` 网段 |

会话开始时固定 `identity` 与环境字段，后续快照与跨机恢复保持原值。

## 环境、模型与工具字段

| 分类 | 字段 | 口径说明 |
|---|---|---|
| 环境 | `os.{platform,name,version,displayVersion,arch,isPE}`、`runtime.{version,arch}`、`admin` | 系统内核、功能版本、原生架构、WinPE 标志、包版本与提权状态 |
| 模型 `models[]` | `provider`、`model`、`thinkingLevel`、`input`、`output`、`cacheRead`、`cacheWrite`、`totalTokens`、`cost`、`currency` | 按服务、模型与思考强度聚合；`cstoa` 的 `cost` 固定 `null`（真实消费另走 `cstoaBilling`），不同币种独立汇总不换算 |
| 工具 `tools[]` | `name`、`scope`、`calls`、`failures`、`degraded`、`truncated`、`totalMs`、`maxMs`、`resultBytes`、`entriesTotal`、`providers`、`modes` | 按 `name + scope` 聚合；`entriesTotal` 计 `runbook` 条目，`providers`/`modes` 计联网分布 |

## 不采集清单

禁止作为遥测字段上传：

- 用户输入、系统提示词、模型回复与思考正文
- 工具参数（文件路径、搜索词、URL、命令正文、BitLocker 恢复密码）与返回正文
- 会话标题、计算机名、Windows 用户名、账户 SID 与原始 `MachineGuid`
- 模型 APIKEY、OAuth 令牌与 `x-oneapi-request-id`（仅留本地草稿查账）
- 硬件序列号、U 盘序列号、MAC 地址、具体硬件型号与磁盘文件列表

**唯一正文例外**：`errors[].message` 保留最多 10 组高频模型报错原文，服务端接收满 180 天后自动清除。
