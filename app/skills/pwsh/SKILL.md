---
name: pwsh
description: pwsh 只读 Windows PowerShell 5.1 诊断与网络排障沙箱。Use when 查询网络配置、DNS/端口连通性、防火墙、注册表、证书或专用工具未覆盖的系统内置模块状态。
---

# pwsh

在降权（Medium 完整性级别）且禁子进程的常驻单进程 PowerShell 5.1 沙箱中执行只读查询。参数与基础限制见工具 Schema，本手册聚焦脚本写法、结果判读与报错恢复。

## 选型分界

| 场景 | 选用通道 | 说明 |
|---|---|---|
| 网络配置与连通性 | `pwsh` | `Get-NetIPAddress`/`Get-NetRoute`/`Get-DnsClientServerAddress`/`Resolve-DnsName`/`Test-Connection`/`Test-NetConnection`/`Get-NetFirewallProfile`/`Show-NetFirewallRule` |
| 系统长尾查询 | `pwsh` | 注册表（`HKLM:\`/`HKCU:\`，其他根键用 `Registry::HKEY_CLASSES_ROOT\...`）、证书（`Cert:\LocalMachine\My`）、环境变量（`$env:`）及 `ScheduledTasks`/`PrintManagement`/`ConfigDefender`/`Appx`/`Storage`/`CimCmdlets` |
| 本地文件与目录 | `read` / `ls` / `fffind` / `ffgrep` | 沙箱无 `FileSystem` 提供程序，对 `C:\...` 调 `Test-Path` 会静默返回 `False` |
| BitLocker 解锁与状态 | `bitlocker` | 沙箱已禁用 `BitLocker` 模块 |
| 写配置与外部 `.exe` | `runbook` / 对话命令 | 写配置或跑 `netsh`/`ipconfig`/`powercfg`/`schtasks`/`bcdedit`/`dism`/`sfc` 走 `runbook`。受权限限制读不到的系统项给 1–2 条只读命令交队员提权运行 |

## 一次写对的 6 条规则

1. **受限语言模式造对象**：禁用 `[pscustomobject]@{}`、`New-Object`、`Add-Member` 与非核心 .NET 类方法。改用哈希表 `@{ k = $v }`、`[ordered]@{}` 或 `Select-Object @{ n='k'; e={...} }`。
2. **静态字面量与完整参数**：`Get-CimInstance` 的 `-ClassName`/`-Query`、`Get-CimAssociatedInstance` 的 `-ResultClassName`（必填，禁泛化根基类）以及网络探针目标主机与 `-Server` 均须写静态字面量，禁本机回环（`localhost`/`127.*`/`::1`）。禁用 Splatting（`@params`）和歧义参数缩写。
3. **注册表去噪音与先筛再转**：`Get-ItemProperty` 后接 `Select-Object * -ExcludeProperty PS*`。大集合先用 `Where-Object`/`Select-Object` 挑字段，再接 `ConvertTo-Json -Depth 4 -Compress`，防止 PS 5.1 默认 `-Depth 2` 丢字段或触及 `4 MiB` 响应上限。
4. **纯 JSON 才自动解包至 `data`**：给 `codemode` 返回对象时，脚本仅输出一次 `ConvertTo-Json -Depth 4 -Compress`，不混印文本标题行。合法 JSON 接近 `50 KiB` 时工具可能清空 `output` 仅保留 `data`，读取时优先检查 `data`。
5. **作用域与 PS 5.1 语法**：每次执行后自动清空变量与函数，跨步保存状态用 `codemode` 变量。不定义 `global:`/`script:` 函数，局部函数名避开内置短别名（如 `r`/`h`/`ls`/`ps`/`sc`）。禁文件重定向（`>`）及 PS 7+ 运算符（`&&`/`||`/`??`/`? :`）。
6. **串行合并与超时**：Worker 底层串行执行，在 `codemode` 中将同类查询合并进 1 个脚本返回组合哈希表，避免同批并发多路 `tools.pwsh` 互相排队。首次按需加载大模块或耗时探测传 `timeoutSec: 25` 或 `30`。

## 报错原因与结果判读

| 返回信号 / `errorKind` | 常见真实原因 | 正确处置 |
|---|---|---|
| `blocked`（含 `rule`） | 命中只读护栏：`A1` 重定向/`--%`、`A2` 禁用命令或动态调用、`A3` 越界作用域或重名函数、`A4` Splatting/歧义缩写/预设受检参数、`A5` WMI 文件类或动态类名、`A6` 跨机参数、`A7` 离线探针或回环/超次数 | 按报错点出的命令名或规则改写写法，或切到 `files`/`bitlocker`/`runbook`，不盲猜整类命令被禁 |
| `runtime` | 降权（Medium IL）无权访问受保护对象（如 `Security` 日志、加密卷或受保护任务）、受限语言模式限制，或输出超 `4 MiB` | 区分「无权访问」与「目标不存在」。权限受限直接交代盲区并给队员只读提权命令。超体积先筛选字段 |
| `timeout` / `worker_crash` | 查询超时或异常触发 Worker 回收（下次自动重建，损失已加载模块缓存） | 加过滤条件或 `-First` 缩小范围，必要时将 `timeoutSec` 调至 `25–30`，不要同次堆叠重查询 |
| `unavailable` | 系统禁用 PS 5.1、WDAC 强制策略、启动失败进入 60 秒降级冷却期或配置关闭 | 立即停用 `pwsh`，切回专用工具并说明未覆盖范围，不重复重试 |
| `is_error: false` 但含 `notice` / `outputTruncated: true` | 命令同时产出标准输出与非致命错误（`notice` 附前 600 字），或输出超 `50 KiB / 2,000 行` 仅保留尾部窗口 | 核对 `notice` 中的错误原因。发生截断时严禁拿尾部片段下结论，收窄筛选重查 |
