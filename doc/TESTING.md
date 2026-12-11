# 测试、桌面自动化与真机兼容验收

本文收纳本地验证命令、`winapp` 桌面端 CLI 自动化速查，以及无法由 CI（持续集成）替代的 Windows 真机兼容性验收清单。CI 全量流水线配置以 [ci.yml](../.github/workflows/ci.yml) 为唯一真值。

运行日志、截图、录屏与隔离工具包统一写入仓库外临时目录（`E:/tmp/<YYYY-MM-DD>/` 或 `F:/tmp/<YYYY-MM-DD>/`）。

---

## 1. 测试原则与本地验证命令

三项隔离底线：

1. **行为导向**：自动化测试验证公开接口、持久化结果、故障恢复与安全边界。
2. **环境隔离**：测试必须指向临时 `CST_PILOT_ROOT` / `PI_CODING_AGENT_DIR`、隔离浏览器目录与本机模拟服务，不读写开发者真实 `auth.json` 或访问生产端点。
3. **区分替身与真机**：模拟测试只验证逻辑与协议。真实 UAC 提权、BitLocker 加密卷、旧版 Windows、WinPE 与国产杀软策略须在实机完成。

本地执行 Rust 命令统一通过 [cargo-safe.ps1](../scripts/dev/cargo-safe.ps1)（自动预留 2 个逻辑核给宿主机）：

```powershell
# Rust 格式、静态检查与全工作区隔离测试
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 fmt --all --check
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 test --workspace --locked

# Web 前端静态检查、类型检查与单测
npm run lint --prefix src/web/frontend
npm run typecheck --prefix src/web/frontend
npm test --prefix src/web/frontend

# 全仓架构、设计、工具契约与界面树门禁（L0）
node --test src/test/*.test.mjs

# L1 全三端实栈 E2E（base + Desktop/TUI + Web 真实浏览器 + process 冒烟）
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope all

# 按端单跑或按名称过滤
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope desktop
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope web -Filter web_handoff

# L2 真实二进制进程与 Windows UIA E2E（未构建二进制时追加 -BuildBinaries；交互桌面用例需 winapp）
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope process
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope process -Filter real_server_binary

# L3 实网 DeepSeek 契约验收（交互式输入 YES 签发一次性凭据后才会调用 api.deepseek.com）
pwsh -NoProfile -File scripts/dev/run-e2e-live-ds.ps1
```

端到端测试（`crates/cst-e2e`）分四层执行，L1 与 L2 自动剥离宿主凭据与数据目录覆写。失败时将脱敏摘要写入 `E:/tmp/<YYYY-MM-DD>/e2e-failures/<case>/summary.json`（可用 `CST_E2E_FAILURE_DIR` 指定目录），Web 用例另附 `screenshot.png`。

| 层级 | 覆盖范围 | 触发方式 | 说明 |
|---|---|---|---|
| `L0` | 依赖边界、设计令牌，以及 Web 路由、桌面路由/设置分类、TUI 弹窗枚举登记 1:1 对齐 | 每次 PR 自动运行 | 结合桌面编译期穷尽匹配与 Web 16 路由实测，及时暴露未登记的新界面入口 |
| `L1` | 无头 GPUI 桌面端、内置 TUI、`chromiumoxide` 真实浏览器及跨端同步 | 桌面/TUI 随 PR，全量见 `run-e2e.ps1` | 直连进程内真实 `RunningServer` 与本机可控 SSE 模拟模型 |
| `L2` | 真实 `cst-pilot.exe` / `cst-server.exe` 的 `--health-check`、服务端发现与 5 秒退出，以及交互桌面单实例、`winapp` UIA 与关闭退出 | 本地 `run-e2e.ps1 -Scope process`；`full=true` CI 仅跑服务端与双健康检查子集 | 与 [desktop-ux-e2e.ps1](../scripts/dev/desktop-ux-e2e.ps1) 分工：前者验功能与进程契约，后者专测 D3D11/WARP 帧耗时与硬件档位 |
| `L3` | 真实 `deepseek-flash` 流式对话、只读工具与 `runbook` 确认安全门控 | 仅手动运行 [run-e2e-live-ds.ps1](../scripts/dev/run-e2e-live-ds.ps1) | 须交互输入 `YES` 消费一次性 120 秒凭据；内存代理注入密钥不写盘，硬限制 8 次出站请求、`max_tokens <= 512` 与 90 秒总时限 |

如需运行完整线上验收流水线（含前端构建、共享字体校验、服务端回归、Web 浏览器与 L2 服务端进程测试），通过 `gh workflow run ci.yml -f full=true` 触发。

---

## 2. 桌面端 CLI 自动化（`winapp`）速查

需 PowerShell 7 与 `winapp`（`winget install Microsoft.winappcli --source winget`）；录屏回退需 PATH 中带 `libx264` 的 FFmpeg。

### 2.1 启动隔离实例并获取窗口句柄

```powershell
$dayDir = Join-Path 'E:/tmp' (Get-Date -Format 'yyyy-MM-dd')
$runDir = Join-Path $dayDir ('desktop-' + (Get-Date -Format 'HHmmssfff'))
$kitDir = "$runDir/kit"
$outDir = "$runDir/winapp"
New-Item -ItemType Directory -Force $outDir | Out-Null

# 使用 xtask 组装干净隔离工具包
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 run -p xtask -- dist --out $kitDir

$env:CST_PILOT_ROOT = $kitDir
$env:CST_OFFLINE = '1'
$env:CST_ALLOW_UNELEVATED = '1'
$env:WINAPP_CLI_TELEMETRY_OPTOUT = '1'

$kitArg = '"{0}"' -f $kitDir
$srv = Start-Process -FilePath "$kitDir/app/cst-server.exe" -ArgumentList @('--port', '0', '--kit-root', $kitArg) -WindowStyle Hidden -PassThru
Start-Sleep -Seconds 1
if ($srv.HasExited) { throw '隔离后台服务启动失败。' }
$proc = Start-Process -FilePath "$kitDir/cst-pilot.exe" -ArgumentList @('--kit-root', $kitArg) -PassThru

$hwnd = $null
for ($i = 0; $i -lt 15 -and -not $hwnd -and -not $proc.HasExited; $i++) {
    $wins = winapp ui list-windows -a $proc.Id --json | ConvertFrom-Json
    $hwnd = ($wins | Where-Object { $_.width -ge 400 -and $_.className -eq 'Zed::Window' } | Select-Object -First 1).hwnd
    if (-not $hwnd) { Start-Sleep -Milliseconds 500 }
}
if (-not $hwnd) { throw '未找到隔离桌面端主窗口。' }
# 首次 inspect 唤醒 GPUI 惰性无障碍树
$null = winapp ui inspect -w $hwnd --interactive
Start-Sleep -Milliseconds 150
```

### 2.2 常用命令、无回显填密与录屏

| 场景 | 命令 |
|---|---|
| 扫描可见交互控件 | `winapp ui inspect -w $hwnd --interactive` |
| 后台点击 / 填写普通框 | `winapp ui invoke <AutomationId> -w $hwnd --json` / `winapp ui set-value <AutomationId> "内容" -w $hwnd --json` |
| 等待异步节点 | `winapp ui wait-for <AutomationId> -w $hwnd --timeout 3000 --json` |
| 后台发送 `Esc` | `winapp ui send-keys "esc" -w $hwnd --via post-message --json` |
| 整窗或单控件截图 | `winapp ui screenshot -w $hwnd -o "$outDir/shot.png" --json` |
| 无回显填入密钥（目标窗口须置前且保持掩码） | `pwsh -NoProfile -File scripts/dev/desktop-secret.ps1 -WindowHandle $hwnd -AutomationId login-apikey-input -FromEnv CST_DESKTOP_TEST_KEY` |
| 并发录屏与帧序列 | `pwsh -NoProfile -File scripts/dev/desktop-record.ps1 -WindowHandle $hwnd -OutputPath "$outDir/demo.mp4" -DurationSec 6 -Fps 15 -MaxEdge 1280 -Frames` |

关键区域 `AutomationId`：

- **导航与视图**：`sidebar-collapse-btn`、`sidebar-new-session-btn`、`sidebar-search-box`、`sidebar-all-sessions-btn`、`sidebar-account-btn`、`sidebar-settings-btn`、`topbar-view-gui-btn`、`topbar-view-tui-btn`、`topbar-open-web-btn`、`tui-viewport`、`tui-editor-region`
- **工作台与设置**：`composer-input`、`composer-model-picker-btn`、`composer-send-btn-b0mrik`、`settings-tab-general`、`settings-tab-providers`、`settings-tab-preferences`、`settings-tab-tools`、`settings-tab-shortcuts`
- **密码框（只走无回显脚本）**：`login-apikey-input`、`providers-apikey-input`、`bitlocker-pwd-input-<call_id>`

---

## 3. Windows 兼容性风险与发布前真机验收

### 3.1 本地等效核验（发布前可在本机完成）

1. **PE 导入表检查**：确认发行二进制（`cst-pilot.exe`、`cst-server.exe`、`cst-updater.exe`）不依赖 `WebView2`、`icuuc.dll`、`VCRUNTIME140.dll` 或 `MSVCP*.dll`。
   ```powershell
   foreach ($exe in @('target\release\cst-pilot.exe', 'target\release\cst-server.exe', 'target\release\cst-updater.exe')) {
       dumpbin /imports $exe
   }
   ```
2. **本机降级覆盖**：将发行包放入含中文与空格的路径测试自定位；在 Windows 设置中关闭「透明效果」与「动画效果」核查实底与零位移降级；在 `100%` / `125%` / `150%` / `200%` DPI 下核查文字裁切与登录页羽化；开启本机 TUN 代理核查回环连接与 CSTOA 扫码。

### 3.2 真机抽样矩阵

| 维度 | 抽样范围 | 重点核查项 |
|---|---|---|
| 设备形态 | 组装机、品牌台式机、核显+独显笔记本、机械盘旧机 | OEM 自启项、双显卡枚举、机械盘 I/O 队列 |
| 系统镜像 | Win11 22H2–25H2、Win10 1809 / LTSC / 22H2、家庭中文版、神州网信政府版、精简镜像 | DWM 暗色回退、D3D11 / WARP 降级、WMI 缺失降级、系统根证书与国产杀软拦截 |
| 启动介质 | USB 2.0/3.0 U 盘、PSSD、FAT32 / exFAT / NTFS | 低速启动、非 NTFS 卷降级 `native-walk`、热拔插缓存失效、U 盘原位升级 |
| WinPE | 微 PE、FirPE、优启通、官方 ADK WinPE、只读启动介质 | 缺字体回退、WMI/事件服务缺失结构化报错、`data/` 只读清晰提示 |

### 3.3 发布前最小真机验收清单（`C01–C10`）

| 编号 | 验收操作 | 合格判据 |
|---|---|---|
| `C01` | 解压到含中文与空格路径并启动 | 确认 UAC 后 5 秒内出现主界面，无缺 DLL 弹窗或静默退出，记录杀软/SmartScreen 提示 |
| `C02` | 检查中文标题、正文与代码块 | 随包思源黑体与等宽字体正常加载，无豆腐块或行高裁切 |
| `C03` | 登录页浅/深色切换与扫码刷新 | 背景平滑无 1px 竖线，二维码刷新正常，无 TLS 证书报错 |
| `C04` | CSTOA 登录并完成一次对话 | 账号与额度正常展示，可用模型回复完整 |
| `C05` | 设置页切换分类并搜索模型 | 5 个设置标签切换正常，仅展示已就绪服务商模型 |
| `C06` | 中文输入法（微软拼音/搜狗/微信）组合输入 | 候选态按 `Enter` 只上屏不发送，按 `Esc` 只取消候选不关弹窗 |
| `C07` | 执行只读诊断（`sys`、`disk`、`ls`、`eventlog`、`driver`） | 返回结构化结果；遇权限或策略受限时返回清晰中文原因 |
| `C08` | 受限账号或加密卷执行 BitLocker 核查 | 正确区分支持/不支持/权限不足，不把未枚举卷误报为未加密；获准测试卷核验解锁与错误码（`0x80310000` / `0x80310029`） |
| `C09` | 窄窗（`1024×640`）、内置 TUI 切换与 Web 通道切换 | 侧栏自动收起无重叠，三端状态同步，跨不同 DPI 显示器拖动正常 |
| `C10` | 关闭主窗口并检查任务管理器 | 5 秒内 `cst-pilot.exe` 与 `cst-server.exe` 全部退出，无残留进程 |
