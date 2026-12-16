---
name: disk
description: disk 磁盘容量、物理盘映射、SMART 健康度与整树占用排行，以及 C 盘满盘清理分类与 DO NOT 红线。Use when 排查满盘、找大文件、查 SMART 健康度或制定 C 盘清理方案。
---

# disk

只读磁盘与目录树占用诊断工具。`space`/`info`/`health`/`all` 超时 30s，`usage` 超时 215s，参数定义见工具 Schema。

## 选型与参数边界

| 目标 | 推荐调用 | 易踩边界 |
|---|---|---|
| 确认满盘盘符 | `disk({ scope: "space", drive? })` | 容量单位为 GiB。网络盘单盘限时 2s 且最多并发 4 盘，超时记入 `collectionErrors` |
| 已知大目录找直接子项 | 直接改用 `ls` | `ls` 更快定位单层目录，避免整树遍历 |
| 整盘或大目录跨深度排行 | `disk({ scope: "usage", path, top? })` | 必填 `path`（不可为链接或云占位目录），忽略 `drive`，`top` 默认 20、上限 100。在 `codemode` 中结果包在 `res.usage` 下（其余 scope 在顶层） |
| 查硬盘映射与 SMART | `disk({ scope: "info" \| "health" \| "all", drive? })` | 跳过未插盘光驱。疑似掉盘联查 `eventlog(disk)` 与 `sys(io)` |

## 引擎口径与防误判

| 维度 | 源码真实口径 |
|---|---|
| `usage`（`native-mft`） | 管理员本地 NTFS 走 `$MFT` 快照（鲜度门限 `300s` TTL、`>= 64 MiB` 波动或 `> 5,000` 条 USN 变更自动重建），返回对象**不含 `truncated`/`denied`/`degraded` 字段**。记录数在 `600 万–2,000 万` 的超大卷仅根目录走 `native-mft`，子目录附 `degradedFrom` 并回退 `native-walk` |
| `usage`（`native-walk`） | 普通权限或非 NTFS 走并行遍历，跳过符号链接与云占位目录。遇权限拒绝或云占位目录置 `truncated: true` 与 `pct: null`（`denied` 上限 50 条），仅超时或预算耗尽时置 `degraded: true`。云占位文件在 `$MFT` 与主遍历路径按本地占用字节计（纯云端文件计 `0`） |
| 体积与占比 | `pct` 按原始字节计算，不可用 `totalGB` 复算，父子目录体积不可相加。工具包敏感路径隐去名称但仍计入 `totalGB`。`staleFiles` 定义为 `>= 50 MiB` 且 `>= 365 天`未修改 |
| `info` 与 `health` | 原生 IOCTL `smart[]` 固定 6 键（NVMe 读/写错误恒 `null`，ATA 磨损与读/写错误恒 `null`）。回退 WMI 时返回 WQL 原始键且 `DeviceId` 可能为整数，部分盘失败同时出现 `smart[]`、`smartErrors[]` 与 `degraded: true`。SetupAPI 兜底时 `HealthStatus`/`OperationalStatus` 为 `null`，未匹配卷的物理盘不写 `drives[]`/`isSystemDisk`。任何 `null` 或缺数据均不可推断健康，仅真实拒绝访问才提示提权 |

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `目标路径不是普通目录` / `无法解析` | `path` 指向文件、链接、云占位目录或失效挂载点 | 改查真实目标目录或上一级目录 |
| `诊断超时`（`usage` 215s） | 非提权全盘或超大目录遍历耗时过长 | 改用 `ls` 从盘根逐层下钻定位大目录，再对单个子目录查 `usage` |
| `物理盘与卷信息采集全部失败` | Win32/SetupAPI 与 WMI 均无可用数据 | 先用 `disk(space)` 确认盘符就绪，并提醒队员核查 WMI 服务状态 |

## C 盘清理分类与 DO NOT

清理原则是先看占比，优先迁移与用软件自带清理，再清可再生缓存。清理浏览器前先用 `ls` 枚举 `User Data` 下全部 `Profile *` 并写出各自完整子路径（禁写 `User Data\*\Cache` 中间通配符）。不认识的目录只报体积，生成清理清单前必须先读 `runbook` 技能按风险分批。

| 类别 | 范围与处置 |
|---|---|
| **可安全清理缓存** | `%TEMP%`、`C:\Windows\Temp`（加 `-ErrorAction Ignore`）、`D3DSCache`、浏览器 `Cache`/`Code Cache`/`GPUCache`/`DawnCache`/`Service Worker\CacheStorage`、`SquirrelTemp`，以及官方命令或精确下载缓存子目录（`npm cache clean --force`、`pnpm store prune`、`dotnet nuget locals all --clear`、`.cargo\registry\{cache,src}`、`.cargo\git`、`.gradle\caches`、`.m2\repository`）。不泛删 `*-updater` 与驱动包缓存（如 `NVIDIA\Installer2`） |
| **工具运行时与迁移项** | `.cache` 下超 200 MB 或在用的运行时与模型权重不默认直删。桌面、文档、聊天记录（微信/QQ/钉钉/飞书）、邮件（`.ost`/`.pst`）、剪辑工程、文献库以及虚拟机与 WSL/Docker 虚拟盘，一律走软件内设置迁移或官方命令（`conda env remove`、`rustup toolchain uninstall`、`cargo clean`、`docker system prune`、`wsl --manage`、`DISM /StartComponentCleanup`、`powercfg`） |
| **DO NOT 直接删除** | 1. 系统目录：`WinSxS`、`Windows\Installer`、`DriverStore`、`Prefetch`、`Package Cache`、`WindowsApps`、`$WINDOWS.~BT`、`$WinREAgent`、`Windows.old`、`System Volume Information`、未停服务时的 `SoftwareDistribution`。2. 系统与镜像文件：`hiberfil.sys`、`pagefile.sys`、`swapfile.sys` 与 `.vhdx`/`.vmdk`/`.vdi`（虚拟内存一律指引在「系统属性 → 性能 → 虚拟内存」调整，不写入 `runbook`）。3. 用户配置与同步目录：`%USERPROFILE%\.*`、`AppData\Roaming\|LocalLow\|Local\Programs\|Local\Packages` 整目录、浏览器 `User Data\Default\|Profile *` 整目录与云同步目录。4. 未经机主核对的桌面/文档/下载/回收站，以及排障期 `Minidump`/`LiveKernelReports`/`CrashDumps`。5. 禁止用 `mklink /J` 迁移系统关键目录或整个用户/AppData 目录 |
