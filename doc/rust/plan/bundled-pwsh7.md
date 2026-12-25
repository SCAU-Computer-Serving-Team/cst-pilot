# 内置 PowerShell 7 沙箱与执行底座方案

本文定义 CST Pilot 内置 PowerShell 7.6 LTS 运行时的裁剪架构、三模式统一宿主、安全隔离边界、提示词与界面引导规则及签名升级路径。落地后，只读诊断工具 `pwsh`、命令清单 `runbook` 与手动排障用的内置 PowerShell 终端共用随包内置的同一套 PowerShell 7 引擎。

---

## 一、目标与核心决策

1. **随包内置，统一引擎**：将精简后的 PowerShell 7.6.11 LTS 与 `.NET 10.0 LTS` 运行时随包内置于只读程序区 `app/tools/pwsh/`，由预签发 `runtime-manifest.json`（独立运行时 Ed25519 信任根签名）与 `app/SHA256SUMS` 双重验签保护，原位升级一并替换。一等支持面为常规 Windows 10 1903+ 与 Windows 11 x64（无须宿主机安装 `.NET Framework 4.x`）；缺少系统 `icu.dll` 的 Windows 10 1809 / LTSC 2019 与精简 WinPE 作为尽力兼容面，通过 Win32 NLS 回退提供核心能力，启动失败时优雅降级。
2. **单一宿主承载三种模式**：以自研 C# 可执行文件 `cst-pwsh.exe` 统一承载只读沙箱（`--sandbox`）、内存流式命令清单执行（`--runbook`）与带 `PSReadLine` 的独立 PowerShell 7 命令行窗口（`--shell`）。三种模式均不向宿主机写入 PowerShell 历史、用户配置或临时 `.ps1` 脚本。
3. **术语与界面分工**：明确区分三类概念——**命令清单**（`runbook` 卡片）、**TUI 界面**（桌面端内置文本对话界面 `cst-tui`）、**内置 PowerShell 终端**（`cst-pwsh.exe --shell` 拉起的独立 PowerShell 7 命令行窗口）。桌面 GUI 与 Web 端默认优先在命令清单卡片点击运行；需要手动输入或逐条调试时打开内置 PowerShell 终端；仅当队员明确指定在宿主终端运行时，才提供兼容 Windows PowerShell 5.1 或 `cmd` 的命令。TUI 界面侧的命令清单单步执行暂缓，首期 TUI 仅补充 `/shell` 入口与复制提示。
4. **实测可控体积**：移除桌面框架、编译器、调试库与 ReadyToRun（R2R）原生代码，结合局部 IL 裁剪与单文件托管压缩，含 `PSReadLine 2.4.5` 的 `balanced` 档原型实测磁盘占用 `21.69 MB`，发行 ZIP 增量 `15.70 MB`（31 个运行时文件）。

---

## 二、整体架构与运行拓扑

```mermaid
flowchart TB
    subgraph Server["公用后台服务 app/cst-server.exe"]
        PwshTool["只读 pwsh 工具\ncst-kit::pwsh (L1a + Worker + L3)"]
        RunbookExec["命令清单执行器\ncst-kit::runbook (guard + exec)"]
        ShellLauncher["内置终端管理器\n无参无查询串 POST · 严格鉴权 · PID 登记"]
        Verifier["运行时验签器\n独立运行时 Ed25519 信任根 + 协议版本核验"]
    end

    subgraph Runtime["预签发内置运行时 app/tools/pwsh/ (31 文件 + 签名清单 · 21.69 MB)"]
        Host["cst-pwsh.exe (20.56 MB)\n.NET 10 SuperHost 静态链接 CoreCLR + 压缩 IL"]
        Native["4 个轻量原生 DLL (0.34 MB)"]
        Config["powershell.config.json\nDisableImplicitWinCompat=true"]
        Mods["Modules/ (0.79 MB)\n6 核心模块清单 + Archive + PSReadLine 2.4.5"]
        Manifest["runtime-manifest.json\nEd25519 整目录签名清单"]
        Host --- Native & Config & Mods & Manifest
    end

    subgraph Modes["三种运行模式（单一开关）"]
        M1["--sandbox\n降权 Medium IL · 单进程作业 · 384 MiB GC 硬限\nC# L1b AST + 受限子 Runspace + NDJSON"]
        M2["--runbook\n继承后台权限 · 独立作业树 · 非交互宿主\nstdin 传脚本 + 内存流式执行"]
        M3["--shell\n继承后台权限 · 独立命令行窗口\n内部禁用 Profile + PSReadLine 禁落盘 + 按需补加载"]
    end

    WinMod["System32 系统模块 (原生加载)\nNetTCPIP · DnsClient · Dism · Defender · Storage 等"]

    Verifier -->|"启动前整目录验签"| Manifest
    PwshTool -->|"NDJSON 管道"| M1
    RunbookExec -->|"stdin + 流式管道 + 终态句柄"| M2
    ShellLauncher -->|"独立控制台进程"| M3
    M1 & M2 & M3 --- Host
    M1 & M2 & M3 -->|"显式 / CommandNotFoundAction"| WinMod
```

| 运行模式 | 触发入口与门禁 | 权限与进程隔离 | 语言与会话边界 | 生命周期与零残留范围 |
|---|---|---|---|---|
| `--sandbox` | 模型或 `codemode` 调用 `pwsh` | 降权 `Medium IL`（`0x2000`）、`ActiveProcessLimit=1`、`512 MiB` 作业内存、`DOTNET_GCHeapHardLimit=0x18000000`（实测峰值 `97.2 MiB`）、全 8 项 UI 限制；启动前剔除无关 `DOTNET_*`/`COMPlus_*`/`COREHOST_*` 变量 | 外层 C# 跑完整官方 AST（A1–A7 + 导入后双遍复查），内层子 Runspace 为 `ConstrainedLanguage`、卸载 `FileSystem`/`WSMan` | 单常驻 Worker 串行排队，空闲 5 分钟回收，每轮完成 5 项复位（失败即销毁重建）；版本化 NDJSON 协议对齐 `worker.rs` |
| `--runbook` | 桌面 GUI / Web 端在命令清单卡片点击运行（遵循 `ChannelMode` 与 `admit_write`） | 继承 `cst-server` 权限，绑定独立 `KILL_ON_JOB_CLOSE` 作业对象；清理 CLR 加载/诊断环境变量并还原宿主 `PATH` 与 `%TEMP%` | `FullLanguage` 完整模式，非交互宿主显式拒绝交互提示，工作目录定于 `.state/tmp`，挂索引化 `CommandNotFoundAction` | 按步启动、用完退出，`stdin` 异步传入 UTF-8 脚本并立刻关闭写端，内存流式转发至 Rust 统一截尾，不向宿主机落盘临时 `.ps1` |
| `--shell` | 桌面端 / TUI 界面 `/shell` / Web 端发起无查询串、无请求体 `POST` 打开空窗口（受 `ChannelMode`、严格 Web Cookie 与最大并发上限 8 个约束；不向模型与 `codemode` 暴露） | 默认继承 `cst-server` 实际权限（界面旁注「管理员」或「普通权限」），清理服务凭据与 CLR 诊断变量，独立控制台进程并由后台登记 PID | `FullLanguage`、C# 宿主内部跳过 Profile 加载（不走外部参数）、加载内置 `PSReadLine 2.4.5` 并回读校验 `HistorySaveStyle=SaveNothing`（失败则卸载行编辑器回退基础输入），挂索引化 `CommandNotFoundAction` | 独立命令行窗口由队员自行关闭；进入升级或退出前检测存活终端并提示先关闭 |

`cst-pwsh.exe` 仅接受单个固定模式开关（`--sandbox`、`--runbook` 或 `--shell`）；传入未知参数、缺失参数或任意附加参数时立刻报错退出，禁止默认回退到交互窗口。

---

## 三、引擎选型与体积优化方案

### 3.1 引擎与依赖基线

| 项目 | 选型 | 依据 |
|---|---|---|
| PowerShell 版本 | **7.6.11 LTS** | 安全支持至 `2028-11-14`，模块与企业环境稳定性高于短期版本 7.7.x |
| .NET 运行时 | **.NET 10.0 LTS（`win-x64`）** | 与 PowerShell 7.6 LTS 绑定，自包含发布，零宿主机运行时依赖；SuperHost 静态链接 CoreCLR/JIT/GC |
| 核心托管包（纯 IL） | `System.Management.Automation`、`Commands.Utility`、`Commands.Management`、`Commands.Diagnostics`、`Security`、`CoreCLR.Eventing`、`CimCmdlets`、`ConsoleHost`、`System.Diagnostics.PerformanceCounter`（`10.0.16`） | 直接引用 9 个必需包，避开 `Microsoft.PowerShell.SDK` 元包带入的 Roslyn 与 `ref/`；显式补齐 `Commands.Diagnostics` 依赖的 `PerformanceCounter` |
| 随包内置模块 | 6 份核心磁盘模块清单（`Utility`、`Management`、`Diagnostics`、`Security`、`Host`、`CimCmdlets`；`Core` 由引擎内建） + `Microsoft.PowerShell.Archive` + `PSReadLine 2.4.5` | 满足只读查询、压缩解压与现代交互终端体验；剔除依赖 `Add-Type` 动态编译的 `PSDiagnostics` |
| 序列化与编码 | 宿主协议用源生成 `System.Text.Json` + `UnsafeRelaxedJsonEscaping`；内部保留 `Newtonsoft.Json` | 协议层零反射且直接输出未转义 UTF-8 中文；内部保留后者保证 `ConvertTo-Json` 一致 |
| 可复现构建 | 固定 `global.json`（`10.0.405` + `latestPatch` 补丁带内滚进）、`packages.lock.json` 与 `dotnet restore --locked-mode`；模块资产由独立装配脚本按来源哈希校验并复制 | 锁定 SDK 特性带、NuGet 传递依赖与模块文件，避免干净 CI 产出缺模块包 |

### 3.2 编译与裁剪策略

官方 `PowerShell-7.6.11-win-x64.zip` 体积为 `104.6 MB`（解压 `244.7 MB`）。本方案在 `tools/cst-pwsh/` 中通过严格校验的构建枚举 `TrimProfile`（仅接受 `balanced` 或 `conservative`，未知值中止构建）执行以下 7 项策略：

| 优化项 | MSBuild / 运行时配置 | 工程原理与实测依据 |
|---|---|---|
| 剔除桌面框架 | `<Project Sdk="Microsoft.NET.Sdk">`，`net10.0-windows7.0` | 移除 WPF、WinForms 与 Direct3D（省 `~73 MB`） |
| 关闭 R2R 预编译 | `<PublishReadyToRun>false</PublishReadyToRun>` | 托管程序集保留纯 IL；实测开启 Composite R2R 令 ZIP 增至 `53.15 MB`，冷启动仅缩短约 `0.4s` |
| 局部 IL 裁剪与精准根集 | `TrimProfile=balanced` 时启用 `PublishTrimmed=true`、`TrimMode=partial`、`BuiltInComInteropSupport=true` | 将 9 个核心包（含小写名 `microsoft.management.infrastructure` 与 `.native`）、`Newtonsoft.Json`、`Markdig.Signed`、`Microsoft.PowerShell.MarkdownRender`、`Microsoft.ApplicationInsights`、`.NET Framework` 兼容 facade、`PSReadLine` 三二进制及常用系统维护 BCL 加入 `<TrimmerRootAssembly>`；保留裁剪告警审阅记录，并覆盖 `Archive` 损坏 ZIP 等异常分支 |
| 关闭无用 CLR 特性 | `DebuggerSupport=false`、`EventSourceSupport=false`、`UseSystemResourceKeys=false`、`EnableUnsafeBinaryFormatterSerialization=false`、`HttpActivityPropagationSupport=false`、`MetadataUpdaterSupport=false`、`SatelliteResourceLanguages=en`、`InvariantGlobalization=false` | 移除调试与 ETW 库；保持可读异常消息；Windows 10 1903+ 复用系统 `icu.dll`，Rust 在启动前对缺少 `icu.dll` 的环境统一注入 `DOTNET_SYSTEM_GLOBALIZATION_USENLS=true` 回退至 Win32 NLS |
| 宿主初始化规范 | `InitialSessionState.CreateDefault2()` + `ExecutionPolicy.RemoteSigned` | 避开 `CreateDefault()` 硬加载已裁剪的 `Microsoft.WSMan.Management`；确保类型文件与内置模块签名校验正常 |
| 发布后置精准过滤 | `StripUnusedPublishFiles` 按相对路径过滤根目录 | 仅剔除根目录的 `Microsoft.CodeAnalysis*`、`ref/`、`msquic.dll`、`sni.dll`、`createdump.exe`、`mscord*`、`clretwrc.dll`、`clrgcexp.dll`、`build.manifest*`、`.pdb`/`.xml` 及根目录重复的 `PSReadLine` DLL，不误删 `Modules/PSReadLine/` 内实际文件 |
| 单文件压缩 + 原生平铺 | `PublishSingleFile=true`、`EnableCompressionInSingleFile=true`、`IncludeNativeLibrariesForSelfExtract=false` | 托管 IL 以 zlib 压缩内嵌进 `cst-pwsh.exe` 并由 SuperHost 内存直读，无 `%TEMP%` 自释放；仅 4 个轻量辅助原生 DLL 平铺放置 |

禁止采用 NativeAOT（PowerShell 依赖 DLR 与反射绑定）与 UPX 加壳（破坏数字签名并抬高杀软误报）。

### 3.3 实测产物布局与性能权衡

| 路径 | 内容 | `balanced` 原型实测值 |
|---|---|---|
| `app/tools/pwsh/cst-pwsh.exe` | 单文件托管压缩宿主（静态链接 CoreCLR + 压缩 IL） | `20.56 MB` |
| `app/tools/pwsh/*.dll` | 4 个辅助原生 DLL（`pwrshplugin`、`PowerShell.Core.Instrumentation`、`getfilesiginforedist`、`microsoft.management.infrastructure.native.unmanaged`） | `0.34 MB` |
| `app/tools/pwsh/powershell.config.json` | 固定配置（`DisableImplicitWinCompat: true`） | `160 B` |
| `app/tools/pwsh/runtime-manifest.json` | 整目录 Ed25519 签名清单（含独立组件版本、平台、宿主协议版本与 31 个精确相对路径及摘要） | `~4 KB` |
| `app/tools/pwsh/Modules/` | 6 个核心模块清单与格式化文件 + `Archive` + `PSReadLine 2.4.5` | `0.79 MB` |
| **合计（`balanced` 默认档）** | **31 个运行时文件 + 1 个签名清单** | **磁盘 `21.69 MB` · ZIP（mx9）`15.70 MB` · 7z `14.24 MB`** |

- **冷启动权衡**：放弃 R2R 省下 `37.4 MB` ZIP 体积，`--sandbox` 冷启动约 `2.2s`（常驻复用后热查询 `2–34 ms`），`--runbook` 单步与 `--shell` 启动约 `0.95s`。
- **保守回退档**：若现场出现高频 System32 二进制模块因裁剪缺失方法且无法通过精准根集修复，可切至 `TrimProfile=conservative`（零 BCL 裁剪，ZIP 增量约 `36–38 MB`）重新签发运行时组件。

---

## 四、双通道安全边界与系统模块适配

### 4.1 只读沙箱（`--sandbox`）三层隔离升级

沿用 [14.readonly-pwsh.md](14.readonly-pwsh.md) 定义的三条不变量（零本机持久化变更、零敏感信息越权、零沙箱执行逃逸），补齐协议对齐与 PowerShell 7 新增语法面：

1. **版本化 NDJSON 协议与整行上限对齐**：阶段 1 固定两端共读的逐行 JSON 契约样例，严格对齐 [worker.rs](../../../crates/cst-kit/src/pwsh/worker.rs) 既有字段并新增 `protocolVersion`：
   - 握手帧 `ready` 必填 `protocolVersion`、`pid`（真实进程 ID）、`langMode`（必须为 `ConstrainedLanguage`）、`loadedModules`（实际导入成功的模块集合；必需核心模块失败时返回 `init_error` 并退出）。Rust 不再硬编码把固定 4+6 个模块记为已加载，改为依据 `ready.loadedModules` 与后续增量 `loaded` 去重，保留未加载可选模块的补载路由。
   - 查询请求沿用现有字段 `id`（`u64`）、`code`、`needModules`、`offline`（`bool`）；响应帧返回 `id`、`ok`、`blocked`、`rule`、`ms`、`loaded`、`stdout`、`stderr`；退出帧处理 `{"type":"exit"}`。协议不兼容或握手校验失败时父进程立即销毁子进程。
   - **整行 4 MiB 上限**：按序列化后的完整 UTF-8 NDJSON 行（含字段名、转义、`stderr` 与末尾 `\n`）计 `4 MiB` 上限；超限时停止积累、继续排空管道，返回小型错误帧并复用同一常驻进程（保持既有契约，避免半截 JSON 导致回收）。
2. **L1a 预检与路由升级**：[crates/cst-kit/src/pwsh/guard.rs](../../../crates/cst-kit/src/pwsh/guard.rs) 的命令头提取器新增支持 PS 7 运算符 `||`、`??`、`??=` 与三元表达式 `? :`，确保分支内的网络探针在 `CST_OFFLINE=1` 下被提前拦截，且 `needModules` 正常提取。
3. **L1b 官方 AST 1:1 迁入与导入后双遍复查**：
   - 将原 `pwsh-bootstrap.ps1` 的全部 `A1–A7` 规则、离线先于 DNS 解析、本机网卡枚举与全地址校验、DNS 解析固化（写回字面 IP 仅执行固化后脚本）完整迁入 `cst-pwsh.exe` 的 C# 代码；导入所需模块后以实际绑定的命令对象、所属模块、别名目标与参数集元数据复查第二遍，通过才执行。
   - **PS 7 并发与后台拦截**：拦截 `ForEach-Object -Parallel`（含 `-ThrottleLimit` 与别名 `%`/`foreach`）与后台运算符 `&`（检查普通 `PipelineAst` 与管道链 `PipelineChainAst` 节点）。
   - **PS 7.6.11 `Test-Connection` 签名适配**：按规范参数名 `TargetName`（同步兼容唯一官方别名 `ComputerName`；旧测试中的 `-CN` 单独按兼容/无效别名回归）执行静态字面量检查、回环/本机网卡拦截与 DNS 固化；按参数元数据禁止 `-Repeat`（含别名）、`-AsJob`、`-Source`、`-Credential`；限制 `-Count`（`1–4`）、`-Delay`（`1–2`，PS 7.6.11 校验器拒绝 `0`）、`-TimeoutSeconds`（`1–5`）；`-TcpPort` 同步纳入外部目标校验。
4. **L2 命令矩阵、安全导入与完整复位**：
   - 保持「允许模块 `Get-*` + 41 项显式非 `Get` 白名单 - 6 个整模块黑名单 - 特例 `Get-*` 黑名单」矩阵，特例 `Get-*` 黑名单增补 PS 7 高风险命令 `Get-Error`、`Get-CmsMessage`、`Get-PSHostProcessInfo`（合计 17 项）。Rust 与 C# 共享同一份 JSON 规则基准并通过自动化测试校验一致性。
   - 预加载 4 个轻量模块必须在移除 `FileSystem` / `WSMan` 提供程序之前完成；锁权后按需导入允许模块时，逐层核验 `System32` 目录与 `.psd1`/`.psm1` 非重解析点（禁止回退到裸目录），按确定绝对路径导入并立刻重锁，导入后复核可见命令与提供程序基线。
   - 每轮执行结束后在 `ConstrainedLanguage` 下完成 5 项基线复位（全局变量值与新增项、函数、别名、偏好变量与 `$Error`、进程环境变量与 `PSModulePath`）；复位或重锁抛出异常时主动退出进程由父进程重建。
5. **L3 Win32 隔离与内存硬限**：保留 `CreateRestrictedToken`（`DISABLE_MAX_PRIVILEGE | LUA_TOKEN`、禁用 `Administrators`、显式 `Medium IL 0x2000` 与重写 `TokenOwner`/`TokenDefaultDacl`）、单进程作业对象（`ActiveProcessLimit=1`、`512 MiB`、全 8 项 UI 限制）、最小句柄继承与独立空临时目录；注入 `DOTNET_GCHeapHardLimit=0x18000000`（`384 MiB`）。

### 4.2 命令清单（`--runbook`）改造

1. **内存流式执行与 `stdin` 时序**：[exec.rs](../../../crates/cst-kit/src/runbook/exec.rs) 保持挂起创建、先入作业再恢复、启动即计时，改用独立异步任务向子进程 `stdin` 写入限长 UTF-8 脚本并写完即关闭写端（不阻塞取消与超时）。C# 侧以非交互 `PSHost`（显式拒绝 `ReadLine`/`Prompt`/`PromptForChoice` 交互请求，防命令永久挂起）创建内存 `Runspace`，全程不落盘临时 `.ps1` 文件。
2. **有界排空与 Rust 统一截尾**：C# 仅限制内存中尚未消费的队列容量，持续排空并向管道完整转发输出直至结束，不擅自丢弃内容；由 Rust 侧既有 `16 MiB` 尾缓冲统一负责脱敏、截尾与「完整输出」链接判定。统一设定 UTF-8 控制台编码并在阶段 1 对照实测原生命令（`dism`、`ping`、超过 `16 MiB` 且末尾含中文无换行错误）的输出保真度。
3. **特殊终态回传与 `Remove-Item` 跳过机制**：沿用 [ADR-056](../../ADR.md) 的宿主环境还原、`.state/tmp` 工作目录、Rust 单条命令识别与抑错改写。延续现有继承 Win32 事件句柄（或独立结构化结果管道）把 `RemoveItemSkipped` 与 `NativeSuccess` 证据显式传回 Rust，与命令类别及退出码交叉核验，杜绝仅凭退出码 `1` 混淆跳过与真实失败：
   - 仅当全部 `ErrorVariable` 均属于 `PathNotFound` 或 `RemoveFileSystemItemIOError`（`HResult` 为 `-2147024864` 共享冲突或 `-2147024863` 锁冲突）时回报 `RemoveItemSkipped`，混合其他真实错误按失败处理。
   - 仅在对应单命令且无其他错误时接受 `robocopy 1..7` 与 `dism`/`msiexec 3010`；取消与超时始终优先。
4. **静态安全审查严守单行边界**：[runbook/guard.rs](../../../crates/cst-kit/src/runbook/guard.rs) 保持单行无控制流审查假设，继续禁止后台符 `&`、空合并 `??` / `??=`、三元运算符 `? :` 与 `-Parallel`。

### 4.3 内置 PowerShell 终端（`--shell`）与系统模块兼容

1. **授权门禁与零宿主写入**：后台提供固定 `POST` 入口拉起独立空白 `--shell` 窗口，路由分发层拒绝非空查询串，处理函数拒绝非空请求体（不接受命令、路径、参数或环境变量）。软件端校验 Bearer Token，Web 端在托管与独立模式下均强制校验同源 `Origin`、`X-CST-Web-Request: 1` 与有效会话 Cookie（加入 [auth_guard.rs](../../../crates/cst-server/src/auth_guard.rs) 的 `requires_strict_web_cookie` 名单），并受 `admit_write` 与最大并发窗口数（8 个）约束。Rust 拉起进程时仅传唯一参数 `--shell`；窗口默认继承 `cst-server` 权限，在 C# 内部跳过 Profile 加载，加载内置 `PSReadLine 2.4.5` 且回读校验 `HistorySaveStyle=SaveNothing`（失败则卸载行编辑器回退基础输入）。
2. **索引化按需补加载（零 5.1 代理）**：`powershell.config.json` 固定写入 `"DisableImplicitWinCompat": true`，禁止产品自动派生 `WinPSCompatSession` 后台 5.1 进程。`--runbook` 与 `--shell` 挂载索引化 `CommandNotFoundAction`：从 `System32\WindowsPowerShell\v1.0\Modules` 仅解析合法 `.psd1` 导出清单与路径（校验非重解析点，缓存命中与未命中结果，避免全盘全文子串扫描），按确定路径自动导入。
3. **模块兼容与支持面边界**：
   - **常用高频模块（15 个，需在阶段 1/4 按模式补全真实查询回归）**：`Dism`、`Defender`、`ConfigDefender`、`NetTCPIP`、`DnsClient`、`NetSecurity`、`Storage`、`Appx`、`ScheduledTasks`、`PnpDevice`、`SmbShare`、`PrintManagement`、`Microsoft.PowerShell.LocalAccounts`、`BitLocker`（沙箱禁用，清单/终端可用）、`PKI`。
   - **已知受限与不可用边界**：
     - `WindowsUpdate` 模块的 `Get-WindowsUpdateLog` 在处理非空更新日志时调用 `Start-Job` 拉起 `$PSHOME\pwsh.exe`，内置宿主不充当该作业宿主，列为受限命令（阶段 1 实测并记录边界，不自动切回 5.1）。
     - `ProcessMitigations`、`ConfigCI` 在 `balanced` 档不可用（`conservative` 档可用）。
     - `BitsTransfer`、`Provisioning`、`PSDiagnostics`、`Get-NetView`、`ISE`、`PSWorkflow`、`PSWorkflowUtility`、`ODataUtils` 在无 Roslyn 的 PS 7 环境下不可用。
   - **命令输出差异与环境快照**：PS 7.6.11 的 `Test-Connection` 默认 Ping 返回 `PingStatus`、`-Quiet` 与默认 `-TcpPort` 返回 `bool`、`-TcpPort -Detailed` 返回 `TcpPortStatus`，同步更新 `pwsh` 技能示例与测试断言；[env_hook.rs](../../../crates/cst-kit/src/env_hook.rs) 只读取共享缓存状态与 WinPE 标记，不在每轮对话派生探针。

---

## 五、交互原则、状态模型与提示词改造

### 5.1 建单时机与三级执行口径

将「何时生成命令清单」与「命令在哪里执行」拆开约束：

1. **建单时机**：沿用现行 [AGENTS.md](../../../app/prompts/AGENTS.md) 纪律，未获队员明确请求时先汇报诊断与方案，经授权后再调用 `runbook` 建单。
2. **第一优先（默认）：命令清单卡片点击运行**。所有系统修改、缓存清理、服务控制、备份与外部程序调用，在桌面 GUI 与 Web 端统一通过内置 PowerShell 7 的命令清单卡片点击执行。
3. **第二优先（手动交互）：打开内置 PowerShell 终端运行**。需要手动敲命令、查看实时交互输出、分步调试，或在当前暂缓单步执行的 TUI 界面中运行命令时，引导队员**不要复制到系统自带终端，打开 CST Pilot 内置 PowerShell 终端输入或粘贴运行**。
4. **显式例外（宿主终端）**：仅当队员明确说明「要在系统自带终端 / 宿主 PowerShell / cmd 里运行」时，模型才给出 Windows PowerShell 5.1 或 `cmd` 兼容命令，并在正文注明目标终端类型与所需权限。

### 5.2 共享验签与分入口状态模型

按工具包根目录拆分「共享运行时完整性」与「三入口各自可用状态」，避免单个配置开关或沙箱冷却误关正常入口：

| 状态维度 | 决定因素 | 生效范围 |
|---|---|---|
| **共享运行时完整性** | `runtime-manifest.json` Ed25519 验签与 31 个文件摘要校验 | 校验失败（缺失/杀软隔离/篡改）时统一停用三模式并回收常驻沙箱，保留其余只读工具、查看与导出功能，禁止静默切回宿主终端 |
| **只读 `pwsh` 状态** | 共享运行时完整性 + `pwsh.enabled` 配置 + 沙箱启动失败 60 秒冷却 | 仅影响只读 `pwsh` 工具（及 `codemode` 内 `tools.pwsh`） |
| **命令清单运行状态** | 共享运行时完整性 + `CST_DISABLE_RUNBOOK_EXEC` 配置 | 仅影响命令清单卡片点击运行（禁用时仍支持复制与导出） |
| **内置终端状态** | 共享运行时完整性 + 后台维护态/并发窗口上限 | 仅影响拉起独立 `--shell` 窗口 |

`/api/health`、`/api/state`、会话快照、工具建单提示与执行前检查共用同一份判定与实际权限（管理员/普通权限）字段，不再由卡片前端写死「管理员」。

### 5.3 提示词、历史兼容与界面改造清单

| 改造目标 | 文件 / 模块 | 具体改动要点 |
|---|---|---|
| 主提示词与技能 | [app/prompts/AGENTS.md](../../../app/prompts/AGENTS.md) · [app/skills/runbook/SKILL.md](../../../app/skills/runbook/SKILL.md) · [app/skills/pwsh/SKILL.md](../../../app/skills/pwsh/SKILL.md) | 统一口径为内置 PowerShell 7.6 LTS；保留建单授权纪律并落实三级执行口径；更新 `Test-Connection` 规则（`-Delay 1–2`）与多返回类型、PS 7 语法限制及受限/不可用模块清单；清理正文中「建议复制到 cmd/PowerShell」的旧指引 |
| 三端斜杠补全描述 | `crates/cst-desktop/src/workbench/composer.rs` · `crates/cst-tui/src/commands.rs` · `src/web/frontend/app/composer/composer.tsx` | 同步更新 `/skill:pwsh`（去掉「Windows PowerShell 5.1」）与 `/skill:runbook` 描述文案，保持与 `REQUIRED_SKILL_NAMES` 1:1 一致 |
| 工具定义、历史兼容与导出 | [pwsh/mod.rs](../../../crates/cst-kit/src/pwsh/mod.rs) · [runbook/model.rs](../../../crates/cst-kit/src/runbook/model.rs) · [runbook/plan_store.rs](../../../crates/cst-kit/src/runbook/plan_store.rs) · [runbook/guard.rs](../../../crates/cst-kit/src/runbook/guard.rs) | 同步更新工具 Schema 描述与拦截文案；`Plan` 结构体新增可选字段 `engine: Option<String>`（新清单写入 `Some("bundled-pwsh7")`）；历史 `engine: None` 的 `cmd` 清单禁运行，历史 5.1 清单保留查看并严格沿用原导出模板（防同日重导误报修改），运行时提示重新生成；新清单导出 `.txt` 保持 BOM、CRLF 与第 2 行 `清单 ID：` 位置不变，在第 2 行之后插入内置 PS 7 运行提示并更新导出回执 `notice` |
| 桌面 GUI / Web 端 / TUI 界面 | `crates/cst-desktop/` · `src/web/frontend/` · `crates/cst-tui/` | 桌面 GUI 与 Web 端卡片主按钮称「运行」，旁注「内置 PowerShell 7 · 实际权限」；提供一键「打开内置 PowerShell 终端」入口；复制按钮附带可见短提示，终端启动失败就近单次报错；软件退出与升级确认弹窗计入存活 `--shell` 数量。TUI 界面补充本地无参 `/shell` 命令与复制提示，TUI 卡片单步运行暂缓 |

---

## 六、预签发运行时、打包与原位升级兼容

1. **独立运行时信任根与服务端只读节配对**：
   - 为内置运行时设立**独立于 OTA 更新开关的 Ed25519 信任根**（官方构建、定制 OTA 构建与禁 OTA 构建默认共用同一官方运行时公钥，定制运行时组件才显式成对替换），彻底避免复用 `ReleaseKey::compiled()` 导致禁 OTA 构建缺公钥或定制 OTA 构建拒验官方组件。
   - 保留 `cst-server.exe` 只读节（`.rdata`）静态标记，内容改为绑定**运行时公钥指纹 + 平台 `win-x64` + 支持的宿主 `protocolVersion` + 开发豁免位**（运行时组件版本号独立于工具包 `VERSION`）。`xtask` 目录校验、ZIP 校验、`sign-release` 与 `--health-check` 共用同一配对判定，正式发行入口拒绝开发豁免位。
2. **预签发可复用组件与仓库供应路径**：
   - 将 `app/tools/pwsh/` 作为独立版本化的预签发组件管理，仅在改动 `tools/cst-pwsh/` 或升级 PowerShell 7 / `.NET 10` 时签发一次：
     1. 无私钥构建机编译 `tools/cst-pwsh/` 并由独立装配脚本校验来源哈希，产出 31 个运行时文件。
     2. 外部 Authenticode 对 `cst-pwsh.exe` 签名，在 Windows 无私钥验收机验证签后三模式启动正常（确认 Authenticode 未破坏 SuperHost 末尾单文件载荷定位）。
     3. 离线签名机核验文件集合与签后宿主身份，用独立签名域签发 `runtime-manifest.json`（绑定组件版本、平台、协议号与 31 个精确相对路径及 SHA-256）。
   - **干净检出与 CI 供应**：`.gitignore` 继续忽略二进制目录 `app/tools/pwsh/`；[runtime.lock.json](../../../tools/cst-pwsh/runtime.lock.json) 锁定预签发组件版本、GitHub Release 组件标签（`pwsh-runtime-<ver>`，不标 Latest）下载地址、归档 SHA-256、公钥指纹与 `runtime-manifest.json` 摘要。[release-build.yml](../../../.github/workflows/release-build.yml) 与本地发行打包前通过 [fetch-runtime.ps1](../../../tools/cst-pwsh/fetch-runtime.ps1) 拉取或复用缓存，再经 `xtask verify-pwsh-runtime --strict-keyless-env --dir app/tools/pwsh --check-lock` 完成 Ed25519 验签与锁文件核对；`pack-dist` 仅复核暂存副本并维持不可变文件集合检查；日常 `cargo check` 与不依赖真实宿主的单测无须落地 31 个文件。
   - 日常 Rust 发版 `xtask dist` / `pack-dist` 仅对 3 个 Rust GUI 可执行文件做常规 Authenticode 签名，`sign-release` 仍只读最终 ZIP 一趟完成签发，零回写。
3. **格式统一切换与旧更新器过渡**：
   - `xtask` 新增 CUI PE64 校验函数（兼容 Subsystem=3 与单文件载荷尾部）校验 `cst-pwsh.exe`。
   - 在同一批次将 `crates/cst-kit/build.rs`、`worker.rs`、`cst-server --health-check`、`xtask verify-tree` / `dist` / `pack-dist` 与 `release.rs` 统一切换为运行时标记 + `runtime-manifest.json` 校验。
   - `cst-server --health-check` 仅做轻量只读验签与标记核对（满足 15 秒慢 U 盘预算，不启动 PowerShell 进程）。
   - 保留 `< 1 KB` 固定非空占位文件于 `app/tools/pwsh-bootstrap.ps1` 供现网旧版 `cst-updater` 通过 `layout.rs` 预检，直至后续提高最低可升级版本后再移除。
4. **原位升级占锁防护与许可**：
   - 进入更新维护态后立即拒绝新开 `--shell`、新步 `--runbook` 与新起 `--sandbox`；触发「重启并安装更新」前检查存活 `--shell` 进程并提示关闭，未释放句柄前不进入文件替换；替换或清理阶段仍遇外部占锁时复用 `cst-updater` 现有 `journal` 与 `recover`。
   - 新增 `app/licenses/powershell-LICENSE.txt`、`app/licenses/dotnet-LICENSE.txt` 与 `app/licenses/psreadline-LICENSE.txt`，登记至 `THIRD-PARTY-NOTICES.md` 与 `REQUIRED_APP_LICENSES`。

---

## 七、源码映射与实施顺序

| 阶段 | 涉及模块与契约文件 | 核心交付与验收 |
|---|---|---|
| **阶段 0 · 原型实测（已完成）** | `E:\tmp\2026-12-23\cst-pwsh-proto\` | 已实测 `balanced`（31 文件、磁盘 `21.69 MB`、ZIP `15.70 MB`）、`PSReadLine 2.4.5` 无痕加载、内存流式 `--runbook`、`Remove-Item` 缺失/占用错误 ID 与 HResult、Medium IL + 512 MiB JobObject（峰值 `97.2 MiB`）、Win32 NLS 中文排序与 `SecretScan` 0 命中 |
| **阶段 1 · C# 宿主与首份预签组件** | `tools/cst-pwsh/`（新建，含 `global.json`、`packages.lock.json`、共享规则 JSON、NDJSON 协议样例、模块装配脚本与 `runtime.lock.json`） | 1:1 迁入 A1–A7、双遍复查、PS 7.6.11 规则（`-Delay 1–2`、`TargetName`/`ComputerName`、管道链 `&`）与 5 项复位；实现整行 `4 MiB` 限长与 `code` 字段协议；实现非交互有界流式 `--runbook` 与特殊终态回传；实现单开关严格参数解析与内部禁 Profile 的 `--shell`；验证损坏 ZIP、`dism`/超 `16 MiB` 中文输出保真、Authenticode 签后三模式启动并产出首份预签发组件 |
| **阶段 2 · Rust 核心接入** | `crates/cst-kit/src/pwsh/`、`crates/cst-kit/src/runbook/`、`crates/cst-kit/src/ps_common.rs`、`crates/cst-kit/src/env_hook.rs`、`crates/cst-kit/build.rs`、`crates/cst-server/src/bin/cst-server.rs` | 接入独立运行时信任根与 `.rdata` 协议标记；按 `loadedModules` 动态维护已加载模块；接入三模式启动、CLR 环境变量清理与共享验签 + 分入口状态模型；升级 `pwsh/guard.rs`、`runbook/guard.rs`、历史 `engine` 字段与导出模板；准备测试用已验签组件并跑通全部红队、协议与单测 |
| **阶段 3 · 提示词、后台接口与三端界面** | `crates/cst-server/`、`crates/cst-desktop/`、`crates/cst-tui/`、`src/web/frontend/`、`app/prompts/AGENTS.md`、`app/skills/{pwsh,runbook}/SKILL.md` | 新增无查询串/无请求体、严格 Cookie 鉴权的 `--shell` 路由与 PID 追踪；下发分入口可用状态与实际权限；更新桌面 GUI 与 Web 端卡片文案、权限徽标、终端入口与退出/升级确认；TUI 界面补充 `/shell` 与复制提示；更新三端斜杠补全描述、主提示词与技能手册 |
| **阶段 4 · 打包、契约、CI 与真机验收** | `crates/xtask/`、`crates/cst-updater/`、`crates/cst-e2e/`、`.github/workflows/ci.yml`、`src/test/runtime-and-doc-contract.test.mjs`、`scripts/dev/desktop-ux-e2e.ps1`、`THIRD-PARTY-NOTICES.md`、`doc/OVERVIEW.md`、`doc/ADR.md` | 接入预签组件供应脚本、CUI PE 校验与旧包/新包双通路测试；同步更新 `desktop-ux-e2e.ps1` 与 `runtime-and-doc-contract.test.mjs`；完成 Win10/Win11、降权/管理员、旧→新原位升级与杀软真机验收；更新 [ADR.md](../../ADR.md) 替代旧 5.1 边界 |

---

## 八、明确延后项

| 主题 | 延后范围与触发时机 |
|---|---|
| **TUI 界面侧命令清单单步执行** | 本方案首期 TUI 界面仅提供 `/shell` 打开内置 PowerShell 终端及卡片复制提示，TUI 卡片单步运行、确认与取消链路另立独立任务排期 |
| **远期运行时独立分包 OTA** | 首期采用整包 OTA（较现网增量约 `15.7 MB`）；后续按校园网与移动热点实际升级耗时，再评估是否拆出独立签名运行时增量包 |
