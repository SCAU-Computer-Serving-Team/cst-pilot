# 运行日志规格

`log` 模块（`crates/cst-log`）作为信息收集系统（[collect](../collect/SPEC.md)）的全域下游消费者，同时接管代码级诊断输出与 Panic 观察通道，负责本地结构化日志可靠落盘与排障检索。本地日志面向真实排障不做严格业务脱敏，跨网上传的隐私裁剪与匿名化由远端遥测模块（[telemetry](../telemetry/SPEC.md)）承担。内部架构见 [ARCHITECTURE.md](ARCHITECTURE.md)，JSONL 行契约与接口见 [API.md](API.md)。

## 存储布局与并发隔离要求

| 项目 | 规格要求 |
|---|---|
| 日期目录归档 | 统一存放在 `<data_dir>/logs/<YYYY-MM-DD>/` 下（默认 `data/logs/<YYYY-MM-DD>/`，支持 `CST_PILOT_DATA_DIR` 覆写；拒绝指向 `app/` 或 `.state/` 保留区）。日期按事件发生时的本机时区切分 |
| 按运行实例独占分片 | 每日目录下按 `角色-进程ID.片号.jsonl` 创建独立文件：`desktop-<pid>.<seq>.jsonl`、`server-<pid>.<seq>.jsonl`、`updater-<pid>.<seq>.jsonl`、`web-<serverPid>.<seq>.jsonl`；Panic 观察通道基于已验证当日目录句柄独占创建 `crash-<role>-<pid>[.<seq>].jsonl`（不含原始 Panic 载荷正文）。每个运行实例独占自身写句柄，零跨进程写争用 |
| 适配检索上限的切片与行长 | 单片上限 `8 MiB`（写满直接关闭当前片并新建 `.<seq+1>.jsonl`，无需重命名在用文件）；单行编码后（含换行符）上限 `8 KiB`，保证全部切片与日志行均落在内置 `ffgrep` 目录扫描上限（`10 MiB` 单文件／`8 KiB` 单行）之内 |
| 只读校验探针前置免写盘 | `--health-check`、`--key-fingerprint` 与 `--help` 在进程入口最先返回，不创建任何目录、不打开日志文件、不触发清理 |
| 提权与重启路径交接 | `CST_LOG` 与 `CST_PILOT_DATA_DIR` 纳入 `cst-server --sanitize-env` 白名单、父子提权参数及更新器重启交接，确保各进程日志根与过滤配置一致 |
| 普通文件直读与 `@` 补全隔离 | 日志采用 UTF-8 无 BOM JSONL，`PathGuard` 沿用普通文件单句柄与防重解析点校验开放 `read`、`fffind`、`ffgrep` 直读；同时在 `ProjectFileCache` 中排除 `logs_dir()`，避免日志切片混入输入框 `@` 候选列表 |
| 在线升级保留与发行禁入 | `data/logs/` 归属持久用户数据区，原位升级与回滚保留全部历史日志；`cst-updater` 发行包与目录树校验拒绝夹带任何运行日志文件 |
| 容量优先清理与只读回退 | 容量上限 `256 MiB` 优先于保留期 `14` 个自然日，仅删除已关闭的历史实例切片文件与变空后的日期目录（禁用递归删除）；写保护 U 盘或磁盘写满时自动退化至 `2 MiB` 有界内存环，不阻塞主程序 |

## 日志分级与子包来源标识

| `level` 级别 | 触发场景与默认策略 |
|---|---|
| `debug` | 开发与高频排障细节（请求发起、首个增量耗时、存储索引细节、排版与缓存状态）。默认不落盘，通过 `CST_LOG` 按包或按域开启 |
| `info` | 关键生命周期与常规完成事件（进程与窗口启停、路由与通道状态、会话事件、模型轮次完成、工具调用完成、升级步骤）。默认落盘基线 |
| `warn` | 可恢复异常与局部降级（工具 `isDegraded = true` 或 `isTruncated = true`、配置损坏回退、`$MFT` 或着色器回退、帧卡顿尖峰、队列背压丢包汇总、网络重试） |
| `error` | 单次调用或请求失败（工具 `isError = true`、参数校验失败、安全守卫拦截、模型响应非 2xx、本机路由内部错误、系统接口失败） |
| `fatal` | 观测到未捕获或线程级 Panic（`process.panic_observed`）、主窗口或核心监听不可恢复失败、更新器替换失败触发回滚 |

来源与关联字段规则：

1. **精确子包来源（`crateName`）**：每条日志顶层必填 `crateName`。Rust 生产点采用编译期 `env!("CARGO_PKG_NAME")` 精确标识；Web 上报记录固定为 `processName = "server"`、`eventOrigin = "web"`、`crateName = "web-frontend"`。
2. **明确链路标识**：按角色区分进程运行标识 `processInstanceId`、会话标识 `sessionId`、上游模型网关请求号 `gatewayRequestId`、当次本机 HTTP 请求号 `httpRequestId` 与工具调用号 `toolCallId`。

## 本地现场保留与硬凭据禁入边界

1. **保留排障业务上下文**：本地日志只存工具包目录且不上传外网，完整保留文件路径、盘符、工作目录、已剥离敏感查询项的 URL、路由路径、搜索词、工具参数、回退原因与报错正文。
2. **硬凭据不落盘**：遵循上游采集禁令，原始请求头／响应头字典（`Cookie`、`Set-Cookie`、`Authorization`）、OAuth 令牌与设备码、APIKEY、`appToken`、`?ticket=` 及 BitLocker 恢复密码均不进入日志文件。

## 桌面端入口与 AI 检索技能

1. **桌面端常规设置入口**：在桌面端「设置 · 常规」（对应 [cst-pilot-desktop.pen](../../design/cst-pilot-desktop.pen)「`03 · 设置`」内常规面板 `q8TgB`）新增「运行日志」无框通栏细线行，右侧放置「打开日志文件夹」轻按钮（同步对齐画布 `erY7S` 默认启动视图控件并将常规页键盘焦点改为可用控件表驱动）。点击或按 `Enter` 时：若当日目录已存在则打开当日目录，否则仅创建并打开 `data/logs/` 根；在受限标准账户整进程提权等无法以普通桌面令牌拉起资源管理器的场景下，回退展示可复制的目录路径提示。
2. **项目日志检索技能**：仓库提供 [.agents/skills/cst-logs/SKILL.md](../../.agents/skills/cst-logs/SKILL.md)，定义 `KitLayout` 等价目录定位、外部工具忽略规则绕过与结构化筛选步骤。

## 验收条件

- 双击重复唤醒、受限账户提权拉起、跨午夜切换与升级 `--health-check` 全程无共享冲突、无残尾交错、无健康检查写盘副作用，且全部生成文件不超出 `8 MiB` 单片与 `8 KiB` 单行限制。
- 线程发生 Panic、磁盘满或只读拔盘时，进程不死锁、不阻塞退出或在线升级等待预算，可写条件下生成合法 `crash-<role>-<pid>.jsonl` 记录。
- Cookie、OAuth 令牌、`ticket`、APIKEY 与 BitLocker 恢复密码零明文落盘；内置 `ffgrep` 可完整扫描任意日志切片，且输入框 `@` 候选列表不混入日志文件。
