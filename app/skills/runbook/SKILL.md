---
name: runbook
description: runbook 唯一命令清单工具：保存版本化方案至 data/plans，按需导出 UTF-8 BOM + CRLF 纯文本至 artifacts。Use when 需要生成、修订或导出可核对/可执行的 PowerShell 5.1 修复或备份清单。
---

# runbook

保存版本化命令方案至 `data/plans/` 并按需导出纯文本至 `artifacts/<日期>/runbook/`，工具本身不执行命令。卡片仅对 `shell: "powershell"` 提供界面点击运行，`cmd` 仅支持复制与导出。

## 流程与完成判据

1. **按风险档拆批**：同批同档合并为 1 份方案，不同档分别创建并说明执行顺序；同类多路径清理合并单行（如 `Remove-Item "a", "b" -Recurse -Force -ErrorAction Ignore`，禁用 `@(...)`）。
2. **创建与修订**：`action: "plan"`（默认 `exportTxt: false`）传 `title`（1–48 字）、`level`、`items[]`。修订须成对传 `runbookId` 与最新 `baseVersion`（禁传 `version`），`version` 递增 1。冲突时先按实际数据目录读取 `plans/<runbookId>/v<最新>.json` 核对。
3. **按需导出**：仅队员要求导出时传 `exportTxt: true` 或调 `action: "export"`（传 `runbookId` 与最新 `version`，同内容幂等复用；已被现场改过的 `.txt` 拒绝覆盖，须修订新版本）。
4. **完成判据**：核对返回 `version` 与 `items` 条数；正文简述所需权限、主要影响、执行顺序与跳过规则，不在正文贴整段重复命令；未导出提醒卡片一键导出，已导出原样转述 `file` 路径。

## 风险分档与允许边界

| 档位 `level` | 判据（**与 `admin` 是否提权无关**） | 示例 |
|---|---|---|
| `safe` | 命令安全可逆、不动机主个人数据与持久配置；需提权时如实设 `admin: true` | 清 `%TEMP%`/`C:\Windows\Temp`、清浏览器缓存子目录、`Clear-DnsClientCache`、导出本地备份 |
| `low` | 修改可回退的配置或软件/服务状态，影响范围明确 | 卸载自装软件、禁冗余自启项或计划任务、调整非核心服务、缩容休眠 |
| `confirm` | 涉及个人数据、高影响服务或不可逆系统维护，须机主知情同意 | 清空回收站、停开发/远控服务、`DISM /ResetBase`（先说明将无法卸载旧更新）、清理容器卷 |

- **允许**：修复动作、配置回退、`wsl --shutdown`/`--manage`/`--list` 等官方管理命令、本机 `schtasks /query` 与 `manage-bde -protectors -get` 只读留档、向桌面与 `<kit_root>\artifacts\<日期>\backups\` 双备份（先 `New-Item -ItemType Directory -Force`，再用 `Tee-Object ... | Out-File` 或 `Copy-Item`，显式指定本机绝对路径）。备份写入和覆盖需界面确认，BitLocker 导出明文严禁贴回对话。
- **禁用语法（静态审查拦截）**：变量赋值（`$x = ...`）、控制流（`if`/`for`/`foreach`/`while`/`function`）、数组子表达式 `@(...)` 与哈希表字面量 `@{...}`、Here-String、注释、变量或引号拼接充当命令名、`iex`/`Invoke-Expression`/`&`/`.`/`ScriptBlock::Create`/直接 `.NET` 与 COM/`--%`、嵌套解释器（`| powershell`、`| cmd`、`cmd /c`、`Start-Process`、`wsl -e`）、短别名（`ri`、`del`、`erase`、`rd`、`rm`、裸 `sc`）。
- **禁用路径与操作**：用命令替代只读诊断工具；虚拟内存大小调整（改用系统设置界面，不写入清单）；`schtasks /Change`（停用任务直接用 `Disable-ScheduledTask`）；未解析盘根通配符、路径中间目录通配符（如 `User Data\*\Cache`）、管道动态拼路径传 `Remove-Item`；修改或写入 `C:\Windows\System32` 等系统核心目录（`hosts` 等敏感文件只做 `Copy-Item` 导出备份，不写 `Set-Content` 覆盖）；格式化/`diskpart`/改写引导/批量删注册表；以及 `disk` 技能中 `DO NOT` 所列路径。

## PowerShell 5.1 写法约束

1. 兼容 Windows PowerShell 5.1，优先标准 cmdlet（`Remove-Item`、`Stop-Service`、`Clear-RecycleBin`、`Get-CimInstance`）及 `dism`/`sfc`/`pnputil`/`netsh`/`powercfg`/`npm`/`pnpm`/`sc.exe`，仅 `cmd` 内置命令（如 `mklink`）用 `shell: "cmd"`。
2. 禁用 PS 7+ 语法（`&&`、`||`、`? :`、`??`、`-Parallel`、`-AsByteStream`），有依赖时拆成独立条目；清理占用文件加 `-ErrorAction Ignore`；服务暂停后须配套恢复步骤。
3. 每方案 `1–20` 条，每条命令 `1–2000` 字单行无换行/控制字符；`summary` `1–300` 字单行动词开头写清对象与后果，需提权时 `admin: true` 并在 `summary` 写明「需要管理员权限」。
