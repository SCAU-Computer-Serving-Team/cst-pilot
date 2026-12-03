# 信息收集规格

`collect` 模块（`crates/cst-collect`）是全项目统一的上游运行事实收集层，覆盖两类常驻进程（`cst-pilot.exe` 软件端、`cst-server.exe` 后台服务）与独立更新器（`cst-updater.exe`）的全部核心子系统。下游按各自职责消费不同子集：本地日志（[log](../log/SPEC.md)）全量落盘保留排障现场，远端遥测（[telemetry](../telemetry/SPEC.md)）保持既有契约与统计口径独立消费。内部架构见 [ARCHITECTURE.md](ARCHITECTURE.md)，事件域与字段定义见 [API.md](API.md)。

## 设计定位与运行边界

| 维度 | 规格要求 |
|---|---|
| 全软件深度与广度 | 覆盖软件端、后台服务与独立更新器的八大业务域，采集粒度深入到配置回退、安全拒访、工具内部子阶段、帧耗时尖峰与本机请求配对 |
| 纯内存零外部副作用 | `crates/cst-collect` 仅依赖 `serde` 与 `serde_json`，不读写磁盘文件、不读注册表、不创建线程或异步运行时；公开系统环境与计费币种映射由宿主读取后只读注入 |
| 按工具包根目录实例隔离 | 后台服务的 `CollectionHub` 由 `Kit` / `KitHost` 按工具包根目录实例持有，禁止使用跨根目录全局静态表，保证多目录并行测试与隔离实例互不串扰 |
| 只读探针前置短路 | `--health-check`、`--key-fingerprint` 与 `--help` 在进程入口最先分流返回（早于任何环境清洗或目录创建），跳过采集与日志初始化 |
| 源头硬凭据禁采与业务现场保留 | 完整保留本地文件路径、盘符、普通无凭据 URL、搜索词、路由路径、工具参数与原始报错正文；采集源头严禁采集原始 HTTP 请求头／响应头字典（`Cookie`、`Set-Cookie`、`Authorization`）、OAuth 令牌与设备码（`access_token`、`refresh_token`、`device_code`）、APIKEY、`appToken`、查询串票据 `?ticket=` 及 BitLocker 恢复密码（继续复用流式密码掩码） |
| 精确编译期子包标识 | Rust 生产点统一通过编译期 `env!("CARGO_PKG_NAME")` 填入真实 `crateName`；Web 前端上报事件通过 `eventOrigin = "web"` 与代写进程 `processName = "server"` 明确区分 |
| 本机 HTTP 请求单次关联 | `cst-client` 发起本机请求时生成受限格式 `X-CST-Request-Id`（`[A-Za-z0-9_-]{1,64}`），服务端入口校验后绑定当次请求生命周期记入 `httpRequestId`，不跨挂至后续无关异步事件 |

## 全软件八大采集域

| 采集域 | 覆盖子包 | 采集内容 |
|---|---|---|
| 1. 进程与宿主环境（`process.*`） | `cst-desktop`、`cst-server`、`cst-updater`、`cst-os` | 启动阶段与运行模式、工具包根路径与数据目录、`kitVersion`、管理员权限 `isAdmin`、公开 OS 版本／架构／WinPE（不含 `MachineGuid`）、显示器逻辑尺寸与异构 DPI 缩放、随包字体加载或回退、单实例锁获取／唤醒结果、退出原因与停止来源 |
| 2. 桌面图形与内置终端（`desktop.*` / `tui.*`） | `cst-desktop`、`cst-tui`、`gpui` | 窗口创建与几何恢复、图形／终端视图切换、主题与方向键样式变更、D3D11 设备与预编译 DXBC 着色器管线初始化／软光栅回退／主动停帧与恢复、输入法状态（不含组合串正文）、粘贴或拖入图片超 `48 MiB` 被拒、快捷面板与设置变更、TUI 视口行列变化／工具行展开／斜杠命令、CPU 排版或帧呈现超 `50ms` 尖峰 |
| 3. 客户端同步与连接（`client.*`） | `cst-client` | `.state/server.json` 发现与过期拒收、拉起或复用后台服务、UAC 提权请求结果、`httpRequestId` 请求往返、双路 SSE 建连／断流重连耗时／重放缺口／水位线冲突、共享草稿切换、乐观发件箱投递与回执结果 |
| 4. 本机服务、路由与任务（`server.*` / `inbox.*` / `export.*` / `search.*`） | `cst-server`、`cst-search` | HTTP 监听绑定、请求鉴权拒收与路由完成（方法、路径、状态码、耗时）、`AppPresence` 与 `ChannelMode` 切换、`ActivityGate` 升级期拦截、会话池加载与 LRU 淘汰、收件箱入队／执行／取消／标 `uncertain`、全文与拼音检索耗时与命中数（含桌面本地与服务端调用）、Chromium 会话导出阶段耗时与失败原因 |
| 5. 会话与上下文（`session.*`） | `pi-session`、`pi-runtime`、`cst-kit` | 会话创建／恢复／分叉／删除／扩展 `reload`（保留同会话世代）、加载损坏修复、用户输入（`interactive`/`rpc`/`extension` 来源、字符标量数、附件数）、`turn_start`、`agent_start` 与 `agent_settled` 边界、分支跳转、上下文压缩结果与失败原因、启动时未决任务复查 |
| 6. 模型请求与流式推理（`model.*`） | `pi-ai`、`pi-agent` | 模型选择与目录回退、发起时 `thinkingLevel`、请求开始、网关响应头（`httpStatus` 与大小写无关提取的 `x-oneapi-request-id`）、可选底层重试尝试观察、首个非空增量耗时 `firstDeltaMs`、流式中断或轮次完成、输入／输出／缓存读写 Token、估算费用与币种、`stopReason`、提交前上下文快照与原始报错描述 |
| 7. 诊断工具、子阶段与安全守卫（`tool.*`） | `cst-kit` | 14 个开放工具（及前端 17 类投影对应工具）的参数校验失败、取消／超时、默认与显式 `toolScope`；`PathGuard` 拒访、SSRF 私网／重定向阻断、BitLocker 宿主确认与卷锁冲突；内部子阶段（`$MFT` 冷建／命中／LRU 淘汰／`MftFallbackReason`、`disk` IOCTL 回退 WMI、`sys` NVML／PDH 回退、`eventlog` 不可读计数与扫描截断、`fffind` 排队耗时、`ffgrep` 编码统计）；最终 `durationMs`、`isError`、`isDegraded`、`isTruncated`、纯文本块 `resultBytes`、`runbook` 条目数 |
| 8. 配置、资源、认证、升级与遥测（`lifecycle.*` / `auth.*` / `update.*` / `telemetry.*` / `web.*`） | `pi-runtime`、`cst-kit`、`cst-updater`、`web-frontend` | 配置读写冲突与语法损坏回退、技能／提示词／MCP 资源装配；CSTOA 授权与凭据刷新、连接测试；在线升级等待父进程、事务日志、验签替换、探针退出码与回滚；遥测草稿、队列与发送摘要；Web 前端上报的未捕获异常、`SharedWorker` 重连与接口失败 |

## 公共派生字段统一计算

1. **工具默认 `toolScope` 补全**：参数省略时补齐 `sys -> "overview"`、`driver -> "problem"`、`eventlog -> "recent"`、`bitlocker -> "status"`；`disk` 仅保留合法枚举值，其余工具为 `null`。
2. **工具结果特征提取**：按原始 `AgentToolResult` 文本块 UTF-8 字节长度计算 `resultBytes`（不受日志行裁剪影响），并按统一规则判定 `isDegraded`、`isTruncated`、交付条目数及公开服务商／抓取模式分布。
3. **计费币种判定**：依据宿主注入的只读币种表映射 `"CNY"` 或 `"USD"`（未命中默认 `"USD"`，币种表不可用时置 `""`）。

## 验收条件

- 常驻双进程与独立更新器的八大域生产点均能输出带精确 `env!("CARGO_PKG_NAME")` 的结构化事件，且 `crates/cst-collect` 保持零 OS 与零异步运行时依赖。
- 全部采集入口对 Cookie、OAuth 令牌、APIKEY、`appToken`、`?ticket=` 与 BitLocker 恢复密码保持零采集，同时完整保留本地路径、普通 URL、搜索词与工具参数供本地排障。
- 关闭远端遥测（`telemetry.json` 中 `enabled = false`）时，信息收集与本地日志独立运行，不触碰 `identity.json` 或 `MachineGuid`。
