# 项目总览

CST Pilot 是计算机维护队（CST）的便携式 Windows 现场诊断工具。维修队员从 U 盘启动程序，调用原生只读诊断接口排查软硬件故障，并按需生成修复命令清单或执行受控的 BitLocker 操作。

程序基于自研 Rust Pi 核心构建，零宿主安装，所有状态限制在工具包目录内。本机后台服务统一支撑 GPUI 桌面端、同窗内置 TUI 与本机 Web 三个界面。

---

## 系统拓扑

```mermaid
flowchart TB
    subgraph Kit["便携工具包 (Windows 10/11 x64)"]
        subgraph AppProc["软件端进程 cst-pilot.exe"]
            Desktop["GPUI 桌面视图 (cst-desktop)"]
            TUI["内置终端视图 (cst-tui)"]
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

各子包的依赖边界与编译约束由 [arch-boundaries.test.mjs](../src/test/arch-boundaries.test.mjs) 自动检验，具体依赖关系见 [Cargo.toml](../Cargo.toml)。

| 模块 | 源码入口 | 核心职责 |
|---|---|---|
| 通用核心层 | [crates/pi-ai](../crates/pi-ai)、[pi-agent](../crates/pi-agent)、[pi-session](../crates/pi-session)、[pi-runtime](../crates/pi-runtime) | 多协议流式模型调用、Agent 循环与参数校验、JSONL v3 会话树与压缩、静态扩展与配置运行时。与业务层零反向依赖 |
| 系统原语 | [crates/cst-os](../crates/cst-os) | 工具包四区目录定位、跨进程命名管道锁与原子文件原语 |
| 业务与工具核 | [crates/cst-kit](../crates/cst-kit) | 开放工具白名单（见 [kit.rs](../crates/cst-kit/src/kit.rs)）、Windows 原生诊断与存储扫描（见 [storage/mod.rs](../crates/cst-kit/src/storage/mod.rs)）、联网检索、命令清单 `runbook`、BitLocker 控制、CSTOA 认证、遥测与升级客户端 |
| 后台服务 | [crates/cst-server](../crates/cst-server) | 单实例服务托管、通道门禁、HTTP/SSE 路由、会话池、持久化输入收件箱、交互桥接与会话导出 |
| 运行采集与日志 | [crates/cst-collect](../crates/cst-collect)、[crates/cst-log](../crates/cst-log) | 纯内存事件归一化与按域广播；按实例分片的 JSONL 结构化排障日志落盘 |
| 会话检索 | [crates/cst-search](../crates/cst-search) | 标题与正文的拼音、模糊及片段高亮索引 |
| 软件端与三端视图 | [crates/cst-client](../crates/cst-client)、[cst-desktop](../crates/cst-desktop)、[cst-tui](../crates/cst-tui) | 客户端连接与状态同步；GPUI 桌面工作台与同窗 Ratatui 内存网格终端视图 |
| 本机 Web 端 | [src/web/frontend](../src/web/frontend) | React 19 单页应用、`SharedWorker` 多会话聚合流、工具卡片、分支树与会话导出预览 |
| 独立更新器与装配 | [crates/cst-updater](../crates/cst-updater)、[crates/xtask](../crates/xtask) | 原位升级预写事务、健康检查与自动回滚；纯 Rust 发行包构建与验签工具 |

---

## 核心链路与运行边界

### 1. 双进程与三端通道

1. **权限拆分**：桌面窗口按当前用户普通权限运行，保证文件拖放与系统热键可用。公用后台服务 `cst-server` 启动时统一校验管理员令牌并经 UAC 提权；独立 Web 调试入口按当前终端权限运行并如实报告权限降级。
2. **存活与通道正交**：`AppPresence` 负责跟踪软件端长连接并在断线宽限后退出后台服务；`ChannelMode` 独立控制软件端活跃（`AppActive`）与网页端活跃（`WebActive`）写门禁，防止重连覆盖操作权。
3. **多会话托管与外观独立**：后台服务统一托管活跃会话与持久化收件箱，切换视图或关闭网页标签不中断后台推理。三端共享会话历史、认证凭据和模型设置，各自的外观主题与窗口几何按端独立保存。

### 2. 诊断工具、命令清单与 BitLocker

- **只读诊断与受控白名单**：开放工具列表固定定义于 [kit.rs](../crates/cst-kit/src/kit.rs)，禁用通用命令执行与文件写入工具。所有工具返回结构化 JSON，区分业务数据、口径说明（`notice`）、部分降级（`degraded`）与错误（`isError`）。
- **命令清单（`runbook`）**：常规修复由队员手动执行。模型通过 `runbook` 创建或修订按风险分档（`safe` / `low` / `confirm`）的命令方案，导出为 UTF-8 BOM + CRLF 格式 `.txt` 供系统记事本打开，禁止生成可执行脚本，高风险不可逆操作禁止写入清单。
- **BitLocker 控制**：支持只读 `status` 与受控的 `unlock` / `decrypt`。恢复密码默认走本地界面独立隐藏输入通道，不进入模型上下文、会话记录、日志或遥测；异常中断后须先实时复查卷状态，禁止自动重放。

### 3. 软件内原位升级

启动后后台非阻塞检查远端签名清单，安装前须由用户确认。升级包必须通过编译期官方 Ed25519 公钥对清单与 `SHA256SUMS` 的双重验签及全树哈希核验。独立更新器在原进程退出后按预写事务替换只读程序区并保留用户数据，拉起新版健康检查失败或中断时自动逆序回滚。

### 4. 键盘友好交互

桌面端与 Web 端保持「输入态」「浏览态」「浮层与弹窗态」三态闭环，支持 `↑↓←→`、`Enter` / `Space`、`Ctrl+J` 与分层 `Esc` 完成日常排查与管理。中文输入法组合态拥有最高优先级，组合期内按键全部交还输入法。未完批次见 [9.4.keyboard-navigation.md](rust/plan/9.4.keyboard-navigation.md)。

### 5. 扩展 Hook 清单

扩展生命周期 Hook 在 [kit.rs](../crates/cst-kit/src/kit.rs) 的 `CstPilotExtension::register` 中挂载到 `pi-session` 事件，Runbook 单步执行终态 Hook 由后台服务在步骤结束后触发并回写会话上下文：

| 模块 | 触发时机 | 职责 |
|---|---|---|
| [activity.rs](../crates/cst-kit/src/update/activity.rs) | `on_input`、`on_before_provider_headers`、`session_before_*` | 更新或停机期间拦截新请求与会话变更 |
| [service.rs](../crates/cst-kit/src/update/service.rs) | `register_simple_command` | 注册 `/update` 斜杠命令 |
| [credentials.rs](../crates/cst-kit/src/bitlocker/credentials.rs) | `on_message_end`、`on_context`、`on_tool_result`、`agent_end` / `session_start` / `session_shutdown` | BitLocker 密码与恢复密钥脱敏、会话边界清理内存密钥 |
| [env_hook.rs](../crates/cst-kit/src/env_hook.rs) | `on_before_agent_start` | 首轮、环境变更或压缩裁剪后注入隐藏环境快照（`display: false`） |
| [runbook_exec.rs](../crates/cst-server/src/session/runbook_exec.rs)、[exec.rs](../crates/cst-kit/src/runbook/exec.rs) | Runbook 单步执行结束或被 `guard` 拦截后 | 脱敏并用 Spotlighting 围栏封装终态与截断说明，静默写入 `cst-runbook-exec`（`display: false`、`trigger_turn: false`），不立即触发模型；下次发消息时由 [messages.rs](../crates/pi-session/src/messages.rs) 合并上下文、保留最近 4 条完整记录并压缩更早摘要 |
| [kit.rs](../crates/cst-kit/src/kit.rs)（`auth`） | `register_provider`、`agent_start` / `agent_end` / `session_shutdown` | 注册 CSTOA Provider，驱动 OAuth 令牌刷新与停机取消 |
| [kit.rs](../crates/cst-kit/src/kit.rs)（`pwsh`） | `session_shutdown` | 会话关闭时调用 `pwsh.shutdown_idle().await` 回收空闲只读 PowerShell 沙箱 Worker |
| [sdk.rs](../crates/cst-kit/src/telemetry/sdk.rs) | `on_input`、`on_before_provider_headers`、`on_after_provider_response`、`on_turn_end`、工具与会话生命周期 | 采集遥测耗时、Token、错误与回合指标 |
| [collect_bridge.rs](../crates/cst-kit/src/collect_bridge.rs) | `on_input`、`on_before_provider_headers`、`on_after_provider_response`、`on_turn_end`、消息/工具/会话生命周期 | 桥接会话运行事件到 `cst-collect` 结构化日志 |

---

## 目录分区与安全隔离

工具包按四区隔离持久化状态（代码定义见 [crates/cst-os/src/layout.rs](../crates/cst-os/src/layout.rs)，支持 `CST_PILOT_ROOT` / `CST_PILOT_DATA_DIR` 隔离调试）：

| 目录 | 归属与用途 | 隔离规则 |
|---|---|---|
| `app/` | 只读程序区：后台服务、更新器、运行期提示词（[app/prompts](../app/prompts)）、诊断技能（[app/skills](../app/skills)）、引导脚本（`app/tools/pwsh-bootstrap.ps1`）、默认模板、共享字体与遥测配置 | 随包分发，在线升级经双重验签替换 |
| `data/` | 用户持久数据区：`config/`（模型、三端外观、凭据）、`sessions/`、`inbox/`、`exports/`、`plans/`、`telemetry/`、`logs/` | 升级完整保留；`auth.json`、`models.json` 等凭据文件禁止进入发行包与日志 |
| `artifacts/` | 现场交付产物区：按日期归档的命令清单 `.txt` 与会话导出 PNG / 离线 HTML | 排他原子写入，导出读取核验 SHA-256 |
| `.state/` | 运行态与锁目录：`server.json` 服务凭证、写锁、升级事务与临时目录 | `PathGuard` 全面封锁模型工具访问 |

三项隔离红线：

1. **项目上下文隔离**：运行期固定关闭宿主目录的上下文文件、技能与提示词加载，忽略机主目录中的 `AGENTS.md` / `.pi/`，且本仓库的 [AGENTS.md](../AGENTS.md) 禁止进入发行包。
2. **本地敏感路径拦截**：`PathGuard` 在文件检索与读取入口解析真实路径和文件身份，阻断凭据文件、`.state/` 及其硬链接/符号链接别名、未驻留云文件、设备路径与 NTFS 备用数据流。
3. **默认离线与 SSRF 防护**：默认关闭通用核心的版本检查与官方遥测；联网请求关闭环境代理，每次请求与重定向前解析 DNS 并阻断回环及私网地址，仅按 `web-search.json` 配置放行 TUN 假 IP 网段。

---

## 仓库文档索引

| 文档 | 职责 |
|---|---|
| [README.md](../README.md) | 项目入口、启动命令与顶层目录说明 |
| [OVERVIEW.md](OVERVIEW.md) | 本文件：系统架构、模块入口、核心链路与安全边界 |
| [TASKS.md](TASKS.md) | 当前未完成的阶段任务、待决议题与实机验收清单 |
| [ADR.md](ADR.md) | 跨模块架构决策记录（结论、依据、放弃方案） |
| [TESTING.md](TESTING.md) | 本地验证命令、`winapp` 桌面自动化速查与 Windows 真机兼容验收清单 |
| [DESIGN.md](../DESIGN.md) | 报错分层、标准中文句式、术语表与交互动效原则（配合 [cst-pilot-desktop.pen](../design/cst-pilot-desktop.pen) 与 [storybook.html](../design/storybook.html)） |
| [AGENTS.md](../AGENTS.md) | Agent 执行规则、构建包装命令与设计文件优先级 |
| [contract.md](contract.md)、[auth/API.md](auth/API.md)、[telemetry/API.md](telemetry/API.md) | 对接外部仓库（CSTOA 认证端、Go 遥测接收端）的线协议与隐私边界 |
| [telemetry/OPERATIONS.md](telemetry/OPERATIONS.md) | 外部遥测接收端部署、巡检与回退手册 |
