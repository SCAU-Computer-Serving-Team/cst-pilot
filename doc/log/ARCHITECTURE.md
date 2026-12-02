# 运行日志架构

本页说明 `crates/cst-log` 的单写者实例分片模型、防重解析点目录保护、有界字节背压、有序退出释放与非阻塞 Panic 观察通道。上游采集架构见 [../collect/ARCHITECTURE.md](../collect/ARCHITECTURE.md)，日志规格见 [SPEC.md](SPEC.md)，字段与接口契约见 [API.md](API.md)。

## 日志汇聚与单写者实例分片流水线

```mermaid
flowchart LR
    subgraph Inputs["日志输入源"]
        Collect["CollectionHub 八大域事件\n(crates/cst-collect)"]
        Tracing["tracing / log 桥接事件\n(按级与去重规则接入)"]
        WebApi["POST /api/logs/web\n(经同源与限流校验)"]
        PanicHook["全局 Panic 钩子\n(AtomicBool 重入门闩)"]
    end

    subgraph LogCrate["运行日志系统 (crates/cst-log)"]
        Project["8 KiB 字节预算投影器\n(UTF-8 边界安全裁剪)"]
        Queue["有界异步队列 (desktop/server)\n上限 4096 条且 <= 8 MiB"]
        SyncWriter["单写者实例分片写入器\n(GENERIC_WRITE + FILE_SHARE_READ)"]
        CrashChannel["已验证当日目录句柄独占创建\ncrash-<role>-<pid>[.<seq>].jsonl"]
    end

    Collect & Tracing --> Project
    Project -->|"desktop / server"| Queue --> SyncWriter
    Project -->|"updater 二进制"| SyncWriter
    WebApi -->|"eventOrigin = web"| SyncWriter
    PanicHook -->|"零分配固定栈缓冲"| CrashChannel
    SyncWriter & CrashChannel --> Storage["cst_os::Storage 防重解析点验证目录\ndata/logs/YYYY-MM-DD/*.jsonl"]
```

## 内部模块职责

| 模块 | 职责 |
|---|---|
| `subscriber.rs` | 订阅进程内 `CollectionHub` 并挂载 `tracing::Subscriber` 与 `log::Log` 诊断桥接（对已通过 `collect` 发布的事件按标志去重），按 `CST_LOG` 规则执行落盘前过滤 |
| `projector.rs` | 将事件序列化为单行 JSONL。编码后超过 `8 KiB` 时，按优先级裁剪大体积属性或错误长文本，保证合法 UTF-8 与闭合 JSON，并标注 `logTruncated = true` 及原始字节数 |
| `writer.rs` | 单写者实例分片管理器：通过 `cst_os::Storage` 与锁定父目录句柄验证无重解析点路径，以 `GENERIC_WRITE` + `FILE_SHARE_READ` 独占创建 `<role>-<pid>.<seq>.jsonl`。满 `8 MiB` 或跨本机自然日时刷盘关闭旧片并创建新片。磁盘只读或写满时退化至 `2 MiB` 有界内存环 |
| `panic_hook.rs` | 仅对启用崩溃观测的实例登记静态进程元数据与已验证当日目录句柄。Panic 触发时通过线程级门闩防重入，零堆分配、不抓慢速符号栈、不碰常规写锁、不写入原始 Panic 载荷正文，在已验证目录句柄下独占新建 `crash-<role>-<pid>[.<seq>].jsonl` 写入一条 `process.panic_observed` 记录 |
| `cleanup.rs` | 按规范化数据根加非阻塞文件锁选出清理执行者，在启动与新片创建触发容量阈值时运行。以属性句柄计入活跃分片大小，仅按白名单文件名通过已验证父目录句柄删除非当前打开的历史 `.jsonl` 切片，并在目录变空后按句柄删除空日期目录，禁用递归删除 |

## 安全路径、权限与多实例隔离机制

1. **单写者独占切片消除共享协议陷阱**：每个进程实例只写带自身 `<pid>` 的分片文件，打开句柄具备完整 `GENERIC_WRITE` 权限使 `FlushFileBuffers` 严格生效，同时开放 `FILE_SHARE_READ` 供排障工具实时读取；切片轮换直接关旧开新，彻底消除跨进程追加交错与重命名 `ERROR_SHARING_VIOLATION`。
2. **提权服务安全目录验证**：提权 `cst-server.exe` 初始化日志根与执行清理前，统一使用 `cst_os::Storage` 逐级拒绝设备路径、NTFS 备用数据流与重解析点，并拒绝落在 `app/` 或 `.state/` 内的覆写路径；目录句柄仅在创建／清理短事务内持有，禁止长期钉住目录句柄阻碍 U 盘安全弹出。
3. **UAC 多账号分支兼容**：在同用户分拆令牌场景下，日期目录继承 `data/` 交互用户读权限供桌面端与资源管理器访问；在受限标准账户整进程提权场景下，桌面端检测到自身处于高完整性级别且无法降权拉起普通外壳时，界面直接提示并支持一键复制日志目录路径。

## 背压限额与有序关闭释放顺序

1. **条数与字节双上限背压**：桌面与服务端异步队列同时受 `4096` 条与 `8 MiB` 总字节硬上限约束。调用侧一律使用非阻塞 `try_enqueue`：超过 `75%` 水位时丢弃 `debug`/`info`；达到 `100%` 硬上限时连同 `warn`/`error` 一并执行有界丢弃，仅原子递增 `dropped_records` 计数器并在队列恢复后补写一条汇总 `warn`，严禁用日志失败再次触发日志。
2. **有序关闭且绝不阻塞升级与退出**：窗口关闭、`WM_ENDSESSION`、服务停止与升级交接统一执行 `停止接收新普通日志 → 写入停止边界记录 → 限时排空（<= 500ms）→ 关闭全部文件句柄 → 返回 FlushOutcome`。若存储介质卡慢导致 `500ms` 到期仍未排空，调用线程立即放弃等待以保障应用正常退出和 `cst-updater` 交接；若后台服务因会话忙取消退出，日志器自动恢复接收状态。
3. **独立更新器二进制同步直写**：`cst-updater.exe` 二进制禁用异步队列，每步事务直接同步写入 `updater-<pid>.0.jsonl` 并刷盘，确保升级与回滚全过程无异步尾行丢失。
