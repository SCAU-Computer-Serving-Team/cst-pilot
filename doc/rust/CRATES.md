# Rust 工作区子包定位

本页记录 `crates/` 工作区各包的编译产物、所属进程与修改入口。系统拓扑与进程关系见 [ARCHITECTURE.md](../ARCHITECTURE.md)，阶段路线见 [0.PLAN.md](plan/0.PLAN.md)。

## 命名约定

- `pi-*`：对齐上游 Pi `1.5.0` 的通用核心层，不放 CST Pilot 业务规则。
- `cst-*`：CST Pilot 专用层。`cst-server`、`cst-updater`、`cst-desktop` 产出可执行文件，其余为库包。

## 子包速查表

| 包目录 | 编译产物 | 所属进程 | 常见修改入口 |
|---|---|---|---|
| `crates/pi-ai` | 库 | 后台服务（经 `cst-server`） | 模型协议适配、流式事件、内置模型目录 |
| `crates/pi-agent` | 库 | 后台服务（经 `cst-server`） | Agent 循环、工具参数校验、并发工具调度 |
| `crates/pi-session` | 库 | 后台服务（经 `cst-server`） | JSONL v3 会话树、压缩、静态扩展接口、恢复日志 |
| `crates/pi-runtime` | 库 + `pi` CLI | 后台服务（库）/ 上游 CLI 验证 | 设置与模型管理、资源加载、SDK、`codemode`/`mcp` 可选编译开关 |
| `crates/cst-os` | 库 | 后台服务、更新器、软件端共用 | 根目录解析、`.state/server.json` 发现记录、`ProcessIdentity`、安全路径与内核锁、JSON 辅助 |
| `crates/cst-collect` | 库 | 后台服务、更新器、软件端共用 | 纯内存（仅依赖 `serde`/`serde_json`）八大域运行信息收集（`CollectedEvent`）、公共字段归一化与实例级 `CollectionHub`（详见 [collect/ARCHITECTURE.md](../collect/ARCHITECTURE.md)） |
| `crates/cst-log` | 库 | 后台服务、更新器、软件端共用 | 订阅 `cst-collect` 并接管 `tracing`/`log`/Panic、防重解析点目录校验、按 `<role>-<pid>.<seq>.jsonl`（`8 MiB / 8 KiB`）单写者分片落盘与容量清理（详见 [log/ARCHITECTURE.md](../log/ARCHITECTURE.md)） |
| `crates/cst-search` | 库 | 后台服务与软件端共用 | 拼音（全拼／简拼／多音字）加受限模糊匹配引擎、片段裁剪、跨端搜索接口 DTO |
| `crates/cst-updater` | 库 + `cst-updater.exe` | 独立更新器进程 / 离线验签库 | Ed25519 验签与归档验树、升级布局白名单、事务替换与中断恢复、`cst-updater.exe` |
| `crates/cst-kit` | 库 | 后台服务（经 `cst-server`） | 17 个诊断工具、BitLocker、Runbook、CSTOA 认证、双端遥测、联网升级检查与拉起编排 |
| `crates/cst-server` | 库 + `cst-server.exe` | 公用后台服务进程 | 服务发现、通道控制、HTTP/SSE 路由、会话池、收件箱、会话导出 |
| `crates/cst-client` | 库 | 软件端进程 | 桌面单实例唤醒锁、进程令牌双向核验、双路 SSE 状态归并、共享工作区草稿（`48 MiB` 图片预算）、乐观发件箱与 17 工具无 UI 投影 |
| `crates/cst-desktop` | 库 + `cst-pilot.exe` | 软件端进程 | GPUI 桌面窗口外壳、D3D11 天空与毛玻璃表面、流式对话与多模态中文输入隔离、17 工具卡片与 BitLocker 逐字节清零输入、会话树／原生导出预览／`Ctrl+P` 与 `Ctrl+O` 双快捷面板、四分类设置、CSTOA 离线二维码登录与软件升级控制 |
| `crates/xtask` | 可执行工具（不纳入 `default-members`） | 本地打包与校验 | 纯 Rust 发行装配（`dist`，含静态 CRT 与内嵌前端）、干净发行树校验（`verify-tree`）与隔离解压验证 |
| `crates/cst-tui` | 库（零 GPUI 依赖） | 软件端进程（仅内嵌于 `cst-pilot.exe`，不独立启动） | 窗口内置 TUI 内存网格排版、复用品牌头、Markdown 与工具紧凑投影、斜杠命令与多行编辑器（详见 [10.tui.md](plan/10.tui.md)） |
