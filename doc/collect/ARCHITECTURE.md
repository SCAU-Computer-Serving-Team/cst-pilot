# 信息收集架构

本页说明 `crates/cst-collect` 的纯内存依赖边界、按宿主实例隔离的持有模型、轻量发布协议与双下游分流机制。采集范围见 [SPEC.md](SPEC.md)，事件契约见 [API.md](API.md)。

## 全软件采集与双下游分流拓扑

```mermaid
flowchart TB
    subgraph AppProc["软件端常驻进程 cst-pilot.exe"]
        Tui["cst-tui (纯排版状态机，返回轻量动作事件)"]
        AppSrc["cst-desktop · cst-client (签发 X-CST-Request-Id) · cst-search"]
        AppHub["桌面宿主 CollectionHub"]
        AppLog["下游：cst-log -> desktop-<pid>.<seq>.jsonl"]
        Tui --> AppSrc --> AppHub --> AppLog
    end

    subgraph SrvProc["后台服务常驻进程 cst-server.exe"]
        Hooks["pi-session 既有 11 钩子与会话订阅"]
        SrvSrc["cst-server · cst-kit (14 开放工具/认证/升级) · cst-search"]
        SrvHub["KitHost 实例级 CollectionHub (按 kit_root 隔离)"]
        SrvLog["下游 1：cst-log -> server-<pid>.<seq>.jsonl / web-<pid>.<seq>.jsonl"]
        SrvTele["下游 2：telemetry (保留原注入 Clock/Environment/未截断错误与 await 关闭屏障)"]
        Hooks --> SrvTele
        Hooks & SrvSrc --> SrvHub --> SrvLog
    end

    subgraph UpdProc["独立更新器进程 cst-updater.exe"]
        UpdSrc["cst-updater 二进制事务步骤 (离线验签库不挂载)"]
        UpdHub["更新器实例 CollectionHub"]
        UpdLog["下游：cst-log 同步直写 -> updater-<pid>.<seq>.jsonl"]
        UpdSrc --> UpdHub --> UpdLog
    end
```

## 工作区依赖与职责纯度

| 包路径 | 依赖与运行时约束 | 接入方式 |
|---|---|---|
| `crates/cst-collect` | **仅依赖 `serde`、`serde_json`**（不依赖 `cst-os`、`tokio` 或 Win32 API） | 纯数据类型、归一化纯函数、敏感查询串剥离辅助与无阻塞订阅中心 `CollectionHub` |
| `crates/pi-{ai,agent,session,runtime}` | 零 `cst-*` 依赖 | 保持上游核心纯净；`pi-ai` 重试层仅暴露可选中性回调接口（空指针时零开销），由 `cst-kit` 接入用于本地诊断 |
| `crates/cst-tui` | 自身无异步函数与直接 `tokio` 依赖，执行期无需启动异步运行时（仅链接 `cst-client` DTO 与客户端句柄类型） | 作为同步纯状态机向 `cst-desktop` 返回命令执行与排版耗时摘要，由桌面宿主统一发布 |
| `crates/cst-updater` | 库目标保持零日志初始化副作用 | 仅在 `cst-updater.exe` 二进制入口挂载 `CollectionHub` 与同步日志后端；`xtask` 调用其离线验签库时不初始化日志 |
| `crates/cst-kit`、`crates/cst-server` | 按 `Kit` / `KitHost` 实例独立持有 `Arc<CollectionHub>`（不放入跨根全局静态表） | 会话桥接器先执行遥测原状态机（开启时），再向 `CollectionHub` 发布结构化事件；避免 `Hub -> Telemetry -> Host` 循环强引用 |
| `crates/cst-log` | 依赖 `cst-collect` 与 `cst-os` | 实现 `EventSubscriber`，在回调内仅做有界投影与非阻塞 `try_enqueue`（更新器二进制除外） |

## 核心组件划分

| 模块 | 职责 |
|---|---|
| `domain.rs` | 八大采集域位掩码 `EventDomain`、严重级别与 `SubscriptionFilter` |
| `event.rs` | 统一信封 `CollectedEvent`（含 `processInstanceId`、`eventOrigin`、编译期 `crateName`）与按事件分型的 `CollectedPayload` |
| `sanitize_url.rs` | URL、路由路径与嵌套文本硬凭据清洗函数：剥离 `ticket`、`token`、`code`、`key` 等查询参数（含大小写、受限递归嵌套与百分号编码变体），掩码请求头与认证凭据，保留路径与安全业务参数 |
| `normalize.rs` | 无状态纯函数：默认 `toolScope`、`AgentToolResult` 特征提取与只读币种表查询 |
| `tracker.rs` | 按 `(hostSessionGeneration, turnId, toolCallId)` 复合键管理的在途计时表，分别为模型请求与工具调用设独立有界容量，取消或超时主动清理，缺失耗时返回 `None`（禁止补 `0`） |
| `hub.rs` | `CollectionHub`：以单原子 `combined_filter` 合并域掩码与最小级别，维护 `RwLock<Arc<[SubscriberSlot]>>` 快照切片，在锁外读取订阅过滤器、调用订阅回调并析构旧快照，支持重入与回调异常计数 |

## 热路径开销与隔离约束

1. **前置过滤短路**：调用点构造动态字符串或摘要前先检查 `hub.is_enabled(domain, level)`；无匹配订阅者时零堆分配直接跳过。
2. **遥测控制面与采集观察面分离**：`telemetry` 的会话定稿（`finalize_telemetry`）、进程关闭预算（`close_process`）、受控时钟（`Clock`）与双命名管道存活证明（`Owner`）保持原有直接控制链路，不经过 `CollectionHub` 折算，确保遥测行为与可测性零变化。
