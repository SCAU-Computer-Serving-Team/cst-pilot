---
name: runbook
description: runbook 命令清单管理：新建（plan）、废弃（deprecate）、列举（list）与按需导出（export）。Use when 需要生成、替换、废弃或导出可在内置 PowerShell 7 中核对与运行的修复或备份清单。
---

# runbook

唯一命令清单工具，只写方案不执行命令。参数字段与长度约束见工具 Schema，本手册聚焦风险分档、一次通过静态安全审查的写法及报错恢复。

## 生命周期与执行边界

1. **按风险档拆批**：同批同档合并为 1 份清单，不同档分别创建并说明执行顺序。同类多路径清理合并单行（如 `Remove-Item "a", "b" -Recurse -Force -ErrorAction Ignore`）。
2. **新建与替换**：`plan` 总是签发新 `runbookId` 并绑定本机指纹与内置 PowerShell 7 引擎标识。调整旧方案时先新建，再对旧 `runbookId` 调 `deprecate`（可选 1–80 字 `reason`）。废弃后卡片置灰并禁运行按钮，历史输出仍可查。
3. **仅按需导出**：默认 `export: false` 仅随会话树保存。队员需要 `.txt` 文件时传 `export: true` 或调 `action: "export"`，导出至 `artifacts/<日期>/runbook/`，已修改文件拒绝覆盖。
4. **三级执行口径**：
   - **默认优先卡片运行**：清单全部条目固定设 `shell: "powershell"`，面向随包内置的 PowerShell 7.6 LTS 运行。禁止往 `runbook` 写入 `cmd`，也不得因命令报错改用 `cmd` 清单。卡片随后台实际权限运行，内存中直接执行不落盘临时脚本，恢复系统与用户 `PATH` 及工具包外可写 `TEMP`/`TMP`。单条 `Remove-Item` 显式设 `-ErrorAction Ignore` 或 `SilentlyContinue` 时，只有目标不存在或被占用才按跳过成功记录，权限错误仍记为失败。尾部输出（`2,000 行 / 50 KiB`）及完整日志路径自动回注会话。
   - **手动调试走内置 PowerShell 终端**：需要手跑单条命令、查看实时交互输出或在暂缓卡片运行的 TUI 界面操作时，引导队员打开 **CST Pilot 内置 PowerShell 终端** 输入或粘贴运行，不要复制到系统自带终端。
   - **显式例外才给宿主命令**：仅当队员明确指定在系统自带终端（Windows PowerShell 5.1 或 `cmd`）运行时，才在正文给出宿主兼容写法并标明终端类型与权限。
5. **内置引擎模块边界**：常用 16 个系统模块（`Dism`/`Defender`/`ConfigDefender`/`NetAdapter`/`NetTCPIP`/`DnsClient`/`NetSecurity`/`Storage`/`Appx`/`ScheduledTasks`/`PnpDevice`/`SmbShare`/`PrintManagement`/`Microsoft.PowerShell.LocalAccounts`/`BitLocker`/`PKI`）按需原生加载且不派生 5.1 代理。`Get-WindowsUpdateLog`（调用 `Start-Job`）、`ProcessMitigations`、`ConfigCI`、`BitsTransfer`、`PSDiagnostics`、`ISE`、`PSWorkflow` 在默认内置运行时中受限或不可用，避免写入清单。
6. **明确出单的收敛节奏**：队员已明确要求生成清理或修复命令清单时，最多 1 轮 `codemode` 并发核实必要路径或配置即直接生成清单，避免多轮零散枚举目录拖慢出单。
7. **完成判据**：核对返回 `runbookId` 与条数，正文简述所需权限、影响范围以及执行顺序和跳过规则，不在正文贴整段重复命令。已导出时原样转述 `file` 路径。

## 风险分档

| 档位 `level` | 判据（**与 `admin` 是否提权无关**） | 典型场景 |
|---|---|---|
| `safe` | 安全可逆，不动机主个人数据与持久配置，需提权时如实设 `admin: true` | 清 `%TEMP%`/`C:\Windows\Temp`、浏览器缓存子目录、`Clear-DnsClientCache` 及双端备份 |
| `low` | 修改可回退的配置或软件/服务状态，影响范围明确 | 卸载自装软件、禁冗余自启或计划任务、调整非核心服务以及关闭休眠 |
| `confirm` | 涉及个人数据、高影响服务或不可逆系统维护，须机主知情同意 | 清空回收站、停开发/远控服务、`DISM /ResetBase`（先说明无法卸载旧更新）及清理容器卷 |

## 一次通过静态审查的 5 条规则

1. **内置 PowerShell 7 单行规范**：全部条目固定 `shell: "powershell"`，优先用标准 cmdlet（`Remove-Item`/`Stop-Service`/`Disable-ScheduledTask`/`Clear-RecycleBin`）及 `dism`/`sfc`/`pnputil`/`netsh`/`powercfg`/`npm`/`pnpm`/`corepack`/`dotnet`/`sc.exe`。为保证逐条可审阅，单步禁止 `&&`/`||`/`??`/`??=`/`? :`/`-Parallel`/`-ThrottleLimit`/`-AsByteStream`，有依赖时拆成独立条目。清理占用文件加 `-ErrorAction Ignore`，停服务配恢复步骤，提权项设 `admin: true` 并在 `summary` 写明「需要管理员权限」。
2. **禁用结构与短别名**：禁止注释（`#`/`<#...#>`）、控制流与函数定义（`if`/`for`/`foreach`/`while`/`function`）、`@(...)`、`$(...)`、Here-String、`&`/`.`/`--%`/`::`、`Set-Variable`/`New-Variable`/`Remove-Variable`、动态命令名、`iex`/`Start-Process`/`New-Object`/`Add-Type`、嵌套解释器（`| powershell`/`| cmd`/`cmd /c`/`wsl -e`）、下载器（`iwr`/`irm`/`curl`/`wget`）及短别名（`ri`/`del`/`erase`/`rd`/`rm`）。裸 `sc` 须改写为 `Stop-Service`/`Set-Service`/`sc.exe`。
3. **路径与环境变量前缀**：白名单变量（`$env:TEMP`/`$env:LOCALAPPDATA`/`$env:APPDATA`/`$env:USERPROFILE`/`$env:ProgramData`/`$env:ProgramFiles` 及对应 `%...%`）仅允许位于路径**最前端**，写在路径中间（如 `C:\Users\$env:USERNAME\...`）会被拦截。禁止未解析变量路径、盘根通配符、中间目录通配符（如 `User Data\*\Cache`）与管道拼路径传 `Remove-Item`。
4. **双端备份与建目录写法**：向机主桌面独立子目录（如 `$env:USERPROFILE\Desktop\CST-Backup`，禁止直接对桌面根目录本身调 `New-Item`）与 `<kit_root>\artifacts\<日期>\backups\` 备份时，先执行 `New-Item -ItemType Directory -Force "<完整目录路径>"`（**禁止拆写 `-Path` + `-Name`**），再用 `Copy-Item` 或 `Tee-Object -FilePath "<桌面绝对路径>" | Out-File -Encoding UTF8 "<工具箱绝对路径>"`。`Out-File`/`Copy-Item`/`Add-Content`/`Tee-Object` 仅认受支持参数（如 `Out-File` 禁传 `-Width`/`-Confirm`），目标路径禁含通配符或备用数据流。
5. **高危红线与专项命令白名单**：
   - `SoftwareDistribution` 须停服务后用 `Rename-Item "C:\Windows\SoftwareDistribution" "SoftwareDistribution.old"`，禁直接 `Remove-Item` 整目录，且禁止对 `C:\Windows\System32` 下目录改名或删除（如 `catroot2`）。虚拟内存一律指引在系统设置界面调整，不写入清单。禁用 `schtasks /Change`（改用 `Disable-ScheduledTask`）、`sc.exe create`/`binPath=`、覆盖写 `System32`（`hosts` 等敏感文件只用 `Copy-Item` 备份）、格式化/`diskpart`/改写引导，以及 `disk` 技能 `DO NOT` 路径。
   - 只读留档与官方管理命令须严格匹配格式：`schtasks` 仅允许 `/query` 紧跟命令后，`manage-bde` 仅认 `-status`、`-status <盘符:>` 或 `-protectors -get <盘符:>`，`reg export`/`save` 禁止导出配置单元根键与 `HKLM\SAM`/`SECURITY`；`HKLM\SYSTEM` 下仅允许导出 `CurrentControlSet\Control\<子键>`（不含 `LSA`/`SecurePipeServers`），`Services\*` 同样会被拦截（服务配置备份改用 `Get-Service` 或 `sc.exe qc` 导出文本）；`wsl` 仅允许官方管理子命令（`--status`/`--list`/`--shutdown`/`--terminate`/`--manage`/`--export`/`--import`）。

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `第 N 条命令未通过安全审查`（参数或语法） | 触发静态审查：常见为用了 `@(...)`/短别名/裸 `sc`/`&&`/`-Parallel`、`Out-File` 传了 `-Width`、`New-Item` 拆写了 `-Name` 或写了中间通配符 | 按具体拒绝原因改写对应条目：合并 `-Path`、换标准全名 cmdlet、展开完整子路径或拆分独立条目 |
| `删除路径包含未在安全白名单内的...变量` | 路径变量不在白名单或写在了路径中间 | 改为完整盘符绝对路径，或仅在路径最前端使用 `$env:TEMP`/`$env:LOCALAPPDATA` 等白名单变量 |
| `未找到该 runbookId` / `runbookId 格式无效` | `runbookId` 拼错、来自其他会话分支或格式不符小写 UUID | 先调 `action: "list"`（必要时设 `includeDeprecated: true`）核对当前分支有效 ID |
| `已导出文件被修改` / `另一进程写入` | 现场队员改过已导出的 `.txt`，或存在并发导出锁 | 不强行覆盖，核对后新建清单导出。锁冲突稍后重试一次 |
| 卡片执行提示命令不存在或非零退出 | 目标工具未安装、未写入系统/用户 `PATH`，或服务与文件正被占用 | 用 `ls`/`fffind` 核实安装目录、用 `pwsh` 读取注册表 `HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment` 与 `HKCU:\Environment` 的 `PATH` 键值，再修正命令（禁止在 `pwsh` 内用 `Get-Command` 或 `Test-Path` 测外部程序，禁止把整份清单改写为 `cmd` 绕行） |
