---
name: pwsh
description: pwsh 只读内置 PowerShell 7.6 LTS 诊断与网络排障沙箱。Use when 查询网络配置、DNS/端口连通性、防火墙、注册表、证书或专用工具未覆盖的系统内置模块状态。
---

# pwsh

在降权（Medium 完整性级别）且禁子进程的常驻单进程内置 PowerShell 7.6 LTS 沙箱中执行只读查询。参数与基础限制见工具 Schema，本手册聚焦脚本写法、结果判读与报错恢复。

## 选型分界

| 场景 | 选用通道 | 说明 |
|---|---|---|
| 网络配置与连通性 | `pwsh` | `Get-NetIPAddress`/`Get-NetRoute`/`Get-DnsClientServerAddress`/`Resolve-DnsName`/`Test-Connection`/`Test-NetConnection`/`Get-NetFirewallProfile`/`Show-NetFirewallRule` |
| 系统长尾查询 | `pwsh` | 注册表（`HKLM:\`/`HKCU:\`，其他根键用 `Registry::HKEY_CLASSES_ROOT\...`）、证书（`Cert:\LocalMachine\My`）、环境变量（`$env:`）及 `NetAdapter`/`ScheduledTasks`/`PrintManagement`/`ConfigDefender`/`Appx`/`Storage`/`Microsoft.PowerShell.LocalAccounts`/`SecureBoot`/`TrustedPlatformModule`/`CimCmdlets`。查 SMB 共享请用 `Get-CimInstance -Namespace root/Microsoft/Windows/SMB -ClassName MSFT_SmbShare`（`SmbShare` 模块初始化依赖磁盘提供程序，沙箱内不可导入） |
| 本地文件、目录与外部 CLI | `read` / `ls` / `fffind` / `ffgrep` | 沙箱已移除 `FileSystem` 提供程序与外部程序路径，且 `$env:PATH` 仅含最小系统目录（宿主与 `runbook` 实际使用的完整 `PATH` 须通过 `pwsh` 读注册表 `HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment` 与 `HKCU:\Environment` 核查）。对 `C:\...` 调 `Test-Path` 会静默返回 `False`，调 `Get-Command` 查 `npm`/`scoop`/`dotnet` 等外部工具会返回空 |
| BitLocker 解锁与状态 | `bitlocker` | 沙箱已禁用 `BitLocker` 模块 |
| 写配置与外部 `.exe` | `runbook` / 内置 PowerShell 终端 | 写配置或跑 `netsh`/`ipconfig`/`powercfg`/`schtasks`/`bcdedit`/`dism`/`sfc` 优先走 `runbook` 卡片。受权限限制读不到的系统项，指引队员打开内置 PowerShell 终端补查 |

## 一次写对的 6 条规则

1. **受限语言模式造对象**：禁用 `[pscustomobject]@{}`、`New-Object`、`Add-Member` 与非核心 .NET 类方法。改用哈希表 `@{ k = $v }`、`[ordered]@{}` 或 `Select-Object @{ n='k'; e={...} }`。
2. **静态字面量与 PS 7.6 `Test-Connection` 规则**：`Get-CimInstance` 的 `-ClassName`/`-Query`、`Get-CimAssociatedInstance` 的 `-ResultClassName`（必填，禁泛化根基类）以及网络探针目标主机与 `-Server` 均须写静态字面量，禁本机回环（`localhost`/`127.*`/`::1`）。禁用 Splatting（`@params`）和歧义参数缩写。`Test-Connection` 使用 `-TargetName`（兼容别名 `-ComputerName`），禁止 `-Repeat`/`-AsJob`/`-Source`/`-Credential`，允许 `-Count`（`1–4`）、`-Delay`（`1–2`）、`-TimeoutSeconds`（`1–5`）；默认 Ping 返回 `PingStatus`，`-Quiet` 与默认 `-TcpPort` 返回布尔值，`-TcpPort -Detailed` 返回 `TcpPortStatus`。
3. **注册表去噪音与先筛再转**：`Get-ItemProperty` 后接 `Select-Object * -ExcludeProperty PS*`。大集合先用 `Where-Object`/`Select-Object` 挑字段，再接 `ConvertTo-Json -Depth 4 -Compress`，避免触及完整帧 `4 MiB` 上限。
4. **纯 JSON 才自动解包至 `data`**：给 `codemode` 返回对象时，脚本仅输出一次 `ConvertTo-Json -Depth 4 -Compress`，不混印文本标题行。合法 JSON 接近 `50 KiB` 时工具可能清空 `output` 仅保留 `data`，读取时优先检查 `data`。
5. **作用域与沙箱禁用的 PS 7 并发语法**：每次执行后自动清空全局变量、函数、别名、偏好与环境变量，跨步保存状态用 `codemode` 变量。不定义 `global:`/`script:` 函数，局部函数名避开内置短别名（如 `r`/`h`/`ls`/`ps`/`sc`）。禁文件重定向（`>`）、后台符 `&`、`ForEach-Object -Parallel` 与 `Get-Error`/`Get-CmsMessage`/`Get-PSHostProcessInfo`；支持管道链 `&&`/`||`、空合并 `??` 与三元 `? :`。
6. **串行合并与超时**：Worker 底层串行执行，在 `codemode` 中将同类查询合并进 1 个脚本返回组合哈希表，避免同批并发多路 `tools.pwsh` 互相排队。首次按需加载大模块或耗时探测传 `timeoutSec: 25` 或 `30`。

## 报错原因与结果判读

| 返回信号 / `errorKind` | 常见真实原因 | 正确处置 |
|---|---|---|
| `blocked`（含 `rule`） | 命中只读护栏：`A1` 重定向/`--%`、`A2` 禁用命令/动态调用/后台 `&`/`-Parallel`、`A3` 越界作用域或重名函数、`A4` Splatting/歧义缩写/预设受检参数、`A5` WMI 文件类或动态类名、`A6` 跨机参数、`A7` 离线探针或回环/超限 | 按报错点出的命令名或规则改写写法，或切到 `files`/`bitlocker`/`runbook`，不盲猜整类命令被禁 |
| `runtime` | 降权（Medium IL）无权访问受保护对象（如 `Security` 日志、加密卷或受保护任务）、受限语言模式限制，或完整响应超 `4 MiB` | 区分「无权访问」与「目标不存在」。权限受限直接交代盲区并引导队员在内置 PowerShell 终端补查。超体积先筛选字段 |
| `timeout` / `worker_crash` | 查询超时或异常触发 Worker 回收（下次自动重建，损失已加载模块缓存） | 加过滤条件或 `-First` 缩小范围，必要时将 `timeoutSec` 调至 `25–30`，不要同次堆叠重查询 |
| `unavailable` | 内置 PowerShell 7 运行时缺失或验签未通过、WDAC/杀软拦截、启动失败进入 60 秒冷却期或配置关闭 | 立即停用 `pwsh`，切回专用工具并说明未覆盖范围，不重复重试 |
| `is_error: false` 但含 `notice` / `outputTruncated: true` | 命令同时产出标准输出与非致命错误（`notice` 附前 600 字），或输出超 `50 KiB / 2,000 行` 仅保留尾部窗口 | 核对 `notice` 中的错误原因。发生截断时严禁拿尾部片段下结论，收窄筛选重查 |
