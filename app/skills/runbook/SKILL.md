---
name: runbook
description: runbook 手动修复命令方案：创建与修订版本、风险分档与按需导出 txt 清单。
---

# runbook

唯一的修复命令方案工具，只保存版本化方案（默认位于 `data/plans/`）与按需导出纯文本清单（`artifacts/<日期>/runbook/`），工具本身不执行命令、不改动系统。队员核对卡片后可在界面点击运行 Windows PowerShell 5.1 步骤（高风险或不可逆操作须经行内二次确认），执行结果静默写入会话上下文供后续排查参考；`cmd` 步骤仅支持复制与 `.txt` 导出。

## 允许用途与禁区

- **允许**：队员必须亲手确认或执行的修复动作，如清理系统临时缓存、卸载软件、关闭自启项、重装或移除驱动、重置网络配置。
- **不写入清单（DO NOT）**：
  - 只读诊断与信息采集统一使用原生诊断工具（`sys`、`disk`、`driver`、`eventlog`、`ls`、`fffind`、`ffgrep`、`read`、`codemode`），严禁借 Runbook 的执行与上下文回流能力替代只读诊断。
  - 不可逆或影响系统启动与可用性的操作（格式化、`diskpart clean`、改写引导、卸载系统关键驱动、批量删注册表项）不写入清单，仅在对话中说明风险。
  - 动态求值与绕过语法会被静态审查直接拒绝落盘：严禁使用 `iex` / `Invoke-Expression`、调用符 `&` / `.`、`ScriptBlock::Create`、直接 `.NET` / COM 静态调用（如 `[IO.File]::Delete`、`Add-Type`、`New-Object`）、停止解析符 `--%`、嵌套调用解释器（`| powershell`、`| cmd`、`cmd /c`、`Start-Process`）、以变量充当命令名、删除目标含未解析盘根通配符（如 `Remove-Item "$x\*"`）或破坏性别名（`ri`、`del`、`erase`、`rd`、裸 `sc`）。
  - 不为以下路径生成直接删除命令（`Remove-Item` / `del` / `rd`）：`C:\Windows\WinSxS`、`C:\Windows\Installer`、`C:\Windows\System32\DriverStore`、`C:\Windows\Prefetch`、`C:\ProgramData\Package Cache`、`C:\Program Files\WindowsApps`、`C:\$WINDOWS.~BT`、`C:\$WinREAgent`、`C:\Windows.old`、`C:\System Volume Information`、`hiberfil.sys`、`pagefile.sys`、`swapfile.sys`、虚拟机镜像与 WSL/Docker 虚拟盘（`.vmdk`/`.vdi`/`.vhdx`）、`AppData\Roaming` / `LocalLow` / `Local\Programs` / `Local\Packages` 整目录、浏览器 `User Data` 整个配置目录、聊天软件与邮件归档目录（微信/QQ/钉钉/飞书/Outlook/Foxmail）、剪辑草稿与设计预设、文献库与手机本地备份、OneDrive 等云同步目录、以及 `%USERPROFILE%\.*` 整目录。
  - 不生成 `mklink /J` 迁移 `Windows\Installer`、`WinSxS`、`WindowsApps`、整个 `AppData`、`ProgramData` 或整个用户目录。
  - 未经机主明确确认，不写入 `DISM /ResetBase`（会导致已装更新无法卸载）、不清空桌面/`文档`/`下载`目录，排查崩溃期间也不清理 `Minidump` / `CrashDumps`。

## 执行流程与完成判据

1. **按风险档拆批**：同批、同风险档命令合并为一个方案；不同风险档分别创建并说明执行顺序。
2. **创建方案**：调 `runbook`（`action: "plan"`，可省略），传 `title`、`level` 与完整 `items`。默认保持 `exportTxt: false`，队员在桌面端或 Web 卡片核对后可直接一键导出该卡片版本并用记事本打开，不在正文重复粘贴整段命令。
3. **修订方案**：调 `runbook`（`action: "plan"`），必须传入 `title`、`level`、完整 `items`，并成对传入原 `runbookId` 与当前最新 `baseVersion`（禁传 `version`）。`sequence` 保持不变，`version` 递增 1。
4. **处理冲突与部分成功**：
   - 版本冲突时，用已知实际数据目录的绝对路径调用 `read` 读取 `<数据目录>/plans/<runbookId>/v<最新版本>.json` 核对后再修订；实际数据目录未知或文件不可读时请队员提供当前版本，不可猜测路径或版本号。
   - 同步导出（`exportTxt: true`）若方案保存成功但导出文件失败，错误会包含已保存的 `runbookId` 与 `version`；先保留该版本，解决文件问题后只调用 `action: "export"`，不重复创建新方案。
   - 已导出的 `.txt` 若被现场修改，工具拒绝覆盖；须修订出新版本再导出。
5. **按需导出**：仅在队员要求由助手导出时，在 `plan` 传 `exportTxt: true`，或调用 `runbook({ action: "export", runbookId, version })`。模型工具导出仅支持最新版本（同内容重复导出幂等复用）。
6. **完成判据**：核对返回的 `action`、`version` 与 `items` 条数；向队员说明所需权限、主要影响与执行顺序；未导出时明确提示可在卡片核对导出；已导出时原样转述 `file` 路径与文件名，并提醒纯文本不会自动执行、须逐条复制运行。若队员已执行旧版部分条目，明确列出改动与应跳过条目。

## 风险分档

| 档位 | `level` | 判据 | 示例 |
|---|---|---|---|
| 安全 | `safe` | 只删可再生的系统或应用临时缓存，不动机主个人数据，不改配置，无需管理员权限 | 清空 `%TEMP%` 临时文件、清理应用缓存、清理缩略图缓存 |
| 较安全 | `low` | 修改可回退的配置或用户可见状态，影响范围明确 | 卸载自装软件、关闭开机自启项、重置网络栈 |
| 需确认 | `confirm` | 涉及机主个人数据或系统关键行为，执行前须经机主知情同意 | 删除大文件或重复文件、清空回收站（先核对内容与备份）、禁用系统服务、修改注册表或网络配置 |

清理 Windows 更新缓存等涉及管理员权限、服务启停或更新状态的操作，按实际权限与影响归入 `low` 或 `confirm`，不按“缓存”字面归入 `safe`。系统组件、驱动、休眠与 WSL/Docker 空间回收统一使用官方命令（`DISM /StartComponentCleanup`、`pnputil`、`powercfg`、`docker system prune`、`Optimize-VHD`），不手删底层目录。涉及 `.cargo`、`.gradle`、`.m2`、`.cache` 时，`safe` 档命令须精确到纯下载缓存子目录（或优先用 `npm cache clean --force`、`dotnet nuget locals all --clear`），不动根目录与配置；已安装工具链与虚拟环境使用官方管理器卸载命令（如 `rustup toolchain uninstall`、`conda env remove`、`cargo clean`）并归入 `low` 或 `confirm` 档。

## 命令与说明写法

1. **严格兼容 Windows PowerShell 5.1（选项 A 边界）**：全部 PowerShell 命令必须兼容 Win10/11 系统预装的 Windows PowerShell 5.1 语法，并将 `shell` 设为 `powershell`。卡片仅对 `powershell` 步骤提供界面内点击运行，`cmd` 步骤仅保留复制与 `.txt` 导出。优先用标准 cmdlet（`Remove-Item`、`Get-ChildItem`、`Stop-Service`、`Start-Service`、`Clear-RecycleBin`、`Get-CimInstance`）和 `$env:LOCALAPPDATA` 等环境变量写法；独立系统工具（`dism`、`sfc`、`pnputil`、`netsh`、`powercfg`、`bcdedit`、`sc.exe`）直接在 `shell: "powershell"` 条目中调用，仅 `cmd` 专属内置命令（如 `mklink`）使用 `shell: "cmd"`。
2. **禁用 PowerShell 7+ 专属语法**：严禁生成管道链 `&&` / `||`、三元运算符 `? :`、空合并 `??` / `??=`、`ForEach-Object -Parallel` 与 `-AsByteStream`。存在前后依赖时拆成独立条目由队员核查后依次执行。
3. **规避 5.1 常见陷阱**：服务操作使用 `Stop-Service` / `Start-Service` 或显式 `sc.exe`（严禁裸写 `sc`，否则会触发 `Set-Content` 别名）；清理 `%TEMP%` 等预期跳过占用文件的命令使用 `-ErrorAction Ignore`，避免无害跳过导致退出码置非零；路径含空格或中文时加完整引号并使用机主电脑上的真实路径。
4. **单行无控制字符与静态合规**：每方案 `1–20` 条；每条命令去空白后 `1–2000` 字，禁止换行、Unicode 行分隔符及除 Tab 外的控制字符；不写 `if`、变量赋值、函数定义、动态求值与 `#`/`rem` 注释，说明放 `summary`。
5. **同类合并与可恢复**：同一目的、同一影响的动作合并成一条（例如 `Remove-Item` 用逗号列举多个明确路径，如 `Remove-Item "$env:TEMP\*", "C:\Windows\Temp\*" -Recurse -Force -ErrorAction Ignore`，禁止 `@(...)` 数组子表达式），不同目的分开写。临时停止服务或进程须安排恢复，单行无法保证失败后恢复时拆成清晰分步。
6. **`summary` 与环境字段**：`summary` 去空白后 `1–300` 字单行，动词开头，写清动作对象与实际后果。合格示例：`删除当前用户临时文件夹内容，释放 C 盘空间；使用中的文件会自动跳过，已删除临时文件不可恢复。` `shell` 仅填小写 `powershell` 或 `cmd`，优先填 `powershell` 并与命令实际语法一致；`admin` 默认 `false`，需提权时显式设 `true` 并在 `summary` 写明「需要管理员权限」。

## 参数与返回契约

| 模式 | 参数硬约束 |
|---|---|
| `action: "plan"`（默认） | 必填 `title`（去空白后 1–48 字单行，文件名非法字符会被净化，以返回 `title` 与 `file` 为准）、`level`、`items[]`（`summary`、`command`、`shell`、`admin?`）；可选 `date`（`YYYY-MM-DD`，修订不可改）、`runbookId`（规范 UUID）与 `baseVersion`（小于 `9007199254740991` 的正整数，成对传入）、`exportTxt`（默认 `false`）；禁止传 `version` |
| `action: "export"` | 必填 `runbookId`（规范 UUID）与最新 `version`（`1–9007199254740991`）；省略编辑字段与 `exportTxt`（传编辑字段或 `exportTxt: true` 报错） |

返回结构为 `{ "runbook": { ... }, "elapsedMs": N }`：

- 公共字段：`runbookId`、`sequence`（当天整数序号 `1–999`，导出文件名按至少两位补零）、`version`、`day`、`createdAt`、`timeText`、`title`、`level`、`levelLabel`、`items`（条数）、`commands[]: { summary, command, shell, admin }`、`action`（`planned` / `exported`）、`notice`。
- 导出附加字段：`file`、`dir`、`name`、`bytes`、`encoding`（`utf-8-bom`）。导出路径固定为 `artifacts/<YYYY-MM-DD>/runbook/<序号:02>-<风险档>-<标题>-v<版本>.txt`（UTF-8 BOM + CRLF）。
- 前置 Schema 校验拦截发生在工具执行前，不附 `elapsedMs`；执行期校验、版本冲突、序号达 999 或目录锁占用返回 `isError: true`（`{"error", "elapsedMs"}`）。工具会等待写入锁，无独立 30 秒超时。
