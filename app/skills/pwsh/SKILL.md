---
name: pwsh
description: 只读 Windows PowerShell 5.1 诊断与网络排障沙箱。Use when 查询系统内置模块状态、网络配置、DNS 解析、端口连通性、注册表键、服务、计划任务、驱动、防火墙或打印机状态。
---

# pwsh

在降权（Medium 完整性级别）且禁子进程的 Windows PowerShell 5.1 受限沙箱内执行原生只读诊断与网络排障脚本。直接传入原始 PowerShell 5.1 代码，不包裹 Markdown 代码块。

## 适用范围与工具分工

| 场景 | 推荐通道 | 说明 |
|---|---|---|
| 网络与连通性排障 | `pwsh` | `Get-NetIPAddress`、`Get-NetRoute`、`Get-DnsClientServerAddress`、`Resolve-DnsName`、`Test-Connection`、`Test-NetConnection`、`Get-NetFirewallProfile`、`Show-NetFirewallRule` |
| 系统内置模块长尾查询 | `pwsh` | `Get-CimInstance`、`Get-Service`、`Get-ScheduledTask`、`Get-PnpDevice`、`Get-Printer`、`Get-MpComputerStatus`、`Get-AppxPackage`、`Get-HotFix`、`Get-ItemProperty`、`Confirm-SecureBootUEFI`、`Get-Disk`、`Get-Volume` |
| 本地文件内容与目录检索 | `read` / `ls` / `fffind` / `ffgrep` | 沙箱已卸载 `FileSystem` 提供程序并禁用 `Get-Content`、`Get-FileHash` 与 WMI 文件类 |
| BitLocker 恢复密码与解锁 | `bitlocker` | 沙箱已禁用 `BitLocker` 模块 |
| 写系统修改与外部 `.exe` | `runbook` | 修改注册表、启停服务、运行 `bcdedit`/`dism`/`sfc` 一律生成清单交队员确认执行 |
| 多路聚合、过滤与对比 | `codemode` + `tools.pwsh` | 在 `codemode` 内调用 `await tools.pwsh({ code })`，标准 JSON 输出自动解包为 `res.data` |

## 编写规范与防踩坑

1. **查注册表键去掉反射噪音**：调用 `Get-ItemProperty` 后优先接 `Select-Object * -ExcludeProperty PS*`，避免把 `PSPath` / `PSProvider` 等属性展开成冗余大段文本。
2. **结构化 JSON 输出**：返回给 `codemode` 或多字段对象时，用 `Select-Object` 挑选属性或直接构造哈希表 `@{ key = $val }`，再接 `ConvertTo-Json -Depth 4 -Compress`（受限语言模式不支持 `[pscustomobject]@{}` 类型强转；避免使用 PowerShell 5.1 默认 `-Depth 2` 丢弃嵌套字段）。
3. **只写本机只读语法**：禁止文件重定向（`>`、`>>`）、`--%`、`using`、动态 `& $cmd`、Splatting（`@params`）、`Get-WmiObject`（改用 `Get-CimInstance`）以及跨机参数（`-ComputerName` / `-CimSession` / `-PSSession`）；`Test-Path` 仅适用于 `HKLM:\`、`HKCU:\`、`Cert:\` 等非文件系统提供程序，查本地文件路径改用 `ls` / `fffind`。
4. **网络探针护栏**：`Test-Connection`、`Test-NetConnection`、`Resolve-DnsName` 在离线模式（`CST_OFFLINE=1`）下禁用；常规模式下目标主机与 `-Server` 须写成静态字面量，禁止探测本机回环地址（`localhost`、`127.*`、`::1` 等），`Test-Connection` 限制 `-Count <= 4` 且禁用 `-AsJob`。
5. **兼容 PowerShell 5.1**：使用 `;`、`|`、`-and`/`-or`、`$()`、`@()` 与原生管道；避免 PowerShell 7 专有运算符（`&&`、`||`、`??`、三元运算符）。
