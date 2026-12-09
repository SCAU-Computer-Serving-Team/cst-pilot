---
name: disk
description: disk 磁盘容量、硬盘识别、SMART 健康度与整树占用排行；C 盘满盘清理分类与 DO NOT 红线。Use when 排查满盘、找大文件、查 SMART 健康度或制定 C 盘清理方案。
---

# disk

只读磁盘诊断工具，返回结构含顶层 `elapsedMs`。

## 场景与参数

| 现象 | 调用 | 参数与完成判据 |
|---|---|---|
| 确认满盘盘符 | `disk({ scope: "space", drive? })` | 列出各卷 `totalGB`/`freeGB`（GiB）与 `usedPct` |
| 已知目录找大项 | 直接用 `ls` | 列出直接子项体积与边界 |
| 整盘跨深度排行 | `disk({ scope: "usage", path, top? })` | `path` 须为盘根（如 `C:\`）或目录，不可为链接；列出高占比路径与扫描方式 |
| 查硬盘、卷与健康 | `disk({ scope: "info" \| "health" \| "all", drive? })` | 列出物理盘映射与 SMART 6 键；疑似掉盘联查 `eventlog(disk)` 与 `sys(io)` |

## 口径与降级判读

| 字段 | 含义与防误判规则 |
|---|---|
| `info` | `physicalDisks[]` 含 `drives[]`、`isSystemDisk`；`volumes[]` 含 `physicalDiskIds[]`、`isSystemVolume`。指定 `drive` 关联失败时置 `degraded: true` 并附 `infoNotice` |
| `health` | `smart[]` 含 `DeviceId`、`Wear`、`Temperature`、`PowerOnHours`、`ReadErrorsTotal`、`WriteErrorsTotal`（上限 256 盘，多命名空间 NVMe 可能共享计数）。未取回数据或 `null` 不代表健康；访问被拒才提示提权 |
| `usage.method` | `native-mft`（管理员本地 NTFS `$MFT` 快照，>= 64 MiB 或 >= 5,000 USN 变更自动重建）或 `native-walk`（普通权限/非 NTFS 并行遍历，跳过链接与云占位目录；工具包敏感路径隐去名称仍计入 `totalGB`） |
| `usage.pct` / `truncated` | 按原始字节计算，不可用 `totalGB` 复算；父子目录体积不可相加；扫描不完整时 `pct` 为 `null`、`denied` 上限 50 条。`space`/`info`/`health`/`all` 超时 30s，`usage` 超时 215s |

## C 盘清理分类与 DO NOT

原则：**先看占比 → 优先迁移与用软件自带清理 → 再清可再生缓存**；清理浏览器前先用 `ls` 枚举 `User Data` 下全部 `Profile *` 并写出各自完整子路径（禁写 `User Data\*\Cache` 中间通配符）；不认识的目录只报体积；生成清理清单前须先读 `runbook` 技能按风险分批。

| 类别 | 范围与处置 |
|---|---|
| **可安全清理缓存** | `%TEMP%`、`C:\Windows\Temp`（加 `-ErrorAction Ignore`）、`D3DSCache`、浏览器 `Cache` / `Code Cache` / `GPUCache` / `DawnCache` / `Service Worker\CacheStorage`、`SquirrelTemp`、官方命令或精确下载缓存子目录（`npm cache clean --force`、`pnpm store prune`、`dotnet nuget locals all --clear`、`.cargo\registry\{cache,src}`、`.cargo\git`、`.gradle\caches`、`.m2\repository`）。不泛删 `*-updater` 与驱动包缓存（如 `NVIDIA\Installer2`） |
| **工具运行时与迁移项** | `.cache` 下超 200 MB 或在用的运行时/模型权重不默认直删；桌面/文档/聊天记录（微信/QQ/钉钉/飞书）/邮件（`.ost`/`.pst`）/剪辑工程/文献库/虚拟机与 WSL/Docker 虚拟盘走软件内设置迁移或官方命令（`conda env remove`、`rustup toolchain uninstall`、`cargo clean`、`docker system prune`、`wsl --manage`、`DISM /StartComponentCleanup`、`powercfg`） |
| **DO NOT 直接删除** | ① `WinSxS`、`Windows\Installer`、`DriverStore`、`Prefetch`、`Package Cache`、`WindowsApps`、`$WINDOWS.~BT`、`$WinREAgent`、`Windows.old`、`System Volume Information`、`SoftwareDistribution`（未停服务时）；② `hiberfil.sys`、`pagefile.sys`、`swapfile.sys`、`.vhdx`/`.vmdk`/`.vdi`（调整虚拟内存一律指引在「系统属性 → 性能 → 虚拟内存」界面设置，不写入 `runbook`）；③ `%USERPROFILE%\.*`、`AppData\Roaming\|LocalLow\|Local\Programs\|Local\Packages` 整目录、浏览器 `User Data\Default\|Profile *` 整目录、云同步目录；④ 未经机主核对的桌面/文档/下载/回收站，以及排障期 `Minidump`/`LiveKernelReports`/`CrashDumps`；⑤ 禁止 `mklink /J` 迁移系统关键目录或整个用户/AppData 目录 |
