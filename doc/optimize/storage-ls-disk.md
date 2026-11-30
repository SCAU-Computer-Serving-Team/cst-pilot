# `ls` 与 `disk` 存储诊断引擎设计

本文记录 `ls` 与 `disk` 存储诊断工具的统一架构、数据契约与实测性能。架构决策见 [ADR-014](../ADR.md#adr-014移除-wiztree存储诊断改用纯-rust-mft-与-win32-ioctl) 与 [ADR-034](../ADR.md#adr-034统一存储诊断与文件检索引擎改用单遍流式不可变快照)。

## 一、架构分层

`ls`、`disk(usage)` 与 `fffind` 共用 `crates/cst-kit/src/storage/` 统一只读存储引擎，全链路纯 Rust 实现，零临时文件落盘，适配只读介质。

```mermaid
flowchart TD
    LS["ls（直接子项枚举 + 单子目录 ACL 隔离）"] --> GATE["freshness 门控<br/>GetDiskFreeSpaceExW 27us + 只读 USN 探测"]
    USAGE["disk(usage)（整卷/子树 TopN · 扩展名 · 陈旧文件）"] --> GATE
    FIND["fffind（全盘/目录检索 + PathGuard 活体验证）"] --> GATE
    GATE --> CACHE["cache 单飞缓存<br/>6 卷 / 512 MiB LRU · 180s 空闲回收 · 零嵌套锁"]
    CACHE --> SNAP["mft_snapshot 单遍流式构建<br/>R<=6M: FullFileSnapshot<br/>6M<R<=20M: DirSummarySnapshot"]
    LS -.->|"结构化 MftFallbackReason 回退"| WALK["walk 标准 Win32 并行遍历<br/>CreateFileW + FileIdBothDirectoryInfo"]
    USAGE -.->|"结构化 MftFallbackReason 回退"| WALK
    FIND -.->|"结构化 MftFallbackReason 回退"| WALK
```

## 二、核心机制

1. **单遍流式不可变快照（`ntfs-ng = "=0.1.2"`）**：管理员权限下的本地 NTFS 卷（未设 `CST_DISABLE_MFT=1`）通过 `ntfs-ng::Scan` 有界窗口（`window(16)`）单遍流式解析 `$MFT`，合并 `$ATTRIBUTE_LIST` 扩展记录并过滤 DOS 8.3 短名别名。单边文件主名称直接内联进 `FlatFileNode`（24 B），目录存入 `FlatDirNode`（32 B），云占位本地占用写入独立侧表，目录查找使用 `FastU64Hasher`。快照通过 `Arc<VolumeSnapshot>` 原子发布，查询全程无锁并发。
2. **双档自适应容量**：
   - `R <= 6,000,000`：构建 `FullFileSnapshot`，同时服务 `ls`、`disk(usage)` 与 `fffind`。
   - `6,000,000 < R <= 20,000,000`：自动降档为 `DirSummarySnapshot`，流式累加目录字节与在线 Top-100 大文件/扩展名/陈旧文件统计，不保留全量文件表；`fffind` 对该卷直接走并行遍历。
   - `R > 20,000,000`：直接以结构化原因回退并行遍历。
3. **三重正交失效门控与多卷 LRU**：访问缓存前校验卷身份（卷序列号与设备路径），并检查三项失效条件：
   - 卷已用空间变化 `|used_now - used_at_build| >= 64 MiB`（`GetDiskFreeSpaceExW` 单次 P50 `26.8 µs`），保障整卷未重建时净误差严格小于 `64 MiB`。
   - 只读探测 USN 变更条数 `>= 5,000` 或日志换代/溢出。
   - 距构建超过 `300 s` TTL。
   触发任一条件或缓存未命中时，无论查询卷根还是任意深度子目录，均自动淘汰旧 `Arc` 并整卷重建。缓存上限 6 卷且受 `512 MiB` 估算常驻内存预算约束（始终保留当前最新快照），空闲 `180 s` 自动回收。子目录 `ls` 与 `disk(usage)` 统一采用当前查询子树内的确定性硬链接归属。
4. **单条目容错与单子目录 ACL 隔离**：缺失未命名 `$DATA` 或孤儿父引用的单条 MFT 记录安全记 `0` 字节并累计入 `SnapshotQuality`，仅在卷级元数据损坏（损坏率 `> 1%` 或缺根目录 record 5）时回退遍历。`ls` 对每个直接子目录执行轻量权限核验，单个 `ERROR_ACCESS_DENIED` 子目录（如 `C:\System Volume Information`、`C:\Windows\CSC`）仅隐去自身大小并标 `incomplete = true`，其余可读子项保持 `native-index`。
5. **标准 Win32 并行遍历回退**：非提权、非 NTFS、UNC 及 `$MFT` 回退路径统一走 `CreateFileW` + `FileIdBothDirectoryInfo` 8 线程有界遍历（不支持时回退 `FindFirstFileExW`）。受外层 215 秒超时与 `CancelSynchronousIo` 取消控制，完成确定性硬链接去重并跳过云占位目录与符号链接。
6. **`disk` 原生存储 IOCTL 分层回退**：`space` 使用线程错误模式守卫、`GetDriveTypeW` 与远程卷 2 秒超时隔离；`info` 优先调用 `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` 与 SetupAPI；`health` 核验物理盘序列号后直读 NVMe Log `0x02` 与只读 ATA SMART，受限控制器回退单次批量 WMI `MSFT_StorageReliabilityCounter`。输出字段对齐 [API.md](../tools/API.md)。

## 三、实测基准

测试主机为 16 逻辑核 / 31.79 GiB RAM Windows 11，配备 2 块 1 TB 512e NVMe SSD（5 个 NTFS 分区，`C:` 213 万记录 / 165 万文件）。

### 3.1 独立进程快照内存与构建耗时（Release）

| 记录规模 `R` | 快照档位 | 终态常驻内存 | 构建峰值 Commit | 构建耗时 | 吞吐 |
|---:|---|---:|---:|---:|---:|
| 1M | `FullFileSnapshot` | `48.9 MiB` | `90.4 MiB` | `312 ms` | `3.21M rec/s` |
| 2M（典型系统盘） | `FullFileSnapshot` | `96.7 MiB` | `145.8 MiB` | `613 ms` | `3.26M rec/s` |
| 4M（重度开发盘） | `FullFileSnapshot` | `191.6 MiB` | `259.6 MiB` | `1,422 ms` | `2.81M rec/s` |
| 8M（4TB 常规盘） | `DirSummarySnapshot` | `85.5 MiB` | `166.8 MiB` | `2,252 ms` | `3.55M rec/s` |
| 16M（4TB 极端盘） | `DirSummarySnapshot` | `170.6 MiB` | `293.0 MiB` | `4,488 ms` | `3.56M rec/s` |

### 3.2 并发查询、缓存轮换与 Win32 遍历

| 测试项 | 规模与条件 | 实测结果 |
|---|---|---|
| 8 线程无锁并发混合查询 | 200 万记录快照上并发执行 40 次 `ls` + 40 次 `disk(usage)` + 40 次 `fffind` | 总耗时 `364.2 ms`；`ls` P50 `10.5 µs`，`usage` P50 `14.26 ms`，`fffind` P50 `36.94 ms`；零额外堆增长 |
| 4 卷轮换与空闲回收 | 依次构建 `2.0M -> 0.5M -> 0.7M -> 1.5M`，2 卷 LRU 上限 | 历史峰值锁定 `158.3 MiB`，空闲回收后降至 `4.2 MiB` |
| `GetDiskFreeSpaceExW` 体积门控 | 10,000 次真实 `C:\` 调用 | P50 `26.8 µs` / P95 `86.6 µs` |
| 标准 Win32 8 线程遍历 | `crates/`、`System32`（2.4 万文件）、`Program Files`（8.4 万文件） | `2.24 ms` / `25.76 ms` / `190.93 ms` |
| `disk` 原生 IOCTL（20 轮 P95） | `disk(space)` 5 卷 / `disk(health)` 2 块 NVMe | `0.6 ms` / 非提权 `6.9 ms`（提权 `10.2 ms`） |
