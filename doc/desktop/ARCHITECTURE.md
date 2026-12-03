# 桌面端与客户端架构

图形与终端工作台共享 `cst-client` 的状态和本机连接。桌面实现见 [9.desktop.md](../rust/plan/9.desktop.md)，终端实现见 [10.tui.md](../rust/plan/10.tui.md)。

## 包边界

```mermaid
flowchart LR
    subgraph UI["表现层 (GPUI 主线程)"]
        Desktop["crates/cst-desktop\n窗口外壳 · 着色器表面 · 工作台 · 工具卡 · 设置"]
        TUI["crates/cst-desktop/src/tui\nGPUI 视口和输入法"]
        Grid["crates/cst-tui\n纯 Rust 内存排版"]
        TUI --> Grid
    end

    subgraph Client["状态与通信层 (crates/cst-client)"]
        Workspace["WorkspaceState\n激活会话 · ComposerDraft · 图片内存预算"]
        Store["不可变状态快照 + watch 版本通知"]
        Outbox["SessionOutbox 内存发件箱"]
        Presenter["tool_presenter\n17 工具无 UI 数据投影"]
        Worker["独立 Tokio 运行时\n双路 SSE + reqwest HTTP"]
    end

    Server["cst-server (127.0.0.1)"]

    Desktop & TUI --> Workspace & Store & Outbox & Presenter
    Workspace & Outbox --> Worker
    Worker --> Store
    Worker <-->|"Bearer AppToken"| Server
```

## 客户端状态与通信（`cst-client`）

1. **启动与双向身份核验（`bootstrap.rs`）**：桌面进程保持普通完整性级别获取命名管道单实例锁，读取 `.state/server.json` 中的 PID、端口与令牌，经 Win32 核验目标进程映像路径、同一用户登录会话及后台管理员令牌，并与 `/api/health` 交叉比对。后台服务未运行时经 UAC `runas` 与 `--sanitize-env` 无窗口拉起已提权的 `cst-server.exe`。
2. **保活流与业务流隔离（`sse.rs`、`runtime.rs`）**：在独立 Tokio 线程内分开维护 `/api/app/events` 存活长连接与 `/api/events/stream` 多会话聚合业务流。聚合业务队列实施字节上限保护，超限自动合并触发目标会话与全局快照重拉，GPUI 主线程繁忙不会反压存活流。
3. **游标对齐与单调修订回执（`state.rs`、`session_store.rs`）**：会话快照携带服务端 `eventCursor` 水位与请求世代号，归并时跳过快照已覆盖帧并在重新订阅时透传 `lastEventIds`。模型、桌面与终端配置请求返回带单调 `op_revision` 的 `OpReceipt<T>`，防止先发慢请求覆盖新快照。
4. **内存发件箱与无 UI 工具投影（`outbox.rs`、`tool_presenter.rs`）**：`SessionOutbox` 负责新建会话与首条消息两阶段提交、断线只读回执核对、并发新草稿防覆盖，以及重试、编辑回填与移除操作。`tool_presenter` 将 17 个开放工具的原始 `details` 转换为统一的字段组、排行表与风险命令结构，供 GUI 与 TUI 共用。

## 桌面窗口与渲染管线（`cst-desktop`）

1. **能力内聚模块**：基于 `gpui-kit`（`0.10.0`）按业务域划分九个子模块（基础层的 `theme`、`background`、`shell`，对话层的 `workbench`、`tools`、`sessions`，配置层的 `palette`、`settings`、`auth`），每个模块内聚自身状态实体与无状态展示组件。
2. **同设备 D3D11 着色器与毛玻璃（`background/`）**：`build.rs` 在编译期通过 `naga` 与 `D3DCompile` 按固定白名单编译三款背景着色器（`blue-sky.glsl`、`night-sky.glsl`、`blue-hour.glsl`）与浮层毛玻璃着色器（`frosted-glass.glsl`）为 DXBC 字节码。运行期复用 GPUI 窗口同一个 D3D11 设备直出 `1:1` 物理像素动态背景，并在绘制档 2 / 档 3 毛玻璃浮层前截取局部底图执行高斯模糊与圆角 SDF 合成，保持正文 ClearType 亚像素抗锯齿清晰。
3. **图形消息与密码输入**：消息列表用稳定条目 ID 归属流式 Markdown、文本选区和滚动位置。BitLocker 恢复密码与普通编辑器分开，使用固定长度缓冲区并在提交与离开时清零。
4. **终端视口（`src/tui/`）**：`prepaint` 按可用像素与字体度量更新 Ratatui 网格，`paint` 读取完整帧。终端外观经 `GET/PATCH /api/app/tui-settings` 同步至 `data/config/tui.json`。无障碍节点为 `tui-viewport` 与 `tui-editor-region`。
