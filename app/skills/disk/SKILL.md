---
name: disk
description: disk 磁盘容量、硬盘识别与卷信息、SMART 健康度、整树占用排行，以及排查 C 盘满盘后的跨领域清理分类与 DO NOT 边界。
---

# disk

只读磁盘诊断工具。

## 场景选择

| 现象 | 调用 | 结束条件 |
|---|---|---|
| 确认满盘盘符 | `disk({ scope: "space" })` | 列出各卷容量与剩余空间，或标明采集异常 |
| 找大目录与大文件 | 已知具体目录直接用 `ls`；需整树排行再调 `disk({ scope: "usage", path })` | 列出高占比路径、扫描方式与是否完整 |
| 核查硬盘、卷与健康度 | `disk({ scope: "info" })`、`disk({ scope: "health" })` 或 `disk({ scope: "all" })`；疑似坏道或掉盘联查 `eventlog(disk)` 与 `sys(io)` | 列出物理盘、卷与 SMART 读数，并标明缺失项与错误 |

## 参数

| 参数 | 适用 `scope` | 约束与默认值 |
|---|---|---|
| `scope` | 全部（必填） | `space`、`info`、`health`、`usage`、`all` |
| `drive` | `space` / `info` / `health` / `all` | 可选，单盘符如 `C` 或 `C:`；省略查全部 |
| `path` | `usage`（必填） | 目标目录或卷根，传 `C:` 或 `C:\`（传 `C` 会按相对目录解析）；不可为符号链接或重解析点 |
| `top` | `usage` | 可选，排行条数，默认 `20`，上限 `100` |

## 各 scope 返回与判读

顶层统一含 `elapsedMs`（整数毫秒）。非 `usage` 分支按子功能输出 `infoNotice`、`smartNotice`、`collectionErrors`、`smartErrors` 与 `degraded`，没有通用顶层 `notice`。

| `scope` | 返回字段 | 口径与边界 |
|---|---|---|
| `space` | `space[]` | `drive`、`totalGB`、`freeGB`（单位 GiB，四舍五入到 1 位小数）与百分比 `usedPct`（按原始字节计算）。`freeGB: 0` 无法区分精确为零或舍入为零；总字节数为 0 时 `usedPct` 为 `null` |
| `info` | `physicalDisks[]`、`volumes[]`、`infoNotice?` | `physicalDisks` 含 `FriendlyName`、`SerialNumber`、`MediaType`、`BusType`、`HealthStatus`、`OperationalStatus`、`DeviceId`、`sizeGB`、`drives[]`（所承载盘符列表）、`isSystemDisk`（是否承载系统盘）；`volumes` 含 `drive`、`label`、`fs`、`driveType`、`totalGB`、`freeGB`、`physicalDiskIds[]`（对应物理盘 `DeviceId`）、`isSystemVolume`（是否为当前 Windows 系统卷）。指定 `drive` 且物理盘关联失败时保留全量 `physicalDisks`，附 `infoNotice` 与 `degraded: true` |
| `health` | `smart`、`smartNotice`、`smartErrors?` | `smart` 为数组或 `null`，固定 6 键：`DeviceId`、`Wear`、`Temperature`、`PowerOnHours`、`ReadErrorsTotal`、`WriteErrorsTotal`；单项缺失或为 `null` 表示不支持或未采集。单次上限 256 块物理盘；部分 NVMe 控制器日志在多命名空间间共享计数。指定 `drive` 关联失败时停止查 SMART（`smart: null` 并附 `smartErrors`）。未取回数据可能返回降级对象且 `isError: false`，不可据此判健康；仅访问被拒时提示管理员权限 |
| `usage` | `usage` | 见下表，扫描字段、错误与 `notice` 均位于 `usage` 内 |
| `all` | 同层合并 | 合并 `space`、`info`、`health`，不含 `usage`；全无有效数据时仍可能返回降级对象而非 `isError: true` |

## usage 字段与扫描口径

| 字段 | 含义与判读 |
|---|---|
| `method` | `native-mft`（管理员本地 NTFS 卷根与任意子目录共用只读 `$MFT` 快照，缓存未命中、过期或发生 `>= 64 MiB` / `>= 5,000` USN 变更时自动重建）或 `native-walk`（普通权限、非 NTFS、网络路径或索引回退后的并行遍历） |
| `root` / `totalGB` | 扫描根路径与整树大小（GiB）。`usage` 内所有 `*GB` 默认保留 2 位小数，极小非零值自动提高小数位 |
| `topDirs[]` | `path`、`sizeGB`、`pct`（按原始字节计算，不可用已舍入的 `totalGB` 复算）。跨深度目录父子体积不可相加；总字节数为 0 或扫描不完整时 `pct` 为 `null` |
| `topFiles[]` | 始终为数组，每项含 `path`、`sizeGB`、UTC 时间 `modified` |
| `extAgg[]` | 始终为数组，含 `ext`、`files`、`sizeGB`，最多返回 `min(top, 40)` 项；扩展名种类超上限时 `usage.notice` 提示其为下界 |
| `staleFiles[]` | 始终为数组，至少 `50 MiB` 且 1 年未修改的大文件，含 UTC 时间 `modified` |
| `stats.filesScanned` | 已扫描文件数 |
| `truncated?` / `denied[]?` | 完整 `native-mft` 扫描不输出这两项。`native-walk` 遇链接、云占位或访问限制会置 `truncated: true`（此时可不含 `degraded`）。`denied` 最多记 50 条且隐去工具包敏感路径，空数组不证明扫描完整 |
| `degraded?` / `degradedFrom?` | 整卷索引失败回退或遍历触及预算上限时置 `true`，回退原因见 `degradedFrom`。仅发生索引回退不代表后续遍历也不完整，须结合 `usage.truncated` 与 `usage.notice` 判读 |
| `notice` | 扫描统计口径、截断与扩展名下界说明 |

保护与超时规则：

1. 本地 NTFS 执行确定性硬链接去重，跨目录硬链接只归属一个确定路径。
2. 跳过符号链接与重解析目录。完全驻留云文件计逻辑大小，在线或部分驻留云占位文件按本地分配量计入（分配量未知时跳过），不下钻云占位目录。工具包敏感路径名在排行与 `denied` 中隐去，体积仍计入 `totalGB`。
3. `space`、`info`、`health` 与 `all` 超时上限 30 秒；`usage` 外层超时 215 秒。超时或整次执行期失败返回 `isError: true`（`{"error", "elapsedMs"}`）；普通权限或非 NTFS 大目录遍历超时或截断时缩小目标目录或改用 `ls` 逐级查看。

## C 盘清理分类与 DO NOT

非系统盘多为独立的文档、资料或软件目录；C 盘则常同时存放系统维护文件、教学与办公档案、文献与实验数据、聊天和邮件记录、剪辑草稿、设计预设、开发工具配置及凭据。给清理建议时，按「先看占比 -> 优先迁移与用软件自带清理 -> 再清明确缓存」的顺序推进，对不熟悉的目录只报告体积。

### 清理分类（默认保护 + 窄白名单）

| 类别 | 典型路径 | 建议做法 |
|---|---|---|
| 可直接清理的缓存与临时文件 | `%TEMP%`、`C:\Windows\Temp`（只清内部文件，跳过占用项）、`D3DSCache` 与显卡着色器缓存、浏览器 `Cache` / `Code Cache` / `GPUCache` / `DawnCache` / `Service Worker\CacheStorage`、Electron 单次解包临时目录（`SquirrelTemp`）、明确的包管理器下载缓存（`npm-cache`、`pnpm-store`、`pip`/`uv` 缓存、`.nuget`、`.cargo\registry\{cache,src}`、`.cargo\git`、`.gradle\caches`、`.m2\repository`） | 可作为低风险项清理；包管理器优先用官方命令（`npm cache clean --force`、`dotnet nuget locals all --clear`）；涉及 `.cargo`、`.gradle`、`.m2`、`.cache` 只指定缓存子目录，不动根目录与配置；不泛删 `*-updater` 目录，也不直接删除 `NVIDIA\Installer2` 等驱动安装包缓存（会影响卸载或修复） |
| 优先迁移、压缩或软件内管理的大文件 | 用户目录（桌面、`文档`、`下载`）、聊天软件数据（微信/QQ/钉钉/企业微信/飞书）、邮件本地归档（Outlook `.ost`/`.pst`、Foxmail）、音视频与设计媒体缓存（Adobe Media Cache、剪映缓存）、手机本地备份（`MobileSync\Backup`、手机助手备份）、文献与笔记库（Zotero/EndNote/NoteExpress/Obsidian）、专业与实验环境（MATLAB/CAD/Conda/工具链/本地模型/虚拟机镜像/WSL 与 Docker 虚拟盘）、系统大项（`Windows.old`、`hiberfil.sys`、`pagefile.sys`） | 聊天记录与网盘在软件设置内改存储路径；桌面/文档用属性「位置」迁移；媒体缓存、文献附件和旧模型在原软件内清理；工具链与虚拟机走官方命令（`conda env remove`、`rustup toolchain uninstall`、`cargo clean`、`docker system prune`、`Optimize-VHD`）；系统大项走 Windows「存储感知」、`cleanmgr`、`DISM`、`powercfg` |
| 需要保护的系统核心与个人配置 | `C:\Windows` 系统目录（`System32`、`WinSxS`、`Installer`、`DriverStore`）、`C:\ProgramData\Package Cache`、`C:\Program Files\WindowsApps`、`AppData\Roaming`、`AppData\Local\Programs`、`AppData\Local\Packages`、`AppData\LocalLow`、用户主目录下其余全部点目录（`%USERPROFILE%\.*`，含 SSH/云凭据、远程终端会话、IDE 与 AI 工具配置及会话记忆）、网银/教务/OA/VPN 控件与数字证书、游戏存档 | 只客观报告占用体积，不归类为缓存，也不建议直接删除或重建；遇到不认识的点目录或 `AppData` 子目录默认按本类保护 |

### DO NOT 清单

1. **DO NOT 手动删除 `C:\Windows\WinSxS`**：硬链接会让显示体积偏大，手删容易影响系统更新或启动。先用 `DISM /Online /Cleanup-Image /AnalyzeComponentStore` 查看，再按需执行 `/StartComponentCleanup`；未说明“将无法卸载已装更新”前，不附加 `/ResetBase`。
2. **DO NOT 手动删除 `C:\Windows\Installer` 或 `C:\ProgramData\Package Cache`**：保存已装软件的修复、更新与卸载包，删除后常在后续更新或卸载 Office、专业软件、驱动时报错。
3. **DO NOT 手动删除 `DriverStore`、`SoftwareDistribution`（未停更新服务时）、`$WINDOWS.~BT`、`$WinREAgent`、`Windows.old`、`System Volume Information`**：统一交由 Windows「存储感知」、管理员「磁盘清理（`cleanmgr`）」、`pnputil` 或系统保护处理；清理 `Windows.old` 前先提醒机主确认不需要回退旧版本。
4. **DO NOT 直接删除 `hiberfil.sys`、`pagefile.sys`、`swapfile.sys`**：需要调整时通过 `powercfg /h off`（或 `/h /type reduced`）与系统虚拟内存设置操作，并提前说明对休眠、快速启动和蓝屏转储的影响。
5. **DO NOT 建议清理 `C:\Windows\Prefetch`，排查蓝屏或闪退期间也不要清理 `Minidump`、`LiveKernelReports` 与 `CrashDumps`**：清 `Prefetch` 省不了多少空间反而拖慢启动；排查崩溃期间删转储会丢失分析线索。
6. **DO NOT 整目录删除 `%USERPROFILE%\.*`、`AppData\Local`、`AppData\Roaming`、`AppData\LocalLow`、`AppData\Local\Programs`、`AppData\Local\Packages` 或 `C:\ProgramData`**：这些目录分散存放软件本体、许可证、数字证书、云与远程终端凭据、AI 工具配置与会话记忆、输入法词库、设计预设和游戏存档；`.cache` 也需看清具体子目录再处理，避开仍在使用的运行时与大型模型权重。
7. **DO NOT 删除浏览器整个配置目录（`User Data\Default` / `Profile *`）或 `IndexedDB` / `Local Storage`**：里面存有书签、密码、登录态与扩展数据，只清理 `Cache`、`Code Cache`、`GPUCache`、`DawnCache`、`Service Worker\CacheStorage`。
8. **DO NOT 直接删除聊天记录、邮件归档、剪辑草稿、文献库或手机本地备份目录**：微信/QQ/钉钉/飞书目录、Outlook（`.ost`/`.pst`）/Foxmail 邮件库、剪映草稿（`Drafts`）、Adobe 工程与预设、Zotero/EndNote 文献库、手机备份均属机主重要数据，应通过对应软件自带的迁移或清理功能处理。
9. **DO NOT 直接删除虚拟机镜像、WSL/Docker 虚拟盘或云同步目录**：直接删除 `.vmdk` / `.vdi` / `.vhdx` 会丢失整套实验或开发环境，应走工具自带的清理与压缩流程；删除 OneDrive 或网盘按需占位文件（含同步后的桌面/文档）可能连带删除云端原件，应改用云盘的「释放空间」。
10. **DO NOT 建议用 `mklink /J` 迁移 `Windows\Installer`、`WinSxS`、`WindowsApps`、整个 `AppData`、`ProgramData` 或整个用户目录，也不要未经机主核对内容就清空桌面、`文档`、`下载` 或回收站**（许多教师、辅导员和学生会把重要稿件、成绩表和作业直接存在这些位置）。
