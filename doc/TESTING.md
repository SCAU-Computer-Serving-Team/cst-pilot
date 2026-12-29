# 测试、桌面自动化与真机兼容验收

本文收纳本地验证命令、`winapp` 桌面端自动化速查与无法由 CI 替代的 Windows 真机验收清单。CI 流水线以 [ci.yml](../.github/workflows/ci.yml) 为唯一真值，运行日志、截图与隔离工具包统一写入仓库外临时目录（`E:/tmp/<YYYY-MM-DD>/` 或 `F:/tmp/<YYYY-MM-DD>/`）。

---

## 1. 本地验证命令与 E2E 分层

测试须指向临时 `CST_PILOT_ROOT` / `PI_CODING_AGENT_DIR` 与本机模拟服务，禁止读写宿主真实凭据或访问生产端点。本地 Rust 命令统一通过 [cargo-safe.ps1](../scripts/dev/cargo-safe.ps1)（自动预留 2 个逻辑核）：

```powershell
# Rust 格式、静态检查与全工作区测试
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 fmt --all --check
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 test --workspace --locked

# Web 前端门禁与单测
npm run lint --prefix src/web/frontend
npm run typecheck --prefix src/web/frontend
npm test --prefix src/web/frontend

# L0 架构、设计、工具契约与界面树门禁
node --test src/test/*.test.mjs

# L1 全三端实栈 E2E（支持 -Scope desktop|web|process 及 -Filter <名>）
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope all

# L2 真实二进制进程与 Windows UIA E2E（未构建时追加 -BuildBinaries）
pwsh -NoProfile -File scripts/dev/run-e2e.ps1 -Scope process

# L3 实网 DeepSeek 契约验收（须交互输入 YES 签发一次性 120s 凭据）
pwsh -NoProfile -File scripts/dev/run-e2e-live-ds.ps1
```

`crates/cst-e2e` 失败时将脱敏摘要写入 `E:/tmp/<YYYY-MM-DD>/e2e-failures/<case>/summary.json`（Web 用例附 `screenshot.png`）。完整线上验收流水线通过 `gh workflow run ci.yml -f full=true` 触发。

| 层级 | 覆盖范围 | 触发方式 | 说明 |
|---|---|---|---|
| `L0` | 依赖边界、设计令牌及三端路由/设置/弹窗 1:1 登记对齐 | 每次 PR | 结合桌面编译期穷尽匹配与 Web 16 路由实测 |
| `L1` | 无头 GPUI 桌面端、内置 TUI、`chromiumoxide` 真实浏览器及跨端同步 | 桌面/TUI 随 PR，全量见 `run-e2e.ps1` | 直连进程内真实 `RunningServer` 与可控 SSE 模拟模型 |
| `L2` | 真实 `cst-pilot.exe` / `cst-server.exe` 健康检查、发现与 5 秒退出，交互单实例与 `winapp` UIA | 本地 `run-e2e.ps1 -Scope process`；`full=true` CI 跑服务端与健康检查子集 | D3D11/WARP 帧耗时与硬件档位另见 [desktop-ux-e2e.ps1](../scripts/dev/desktop-ux-e2e.ps1) |
| `L3` | 真实 `deepseek-flash` 流式对话、只读工具与 `runbook` 确认安全门控 | 仅手动运行 [run-e2e-live-ds.ps1](../scripts/dev/run-e2e-live-ds.ps1) | 内存代理注入密钥不写盘，硬限 8 次请求、`max_tokens <= 512` 与 90 秒总时限 |

---

## 2. 桌面端 CLI 自动化（`winapp`）速查

依赖 PowerShell 7、`winapp`（`winget install Microsoft.winappcli --source winget`）及带 `libx264` 的 FFmpeg（录屏用）。

### 2.1 启动隔离实例并获取窗口句柄

```powershell
$runDir = Join-Path (Join-Path 'E:/tmp' (Get-Date -Format 'yyyy-MM-dd')) ('desktop-' + (Get-Date -Format 'HHmmssfff'))
$kitDir = "$runDir/kit"; $outDir = "$runDir/winapp"
New-Item -ItemType Directory -Force $outDir | Out-Null

pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 run -p xtask -- dist --out $kitDir

$env:CST_PILOT_ROOT = $kitDir; $env:CST_OFFLINE = '1'; $env:CST_ALLOW_UNELEVATED = '1'; $env:WINAPP_CLI_TELEMETRY_OPTOUT = '1'
$kitArg = '"{0}"' -f $kitDir
$srv = Start-Process "$kitDir/app/cst-server.exe" @('--port', '0', '--kit-root', $kitArg) -WindowStyle Hidden -PassThru
Start-Sleep -Seconds 1; if ($srv.HasExited) { throw '隔离后台服务启动失败。' }
$proc = Start-Process "$kitDir/cst-pilot.exe" @('--kit-root', $kitArg) -PassThru

$hwnd = $null
for ($i = 0; $i -lt 15 -and -not $hwnd -and -not $proc.HasExited; $i++) {
    $hwnd = ((winapp ui list-windows -a $proc.Id --json | ConvertFrom-Json) | Where-Object { $_.width -ge 400 -and $_.className -eq 'Zed::Window' } | Select-Object -First 1).hwnd
    if (-not $hwnd) { Start-Sleep -Milliseconds 500 }
}
if (-not $hwnd) { throw '未找到隔离桌面端主窗口。' }
$null = winapp ui inspect -w $hwnd --interactive; Start-Sleep -Milliseconds 150
```

### 2.2 常用命令与关键 `AutomationId`

| 场景 | 命令 |
|---|---|
| 扫描可见交互控件 | `winapp ui inspect -w $hwnd --interactive` |
| 后台点击 / 填普通框 | `winapp ui invoke <AutomationId> -w $hwnd --json` / `winapp ui set-value <AutomationId> "内容" -w $hwnd --json` |
| 等待异步节点 | `winapp ui wait-for <AutomationId> -w $hwnd --timeout 3000 --json` |
| 后台发送 `Esc` | `winapp ui send-keys "esc" -w $hwnd --via post-message --json` |
| 整窗或单控件截图 | `winapp ui screenshot -w $hwnd -o "$outDir/shot.png" --json` |
| 无回显填密钥（须置前） | `pwsh -NoProfile -File scripts/dev/desktop-secret.ps1 -WindowHandle $hwnd -AutomationId login-apikey-input -FromEnv CST_DESKTOP_TEST_KEY` |
| 并发录屏与抽帧 | `pwsh -NoProfile -File scripts/dev/desktop-record.ps1 -WindowHandle $hwnd -OutputPath "$outDir/demo.mp4" -DurationSec 6 -Fps 15 -MaxEdge 1280 -Frames` |

- **导航与视图**：`sidebar-collapse-btn`、`sidebar-new-session-btn`、`sidebar-search-box`、`sidebar-all-sessions-btn`、`sidebar-account-btn`、`sidebar-settings-btn`、`topbar-view-gui-btn`、`topbar-view-tui-btn`、`topbar-open-web-btn`、`tui-viewport`、`tui-editor-region`
- **工作台与设置**：`composer-input`、`composer-model-picker-btn`、`composer-send-btn-b0mrik`、`settings-tab-general`、`settings-tab-providers`、`settings-tab-preferences`、`settings-tab-tools`、`settings-tab-capture`、`settings-tab-voice`、`settings-tab-shortcuts`
- **密码框（只走无回显脚本）**：`login-apikey-input`、`providers-apikey-input`、`bitlocker-pwd-input-<call_id>`

### 2.3 UI 1:1 视觉与 CUA 验收

UI 改动在提交 PR 或交付验收前，须在隔离环境跑通 Web 与桌面端深浅双态实渲，对照目标 `.pen` 帧与 [storybook.html](../design/storybook.html) 完成 1:1 逐项核对：

1. **同步隔离包与测试数据**：在 `E:/tmp/<YYYY-MM-DD>/` 下准备覆盖空态、多模型、多分支与长文本的隔离数据；更新产物时同步覆盖 `kit/cst-pilot.exe`、`kit/app/cst-server.exe`（桌面端实际拉起路径）与 `kit/src/web/frontend/build/client`。
2. **Web 双态实渲检查**：使用本地浏览器脚本截取浅/深模式的主视图、展开态、浮层与窄窗边界，同时断言控制台零报错、零非预期横向溢出及关键节点字号/字重计算值。
3. **桌面端 `cua-driver` 实渲检查**：以独立常驻后台进程启动隔离 `cst-pilot.exe`，截取浅/深模式主视图、滚动段、展开态与浮层，实测悬停、切页、展开收起与 `Esc` 焦点归还；验收后关闭 CUA 会话并终止隔离进程。
4. **逐项对照表**：

| 核对维度 | 参照规范 | 合格判据 |
|---|---|---|
| 字号、字重与光学对齐 | 目标 `.pen` 帧、`typography.rs` / `styles.css` | 标题、表头、正文/数据行、快捷键与数字指标的字号、字体和字重（`400` / `500` / `600`）与画布一致，图文同行基线对齐 |
| 留白、列宽与动态高度 | 目标 `.pen` 帧 | 区块间距、行高、多列脊线、右边缘数值、浮层宽度与窄窗横滚零裁切，折叠展开和虚拟列表行高无遮挡重叠 |
| 线条与表面边界 | 目标 `.pen` 帧、[DESIGN.md](../DESIGN.md) | 仅保留画布定义的 `1px` `$border-subtle` 分隔线；无框细线列表悬停不铺灰块，键盘聚焦态不出现双高光，无多余外边框或行下划线 |
| 交互瞬态、浮层与焦点栈 | [storybook.html](../design/storybook.html) | 悬停响应、展开收起、动效起止边界、减动效降级与 `ViewTransition` 中断无异常；浮层具备防穿透（`.occlude()`）与点外关闭，键盘导航及 `Esc` 逐层归还焦点 |
| 深浅双态与双端口径 | 桌面与 Web `.pen` 双态主题轴 | 浅深模式底面、磨砂玻璃与语义色无串色；桌面端、Web 端与画布保持单向 1:1 对齐，不反改画布迁就代码 |

---

## 3. Windows 兼容性风险与发布前真机验收

### 3.1 本地等效核验

1. **PE 导入表检查**：执行 `dumpbin /imports` 核验 `cst-pilot.exe`、`cst-server.exe`、`cst-updater.exe` 不依赖 `WebView2`、`icuuc.dll`、`VCRUNTIME140.dll` 或 `MSVCP*.dll`。
2. **本机降级覆盖**：核查中文空格路径自定位、关闭「透明效果/动画效果」实底与零位移降级、`100%`–`200%` DPI 渲染，以及本机 TUN 代理下回环与 CSTOA 扫码。

### 3.2 真机抽样矩阵

| 维度 | 抽样范围 | 重点核查项 |
|---|---|---|
| 设备形态 | 组装机、品牌台式机、双显卡笔记本、机械盘旧机 | OEM 自启项、双显卡枚举、机械盘 I/O 队列 |
| 系统镜像 | Win11 22H2–25H2、Win10 1809 / LTSC / 22H2、家庭中文版、神州网信政府版、精简镜像 | DWM 暗色回退、D3D11/WARP 降级、WMI 缺失降级、根证书与国产杀软拦截 |
| 启动介质 | USB 2.0/3.0 U 盘、PSSD、FAT32 / exFAT / NTFS | 低速启动、非 NTFS 降级 `native-walk`、热拔插失效、U 盘原位升级 |
| WinPE | 微 PE、FirPE、优启通、官方 ADK WinPE、只读启动介质 | 缺字体回退、WMI/事件服务缺失结构化报错、`data/` 只读提示 |

### 3.3 发布前最小真机验收清单（`C01–C10`）

| 编号 | 验收操作 | 合格判据 |
|---|---|---|
| `C01` | 解压到中文空格路径并启动 | 确认 UAC 后 5 秒内出主界面，无缺 DLL 弹窗或静默退出，记录杀软提示 |
| `C02` | 检查中文标题、正文与代码块 | 随包思源黑体与等宽字体正常加载，无豆腐块或裁切 |
| `C03` | 登录页浅/深色切换与扫码刷新 | 背景平滑无 1px 竖线，二维码刷新正常，无 TLS 报错 |
| `C04` | CSTOA 登录并完成一次对话 | 账号与额度展示正常，回复完整 |
| `C05` | 设置页切换分类并搜索模型 | 7 个标签切换正常，仅展示已就绪提供商模型 |
| `C06` | 中文输入法（微软拼音/搜狗/微信）组合输入 | 候选态 `Enter` 只上屏不发送，`Esc` 只取消候选不关弹窗 |
| `C07` | 执行只读诊断（`sys`、`disk`、`ls`、`eventlog`、`driver`） | 返回结构化结果；权限或策略受限时返回清晰中文原因 |
| `C08` | 受限账号或加密卷执行 BitLocker 核查 | 区分支持/不支持/权限不足，不把未枚举卷误报为未加密；测试卷核验解锁与错误码（`0x80310000` / `0x80310029`） |
| `C09` | 窄窗（`1024×640`）、内置 TUI 与 Web 通道切换 | 侧栏自动收起无重叠，三端同步，跨 DPI 拖动正常 |
| `C10` | 关闭主窗口并检查任务管理器 | 5 秒内 `cst-pilot.exe` 与 `cst-server.exe` 全部退出无残留 |
