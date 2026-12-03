# 使用情况遥测规格

`telemetry` 模块在宿主进程内采集会话级聚合统计，并将会话快照同时上传至 CSTOA 与 `timserver_1` 两个独立接收端（本地运行日志由 [log](../log/SPEC.md) 消费上游 [collect](../collect/SPEC.md) 独立落盘）。字段定义与隐私边界以 [../contract.md](../contract.md) 为准，内部架构见 [ARCHITECTURE.md](ARCHITECTURE.md)，协议与接口见 [API.md](API.md)，部署运维见 [OPERATIONS.md](OPERATIONS.md)。

## 启停与运行条件

| 条件 | 行为要求 |
|---|---|
| `telemetry.json` 中 `enabled=true` | 绑定当前宿主实例的 11 个会话与请求钩子累计会话指标。在回答结束、定时检查、正常关闭与启动恢复时持久化快照并入队上传 |
| `enabled=false` | 远端遥测挂载后零开销静默：读取开关返回 `None` 后，不创建 `Owner` 管道、不探测或读取 `MachineGuid` 与 `identity.json`、不读写 `data/telemetry/`、不注册遥测回调、不发起任何遥测网络请求 |
| 存在有效上传服务商 OAuth 令牌 | 按 `config.authProvider` 读取凭据，优先以 Bearer 令牌上传（`0.2` 同步附安装签名），服务端经 OA 内省填充上传者 `mid` 与 `deviceId` |
| 未登录、令牌过期或被拒（401/403） | 自动回退本地安装密钥（Ed25519）签名上传。两端首次验签通过后永久绑定该 `installationId` 的公钥 |
| 网络故障或接收端 429/5xx | 快照保留在各端独立持久队列中，后续定时检查、唤醒或重启后自动补发。过期纯心跳直接丢弃 |
| 队列容量与单条体积 | 每端最多保留 200 条不同实例记录，超限时丢弃最旧记录。单条 JSON 超过 1 MiB 时不入队。单批发送上限为 900 KiB，队首超限记录隔离保存后移出队列 |

## 原有姿态保持与钩子对接规则

与 `collect` / `log` 并存期间，遥测保持既有输入钩子、注入时钟与输出快照字节级一致（不受 `CST_LOG` 或日志队列影响）：

1. **检查点与结算触发链**：`on_before_provider_headers`、`on_after_provider_response` 与边界 `on_turn_end` 同步冻结状态并更新未封存恢复草稿（`checkpoint`，不入发送队列）；`turn_start` 用遥测注入 `Clock` 记录轮次起点以累计 `activeMs`；`agent_start` 置活跃心跳 `busy = true`；`agent_settled` 置 `busy = false`，先执行 `submit()` 入队，仅在任务成功后异步启动排他门闩保护的 `settle_billing()` 查询 CSTOA 账单（扣点更新后再次入队新 `revision`）。30 秒定时检查按指纹（排除 `revision`/`endedAt`/`durationMs`）判定实质变化后入队。
2. **实例持续累计、重载复用与非空判定**：同一 `sessionId` 触发扩展 `reload` 时复用当前实例不切新 `recordId`；触发 `new`/`resume`/`fork` 时按对应原因定稿旧实例，其余异常切换按 `"crash"` 定稿。只要 `prompts > 0`、`turns > 0` 或存在至少一次针对 `"cstoa"` 的模型请求尝试（无论是否已确认扣点），即视为活跃实例；三者全空时关闭不产生记录。
3. **受控时钟、后台单次环境准备与身份独占**：事件时刻、快照时间（秒级输出）与上传签名统一取 `TelemetryOptions` 注入的 `Clock`（调度与关闭预算取 `tokio::time::Instant`）。每个 `TelemetryService` 在后台准备阶段单次捕获 `EnvironmentSource` 与 `VERSION`（显式注入优先，缺失为空字符串），启动恢复直接沿用旧草稿保存的环境与版本。`identity.json` 与基于域分隔 JSON 字节的 `environmentId`（算法见 [../contract.md](../contract.md#客户端匿名标识)）由遥测内部独占。
4. **控制面关闭屏障与非阻塞 `Drop`**：`SessionShutdown`、`KitSession::finalize_telemetry` 与 `KitHost::shutdown` 维持显式可 `await` 关闭定稿流程（同服务共享 5 秒等待与 4.5 秒查账预算，本地落盘任务可在调用方超时返回后继续完成）；宿主 `Drop` 仅在存在当前 Tokio 运行时时非阻塞安排 `finalize("crash")`，严禁 `block_on`。
5. **错误原文契约与精确统计保真**：遥测直接读取原始未截断助手错误原文聚合前 10 组（遵循 [../contract.md](../contract.md#不采集清单) 唯一正文例外，禁止消费经日志 `8 KiB` 裁剪后的数据）；固定对服务商 `"cstoa"` 登记 `x-oneapi-request-id` 查账（不上传该请求号）；完整保留无响应 `Error` 计入 `networkErrors`、`incompleteUsageTurns` 判定、纯文本块 `resultBytes`、容量上限及 `float_roundtrip` 精确浮点往返。

## 统计口径与保留期

| 维度 | 统计规则 |
|---|---|
| 会话时间与原因 | `startedAt` 至本次快照截止 `endedAt` 为 `durationMs`，各轮 `turn_start` 至 `turn_end` 累加为 `activeMs`。开始原因取 `startup/new/resume/fork/reload`，结束原因取 `quit/new/resume/fork/reload/delete/crash`（活跃快照 `endReason=""`） |
| 身份与环境固定 | `identity`、`os`、`runtime`、`admin` 在会话启动时固定快照。U 盘换机补发保持原机器环境不变 |
| 模型用量 | 按 `provider + model + thinkingLevel` 聚合（最多 32 项）。缺少 usage、`totalTokens=0` 或以 `error/aborted` 结束的轮次计入 `incompleteUsageTurns` |
| CSTOA 扣点 | `cstoaBilling` 按网关响应头 `x-oneapi-request-id` 向 OA 账单接口查询本人请求扣点，成对记录观察请求数 `requests`、已确认数 `settledRequests` 与确认总额 `quotaPoints`。无任何已确认账单时 `quotaPoints=null` |
| 上下文与工具 | 记录压缩次数、压缩前总 token、溢出触发次数与压缩失败数，同时记录上下文峰值及对应窗口。工具按 `name + scope` 聚合（最多 512 项），同次调用每项指标至多计 1 次 |
| 错误与报错原文 | 统计非 2xx 状态码分布 `providerErrors`、无响应 `networkErrors` 与 `aborted`。按原文分组降序保留最多 10 组 `errors[].{message, count}` |
| 服务端保留期 | 会话统计、身份与每日汇总长期保留。`sessions.payload.errors` 满 180 天清除原文。上传日志 `uploads` 与运行在线状态 `process_runs` 满 90 天删除 |

## 本地持久化并发

同一数据目录的多进程写入通过兼容 FAT32/exFAT 的跨进程目录锁串行执行。未取得目录锁并完成进程所有者登记前，不执行任何本地遥测文件写入。

## 验收条件

- 同一会话连续多轮提问触发多次 `0.2` 快照上传后，双端数据库中会话实例数保持为 1，累计 token、工具调用与账单扣点准确更新为最新 `revision`。
- 一端超时或断网时另一端独立入库确认，恢复后待发队列精确补发，网络在途的旧版本 `ack` 不误删发送期间产生的新版本。
- 进程强杀后重启准确恢复残留草稿并标为 `crash`。跨机移动或本机 PID 碰撞时不误跳过已终止实例，也不覆盖本机存活进程持有的草稿。
