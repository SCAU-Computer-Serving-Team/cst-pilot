# 项目总览

CST Pilot 是计算机维护队（CST）的便携式 Windows 现场诊断工具。程序基于自研 Rust Pi 核心构建，零宿主安装，所有状态限制在工具包目录内，由单实例后台服务统一支撑 GPUI 桌面端、同窗内置 TUI 与本机 Web 三个界面。

---

## 系统拓扑

```mermaid
flowchart TB
    subgraph Kit["便携工具包 (Windows 10/11 x64)"]
        subgraph AppProc["软件端进程 cst-pilot.exe"]
            Desktop["GPUI 桌面视图 (cst-desktop)"]
            TUI["TUI 界面 (cst-tui)"]
            Client["客户端状态层 (cst-client)"]
            Desktop & TUI --> Client
        end

        subgraph ServerProc["公用后台服务进程 app/cst-server.exe"]
            Gate["通道与鉴权校验 (AppPresence × ChannelMode)"]
            Routes["HTTP 路由 + 聚合 SSE 广播"]
            Pool["会话池 + 持久化收件箱"]
            Core["KitHost: pi-runtime + cst-kit"]
            Export["Chromiumoxide 会话导出"]
            Gate --> Routes --> Pool & Export
            Pool --> Core
        end

        Updater["独立更新器 app/cst-updater.exe"]
        State[("app/ · data/ · artifacts/ · .state/")]
    end

    Browser["本机浏览器 (React 19 + SharedWorker)"] <-->|"127.0.0.1 HTTP / SSE"| Gate
    Client <-->|"127.0.0.1 HTTP / SSE"| Gate
    Core -->|"Win32 / NT / COM / WMI / PDH / EvtQuery"| WinOS["Windows 系统接口"]
    Export <-->|"CDP 隔离上下文"| Edge["本机 Edge / Chrome"]
    ServerProc & Updater --> State
    Core <-->|"HTTPS"| CSTOA["CSTOA 认证、模型网关与升级源"]
    Core -->|"HTTPS 双独立队列"| Receivers["CSTOA 接收端 + timserver_1 接收端"]
```

---

## 模块职责与源码入口

依赖边界由 [arch-boundaries.test.mjs](../src/test/arch-boundaries.test.mjs) 自动校验，成员清单见 [Cargo.toml](../Cargo.toml)。

| 模块 | 源码入口 | 核心职责 |
|---|---|---|
| 通用核心层 | [pi-ai](../crates/pi-ai)、[pi-agent](../crates/pi-agent)、[pi-session](../crates/pi-session)、[pi-runtime](../crates/pi-runtime) | 多协议流式推理、Agent 循环与校验、JSONL v3 会话树、配置与只读 `codemode` 运行时，零业务反向依赖 |
| 系统原语 | [cst-os](../crates/cst-os) | 工具包四区目录定位、跨进程命名管道锁、默认提权与降级原语、原子文件写入 |
| 图像与截图 | [cst-image](../crates/cst-image)、[cst-capture](../crates/cst-capture) | 静态编入图像缩放与自适应压缩（零外置动态 DLL，复用至会话导出）；Win32 全局热键、Raw Input 双 Ctrl、前台环境快照与全屏框选标注叠加层 |
| 业务与工具核 | [cst-kit](../crates/cst-kit) | 开放工具白名单（[kit.rs](../crates/cst-kit/src/kit.rs)）、Windows 原生诊断与存储快照（[storage/mod.rs](../crates/cst-kit/src/storage/mod.rs)）、联网检索、命令清单 `runbook`、BitLocker、CSTOA 认证、遥测与升级 |
| 后台服务 | [cst-server](../crates/cst-server) | 单实例托管、通道门禁、HTTP/SSE 路由、会话池、持久化收件箱、交互式 Runbook 执行、离线语音包托管与会话导出 |
| 离线语音引擎 | [cst-stt](../crates/cst-stt) | 可选独立子进程，基于 `sherpa-onnx` 与 Silero VAD 执行本地离线语音转写，按需从签名语音包拉起 |
| 采集与日志 | [cst-collect](../crates/cst-collect)、[cst-log](../crates/cst-log) | 纯内存事件归一化与按域广播；按实例分片的 JSONL 排障日志 |
| 会话检索 | [cst-search](../crates/cst-search) | 标题与正文的拼音、模糊及片段高亮索引 |
| 软件端与视图 | [cst-client](../crates/cst-client)、[cst-desktop](../crates/cst-desktop)、[cst-tui](../crates/cst-tui) | 本机状态同步；GPUI 桌面工作台与同窗 Ratatui 内存网格 TUI 界面 |
| 本机 Web 端 | [src/web/frontend](../src/web/frontend) | React 19 单页应用、`SharedWorker` 聚合流、工具卡片、分支树与导出预览 |
| 更新与装配 | [cst-updater](../crates/cst-updater)、[xtask](../crates/xtask)、[cst-e2e](../crates/cst-e2e) | 原位升级预写事务与回滚；纯 Rust 打包验签；分层全栈 E2E 套件 |

---

## 核心链路与运行边界

1. **权限分离与通道独立**：`cst-pilot.exe` 以普通用户权限运行，保留资源管理器拖放并避免 Windows UIPI 拦截第三方截图软件。`cst-server.exe`（含独立 Web 模式与 `--overlay` 截图浮层）默认经 UAC 提权运行以支持高权窗口捕获与全局热键，取消 UAC 或设置 `CST_ALLOW_UNELEVATED=1` 时自动降级普通权限。`AppPresence` 管理软件端存活退出，`ChannelMode`（`AppActive` / `WebActive`）独立管理写门禁。三端共享会话与凭据，同步截图与模型设置，外观和窗口几何按端保存。
2. **受控只读工具、内置 PowerShell 7 与 `codemode`**：开放工具固定定义于 [kit.rs](../crates/cst-kit/src/kit.rs)，禁用通用写入与 Shell 执行工具。`pwsh` 工具通过随包内置裁剪版 PowerShell 7.6 LTS 宿主（`app/tools/pwsh/cst-pwsh.exe --sandbox`，独立 Ed25519 验签）在 L1 AST、L2 受限 Runspace 与 L3 降权单进程作业中执行只读诊断。`codemode` 在只读 QuickJS 沙箱内仅调用既有只读与联网工具，读图零落盘透传。
3. **三层执行与交互式 `runbook`**：模型负责 `plan` / `list` / `deprecate` / `export`，默认仅随会话分支保存。操作按三层优先级收口：桌面端与 Web 端卡片直接点击运行 `runbook` 内置 PowerShell 7 步骤（高风险步须行内确认，终态静默回写上下文，TUI 界面单步执行暂缓）；需交互操作时通过 `/shell` 或卡片按钮打开内置 PowerShell 终端（`cst-pwsh.exe --shell`）；仅当队员明确指定时才退回宿主终端。显式导出生成 UTF-8 BOM + CRLF `.txt`。
4. **BitLocker 控制**：支持只读 `status` 与受控 `unlock` / `decrypt`。恢复密码走本地隐藏输入通道，不进模型上下文、会话、日志或遥测。异常中断后须先复查卷状态，禁止自动重放。
5. **原位签名升级**：发现新版后后台静默下载，安装前须用户确认。升级包须通过内置 Ed25519 公钥对清单与 `SHA256SUMS` 双重验签。独立更新器按预写事务替换 `app/`，健康检查失败自动回滚。
6. **键盘友好交互**：桌面端与 Web 端保持「输入态」「浏览态」「浮层与弹窗态」三种交互状态，支持方向键、`Enter` / `Space`、`Ctrl+J` 与分层 `Esc`。中文 IME 组合态享有最高按键优先级。
7. **实时上下文监看与流式插队**：每个会话槽挂载 `ContextMonitor` 经 SSE 单跳直推上下文用量，三端以临界阻尼弹簧同步渲染（[ADR-057](ADR.md#adr-057会话级实时上下文监看与-h5jg6d-同步临界阻尼动效)）。流式阶段插话经 `SteeringPreemptSignal` 即时截断未闭合输出并保留在途工具完成当前执行（[ADR-058](ADR.md#adr-058steering-实时流式截断与在途工具保留)）。

### 扩展 Hook 清单

生命周期 Hook 在 [kit.rs](../crates/cst-kit/src/kit.rs) `CstPilotExtension::register` 挂载，Runbook 执行终态 Hook 由后台服务触发：

| 模块 | 触发时机 | 职责 |
|---|---|---|
| [activity.rs](../crates/cst-kit/src/update/activity.rs) | `on_input`、`on_before_provider_headers`、`session_before_*` | 更新或停机期间拦截新请求与会话变更 |
| [service.rs](../crates/cst-kit/src/update/service.rs) | `register_simple_command` | 注册 `/update` 斜杠命令 |
| [credentials.rs](../crates/cst-kit/src/bitlocker/credentials.rs) | `on_message_end`、`on_context`、`on_tool_result`、会话边界 | BitLocker 密钥脱敏与内存清零 |
| [env_hook.rs](../crates/cst-kit/src/env_hook.rs) | `on_before_agent_start` | 首轮、环境变更或压缩后注入隐藏环境快照 |
| [image_context.rs](../crates/cst-kit/src/image_context.rs) | `on_context` | 按 `cst-image-env-context` 自定义条目在内存中展开附图环境信息，并按累计上限保护性重压多图 |
| [runbook_exec.rs](../crates/cst-server/src/session/runbook_exec.rs)、[exec.rs](../crates/cst-kit/src/runbook/exec.rs) | Runbook 单步结束或被 `guard` 拦截后 | 脱敏并用 Spotlighting 围栏静默写入 `cst-runbook-exec`（不触发模型），下次发言由 [messages.rs](../crates/pi-session/src/messages.rs) 保留最近 4 条完整记录并压缩更早摘要 |
| [kit.rs](../crates/cst-kit/src/kit.rs)（`auth`） | `register_provider`、Agent/会话边界 | 注册 CSTOA Provider，驱动 OAuth 刷新与停机取消 |
| [kit.rs](../crates/cst-kit/src/kit.rs)（`pwsh`） | `session_shutdown` | 会话关闭时回收空闲只读 PowerShell 沙箱 Worker |
| [sdk.rs](../crates/cst-kit/src/telemetry/sdk.rs) | 回合、工具与会话生命周期 | 采集遥测耗时、Token、错误与回合指标 |
| [collect_bridge.rs](../crates/cst-kit/src/collect_bridge.rs) | 回合、消息、工具与会话生命周期 | 桥接运行事件至 `cst-collect` 结构化日志 |

---

## 目录分区与安全隔离

四区目录定义见 [layout.rs](../crates/cst-os/src/layout.rs)，支持 `CST_PILOT_ROOT` / `CST_PILOT_DATA_DIR` 隔离调试：

| 目录 | 内容 | 隔离规则 |
|---|---|---|
| `app/` | 只读程序区：后台服务、更新器、[app/prompts](../app/prompts)、[app/skills](../app/skills)、内置 PowerShell 7.6 LTS 运行时（`app/tools/pwsh/`，含独立 Ed25519 签名清单）与过渡占位脚本（`app/tools/pwsh-bootstrap.ps1`）、默认配置、字体与遥测资产 | 随包分发，升级经双重验签替换 |
| `data/` | 持久数据区：`config/`、`sessions/`、`inbox/`、`exports/`、`voice/`、`telemetry/`、`logs/` | 升级完整保留；凭据文件禁止进发行包与日志 |
| `artifacts/` | 交付产物区：按日归档的命令清单 `.txt` 与会话导出 PNG / 离线 HTML | 排他原子写入，导出读取核验 SHA-256 |
| `.state/` | 运行态与锁目录：`server.json`、写锁、升级事务、`voice/` 暂存与临时目录 | `PathGuard` 全面封锁模型工具访问 |

三项隔离红线：

1. **上下文隔离**：运行期关闭宿主目录的上下文、技能与提示词加载，忽略机主 `AGENTS.md` / `.pi/`。仓库 [AGENTS.md](../AGENTS.md) 禁止进入发行包。
2. **敏感路径拦截**：`PathGuard` 解析真实路径与文件身份，阻断凭据文件、`.state/` 及其硬链接/符号链接、未驻留云文件、设备路径与 NTFS 备用数据流。
3. **默认离线与 SSRF 防护**：关闭通用核心版本检查与官方遥测。联网请求关闭环境代理，请求与重定向前校验 DNS 阻断回环、链路本地与私网；官方 `cstoa.top` 及其子域名常驻白名单（仍阻断回环、未指定、链路本地与组播地址），其余域名按 `web-search.json` 放行 TUN 假 IP 网段。

---

## 仓库文档索引

| 文档 | 职责 |
|---|---|
| [README.md](../README.md) | 项目入口、启动命令与顶层目录说明 |
| [OVERVIEW.md](OVERVIEW.md) | 本文件：系统架构、模块入口、核心链路与安全边界 |
| [TASKS.md](TASKS.md) | 当前未完待办、待决议题与发布前真机清单 |
| [ADR.md](ADR.md) | 仍生效的跨模块长期架构决策 |
| [TESTING.md](TESTING.md) | 本地验证命令、`winapp` 自动化速查与 Windows 真机验收 |
| [DESIGN.md](../DESIGN.md) | 报错分层、标准文案、术语表与交互动效原则（配合 [cst-pilot-desktop.pen](../design/cst-pilot-desktop.pen) 与 [storybook.html](../design/storybook.html)） |
| [AGENTS.md](../AGENTS.md) | Agent 执行规则、构建包装命令与设计文件优先级 |
| [contract.md](contract.md)、[auth/API.md](auth/API.md)、[telemetry/API.md](telemetry/API.md)、[telemetry/OPERATIONS.md](telemetry/OPERATIONS.md) | 外部仓库协议（CSTOA 认证、遥测接收端）、隐私边界与部署运维手册 |
