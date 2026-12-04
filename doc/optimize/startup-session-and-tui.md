# 桌面端启动、会话加载与 TUI 渲染优化

本文记录桌面端冷启动加速、后台会话文件加载与 10 路串行预加载改造、以及 TUI 折叠稳定与工具详情展开优化的背景、技术决策与实测对照。TUI 交互契约见 [10.tui.md](../rust/plan/10.tui.md)，桌面端启动规格见 [SPEC.md](../desktop/SPEC.md)。

## 一、背景

生产实测日志（`desktop-40888.0.jsonl` 与 `server-32496.0.jsonl`）记录了四类影响启动速度与交互稳定性的瓶颈。

1. **桌面端启动串行等待且被慢接口拖慢**：桌面端主线程按序执行“拉起后台服务 -> 等 `/api/health` -> 读取字体 -> 建窗口”，UAC 通过后需 `640 ms` 才出窗口。`ClientRuntime` 启动后将 `/api/account` 与本地全局接口打包等待，在慢网或离线场景下 `/api/account` 耗时 `4,587 ms`，导致首屏列表与模型目录同步推迟至 `+5,122 ms`。
2. **启动期 10 路并发预加载引发后端拥塞**：首屏就绪后客户端一次性并发发起 10 个 `GET /api/sessions/:id` 冷加载，在同步文件解析、资源加载与锁竞争下，单会话耗时拉长至 `376–1,252 ms`（中位 `897 ms`），并发期间抢占用户点击切换会话的响应带宽。
3. **单会话冷加载存在高频重复磁盘读与整树深拷贝**：
   - `ModelRuntime::refresh_snapshot_sync()` 按服务商逐个调用 `CredentialStore::inspect(pid)`，每次调用均触发一次完整 `auth.json` 安全打开、目录校验与 JSON 解析。单次会话装配内触发 4 轮快照刷新，累计重复读盘约 112 次，占 `create_agent_session` 耗时的主要部分。
   - 每次冷开会话均重复执行 `SKILL.md` / `APPEND_SYSTEM.md` 路径校验与读盘、14 次 `schemars::schema_for!()` 构建、3 次全量会话条目克隆，以及在异步工作线程上同步执行 `SessionManager::open` 和索引回填。
4. **TUI 工具输出期间窗口闪烁且单条工具无法点击展开**：
   - 服务端每次工具调用会写入隐藏 `custom` 条目并推进 `leaf_id`，`TuiEngine` 此前拿原始 `leaf_id` 判定分支切换，导致单次工具调用触发两次 `reset_session_surface()`，清空折叠状态与排版缓存并引发闪烁。
   - 过程折叠块在 AI 输出期间默认展开，且工具行点击热区仅覆盖左侧窄签名区，总结行无点击动作，用户无法通过点击工具行展开查看返回详情。
   - TUI 滚轮滚动在宽字符或边界坐标下存在越界风险，已复现 `0xc0000409` 快速失败退出。

## 二、决策

保留“预加载最近 10 个会话”与桌面端权限安全边界不变。本轮围绕启动并行化、会话冷开减负、后台串行预加载与 TUI 折叠稳定四条主线实施改造。

### 2.1 核心采纳方案

1. **桌面端三轨并行启动与 `/api/account` 拆离**：
   - 桌面端启动后拆成三条并行链路。后台线程拉起并探测 `cst-server`，工作线程预读内置字体字节，主线程立即创建 GPUI 窗口与 Direct3D 11 管线。字体就绪后直接加载，窗口不等待后端接口返回即可首帧呈现。
   - `crates/cst-client/src/runtime.rs` 将 `/api/account` 拆出 `bootstrap_ready` 阻塞链路，改为独立异步加载。本地接口（`/api/state`、`/api/auth` 与 `/api/models`）在磁盘数据就绪后立刻渲染首屏。
   - 后端 `crates/cst-server/src/session/index.rs` 为会话目录引入二级缓存，复用目录元信息避免每次 `/api/state` 重扫全目录。服务级并发刷新改由单一 `services_refresh_lock` 串行保护，避免并发重建冲突。
2. **保留 10 会话后台预加载，改为单路串行与主动让行**：
   - `crates/cst-client/src/runtime.rs` 保持 `MAX_BACKGROUND_PRELOAD_SESSIONS = 10`。
   - 预加载调度改为单并发串行（`preload_in_flight`），每完成一个会话间隔 `20 ms`（`BACKGROUND_PRELOAD_PACE_MS`）再取下一个。一旦检测到用户主动打开会话（`pending_session_waiters` 非空），后台队列立即让行，用户请求完成后自动恢复。
3. **会话文件加载全链路减负**：
   - **批量凭据巡检与刷新去重**：在 `pi_ai::CredentialStore` 增加 `inspect_all(&[&str])`，`KitCredentials`、`FileAuthStorage`、`ReadOnlyAuthStorage`、`RuntimeCredentials` 覆写为单次读取并解析 `auth.json`。`ExtensionCatalog::bind` 对同一 `Arc<Models>` 直接返回无变更，`ModelRuntime::bind_extension_runner` 先绑定模型再挂监听，并将按服务商过滤模型改为单遍分桶。
   - **进程级只读资源与 Schema 缓存**：`Kit` 进程内缓存内置技能与 `APPEND_SYSTEM.md`（`StaticKitResources` + `CachedKitResourceLoader`），热重载时按需刷新，同时保持每个会话独立的 `ExtensionRunner`。`ToolDefinition::from_typed` 按 `TypeId` 缓存 JSON Schema，免去每会话重复构建。
   - **单遍解析、零克隆分支与异步卸压**：`session_store` 预分配容量并直接对行字节切片单遍反序列化。`SessionManager` 的 `build_context_entries`、`build_session_projection` 与 `build_session_context` 在 `leaf_id` 命中 `by_id` 时跳过全量 `get_entries()` 克隆。`sdk.rs` 与 `cst-server` 改用 `with_branch_refs` 和 `branch_model_and_thinking` 读取分支元信息。`SessionManager::open` 与冷开索引回填下沉至 `spawn_blocking`。
   - **原地脱敏减少整树复制**：`bitlocker::credentials` 为恢复密钥正则增加长度与 6 位连续数字快路径检查，并提供 `redact_in_place`。`SessionSlot::full_snapshot` 改为对浏览器快照 JSON 原地脱敏。
4. **TUI 默认折叠、去闪烁与整行点击展开**：
   - **消除假分支切换**：`crates/cst-tui/src/engine.rs` 将 `last_branch_tip` 改为追踪 `session.entries` 中最后一条持久化可见条目 ID，隐藏 `custom` 条目不再触发 `reset_session_surface()` 与排版缓存清空。
   - **默认折叠与稳定状态键**：`crates/cst-tui/src/conversation.rs` 将工具过程组在运行态与完成态均设为默认折叠，组标识固定为轮次级 `proc-t{turn}-g{group}`，并在工具间隔期间保持运行态文案，防止反复开合抖动。
   - **整行点击展开与卡片缓存**：工具行与下方 `└ Done · ...` 摘要行均绑定整行 `HitAction::ToggleFold("tool-{call.id}")`，右侧显示 `[展开]` / `[收起]` 提示，保留 `runbook` 右侧 `[导出 .txt]` 点击优先权。`crates/cst-tui/src/layout_cache.rs` 新增 `tool_card` 缓存（上限 256），消除 80 ms 旋转帧对已完成工具卡片的重复构建。
   - **滚轮边界防护**：修复 TUI 滚轮与选择坐标越界处理，消除快速滚动触发的 `0xc0000409` 崩溃。

### 2.2 明确放弃的方案

- **缩减后台预加载数量（如从 10 个降为 3 个）**：会降低用户切换近期历史会话的命中率。通过降低单会话冷加载耗时至 `31–44 ms` 并配合串行让行，保留 10 个预加载既不阻塞交互，也能在启动后约 `1.1 s` 内全部就绪。
- **在服务启动时一次性常驻打开全部历史会话**：内存占用与启动磁盘 I/O 随历史文件数线性增长，保持 LRU 会话池与按需冷开模型。
- **禁用 `auth.json` 的安全目录固定与链接校验**：属于安全底线，保留完整校验路径，通过 `inspect_all` 将单轮 28 次重复读合并为 1 次。

## 三、实测数据与结论

### 3.1 测试环境

- **测试日期**：`2026-12-04`。
- **主机配置**：Windows 11 Pro 25H2 x64（`10.0.26200`），16 逻辑核，NVIDIA GeForce RTX 5070 Ti，高 DPI 缩放 `2.0x`。
- **测试语料**：真实本地工作区会话库，共 `30` 个 `.jsonl` 文件，总大小 `6,225.5 KB`。前 10 个预加载会话大小分布在 `55.3–713.9 KB`（最大单个 `713.9 KB`，中位 `197.7 KB`）。
- **测法说明**：生产 Release 编译产物在 `E:\tmp\2026-12-04\` 独立沙盒目录运行（`CST_OFFLINE=1`），所有耗时直接提取自结构化日志 `desktop-*.jsonl` 与 `server-*.jsonl` 的毫秒时间戳与 `durationMs` 字段。

### 3.2 优化前基线与两阶段 Release 实测对照

| 观测指标 | 优化前基线（`desktop-40888` / `server-32496`） | 阶段一（三轨启动 + 拆离账号 + 资源/Schema/索引缓存） | 阶段二（`inspect_all` 批量凭据 + 去重刷新 + 零克隆分支） | 变化 |
|---|---:|---:|---:|---|
| 权限/单实例通过至 `desktop.window_ready` | `640.0 ms`（含等服务 `194 ms`） | `372.0 ms` | `350.0–479.0 ms`（含 D3D11 首次建管线约 `316 ms`） | 消除服务串行阻塞，提速 `25–45%` |
| 本地全局首屏就绪（`/api/state` + `/api/auth` + `/api/models`） | `+5,122 ms`（受 `/api/account` `4,587 ms` 阻塞） | `+359 ms` | **`+272–351 ms`**（`/api/auth` `30–33 ms`） | 解除慢网阻塞，首屏提速 `14.6–18.8×` |
| 单会话冷加载 `GET /api/sessions/:id`（最小值） | `376.0 ms` | `96.0 ms` | **`31.0–36.0 ms`** | 提速 `10.4–12.1×` |
| 单会话冷加载 `GET /api/sessions/:id`（中位数） | `897.0 ms` | `108.0 ms` | **`39.0–44.0 ms`** | 提速 `20.4–23.0×` |
| 单会话冷加载 `GET /api/sessions/:id`（平均值） | `819.6 ms` | `125.0 ms` | **`47.0–48.1 ms`** | 提速 `17.0–17.4×` |
| 单会话冷加载 `GET /api/sessions/:id`（最大 `713.9 KB`） | `1,252.0 ms` | `190.0 ms` | **`90.0–95.0 ms`** | 提速 `13.2–13.9×` |
| 10 个会话冷加载累计服务耗时 | 10 路并发重叠争用 | `1,250.0 ms` | **`470.0–481.0 ms`** | 较阶段一再降 `61.5–62.4%` |
| 前 10 会话后台预加载全部完成时刻（自服务启动） | `+6,081 ms` | `+1,985 ms` | **`+1,087–1,184 ms`**（含 `9×20 ms` 主动让行间隔） | 完成时刻提前 `5.1–5.6×` |

### 3.3 结论与验收边界

1. **启动与首屏**：桌面端主窗口在单实例检查通过后 `350–479 ms` 完成首帧与着色器就绪。本地全局数据在 `+272–351 ms` 内返回，不受慢网 `/api/account` 阻塞。
2. **会话加载与预加载**：10 个真实历史会话保持单路串行、遇用户点击立即让行的后台预加载策略。单会话中位冷开耗时由 `897 ms` 降至 `39–44 ms`，`713.9 KB` 大会话压至 `90–95 ms`，全部 10 个会话在约 `1.1–1.2 s` 内静默完成。
3. **TUI 交互与回归**：`cargo clippy -- -D warnings` 零告警。`pi-runtime`、`pi-session`、`cst-kit`、`cst-server`、`cst-client`（含 10 会话串行预加载验证）与 `cst-tui`（含运行态默认折叠、跨 `custom` `leaf_id` 稳定、整行点击展开与 `runbook` 导出热区测试）回归测试全部通过。
4. **已知边界**：桌面端建窗耗时主体为 Windows Direct3D 11 首次管线创建（约 `316 ms`），属于显卡驱动侧固定开销。首次复制新 `.exe` 后的首轮启动会叠加 Windows Defender 静态扫描延迟，热缓存启动稳定在 `~0.5 s` 内。
