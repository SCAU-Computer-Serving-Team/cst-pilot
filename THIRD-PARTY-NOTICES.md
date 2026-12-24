# 第三方组件声明（Third-Party Notices）

CST Pilot 发行版包含以下第三方组件。各组件以其原有许可证分发；本文件仅为汇总说明，许可证原文以各组件随包文件或上游仓库为准。本项目自身代码以 [MIT](LICENSE) 分发。

## Rust 主线核心组件

以下为 Rust 桌面端、终端、后台服务与原生诊断核心引入的主要第三方依赖（完整依赖版本以 `Cargo.lock` 与 `src/web/frontend/package-lock.json` 为准）：

| 组件 | 许可证 | 来源 | 用途 |
|---|---|---|---|
| gpui / gpui-kit | Apache-2.0 | https://github.com/zed-industries/zed | 桌面端 GPU 加速图形界面框架 |
| ratatui | MIT | https://github.com/ratatui/ratatui | 同窗内置终端字符网格排版引擎 |
| tokio / hyper / reqwest | MIT / Apache-2.0 | https://github.com/tokio-rs | 异步运行时、本机 HTTP/SSE 服务与客户端 |
| chromiumoxide | MIT / Apache-2.0 | https://github.com/mattsse/chromiumoxide | 本机 Edge / Chrome 会话导出驱动（不附带浏览器） |
| serde / serde_json / schemars | MIT / Apache-2.0 | https://github.com/serde-rs | JSON 序列化与工具 Schema 生成 |
| markdown / regex / regress / unicode-width | MIT / Apache-2.0 | https://crates.io | Markdown 解析、多编码正则检索与宽字符度量 |
| React / Tailwind CSS / HeroUI | MIT | https://www.npmjs.com | 本机 Web 端单页应用框架与组件样式 |

## 专用工具与内置运行时

| 组件 | 版本 | 许可证 | 来源 | 用途与条款 |
|---|---|---|---|---|
| PowerShell（SDK 托管核心与标准模块） | 7.6.11 LTS | MIT | https://github.com/PowerShell/PowerShell | 内置只读诊断沙箱、`runbook` 命令清单与独立终端核心引擎，随包位于 `app/tools/pwsh/`，许可证原文见 `app/licenses/powershell-LICENSE.txt` |
| .NET Runtime（win-x64 CoreCLR） | 10.0.16 LTS | MIT | https://github.com/dotnet/runtime | 自包含托管运行时底座，随包静态链接于 `app/tools/pwsh/cst-pwsh.exe`，许可证原文见 `app/licenses/dotnet-LICENSE.txt` |
| PSReadLine | 2.4.5 | BSD-2-Clause | https://github.com/PowerShell/PSReadLine | 内置 PowerShell 终端交互行编辑器（固定禁用历史落盘），随包位于 `app/tools/pwsh/Modules/PSReadLine/`，许可证原文见 `app/licenses/psreadline-LICENSE.txt` |
| ntfs-ng | 0.1.2 | MIT（原包为 MIT / Apache-2.0 双许可，本项目按 MIT 分发） | https://crates.io/crates/ntfs-ng | 纯 Rust NTFS `$MFT` 只读解析引擎，许可证原文见随包 `app/licenses/ntfs-ng-LICENSE.txt` |
| ib-matcher / ib-pinyin-data | 0.4.5 / 0.1.0 | MIT | https://crates.io/crates/ib-matcher | Rust 侧栏搜索与快速打开的中文拼音（全拼／简拼／多音字）匹配引擎 |
| strsim | 0.11.1 | MIT | https://crates.io/crates/strsim | Rust 侧栏搜索与快速打开的受限编辑距离模糊打分 |
| pinyin-match | 1.2.10 | MIT | https://www.npmjs.com/package/pinyin-match | Web 前端侧栏搜索与快速打开的中文拼音匹配库 |

## 字体

四者均为 SIL Open Font License 1.1。字体文件不存于开发仓库（`design/fonts/` 与 `assets/fonts/` 已忽略），发行时随包分发原版可变字体与许可证。OFL-1.1 允许再分发，条件是保留版权声明与许可证原文。

| 字体 | 版本 | 许可证 | 来源 | 用途 |
|---|---|---|---|---|
| Source Han Sans CN（思源黑体可变字体） | 以随包 `SourceHanSansCN-VF.otf` 为准 | OFL-1.1 | https://github.com/adobe-fonts/source-han-sans | 界面正文与中文控件（桌面端与 Web 端共用 `250–900` 字重轴，许可证见 `assets/fonts/LICENSE.txt`） |
| Inter | 以随包文件为准 | OFL-1.1 | https://github.com/rsms/inter | 产品名、模型名、页脚 |
| JetBrainsMonoNL Nerd Font Mono | v3.5.1（随包 `JetBrainsMonoNLNerdFontMono-Regular.ttf` / `JetBrainsMonoNLNerdFontMono-Medium.ttf`） | OFL-1.1 | https://github.com/ryanoasis/nerd-fonts | 桌面端、内置 TUI 与 Web 端统一无连字等宽字体及终端状态栏图标（许可证见 `assets/fonts/JetBrainsMono-OFL.txt`） |
| Noto Sans SC | 以随包文件为准 | OFL-1.1 | https://github.com/notofonts/noto-cjk | 仅设计画布说明文字，不进界面 |

字体用法与分发边界见 [DESIGN.md · 视觉定调、字体与着色器边界](DESIGN.md#2-视觉定调字体与着色器边界)。

## 设计资源

| 资源 | 版本 | 许可证 | 来源 | 用途与条款 |
|---|---|---|---|---|
| transitions.dev 动效片段与开发工具 | 条款更新于 2026-10-10 | 动效片段：站点使用条款；CLI：MIT | https://transitions.dev/terms.html | 已取得访问权限的动效允许修改并随个人或商业产品分发，禁止将动效库本身重新打包分发；开发工具不进入发行包。用法见 [storybook.html](design/storybook.html) 与 [DESIGN.md · 动效与跨端交互契约](DESIGN.md#3-动效与跨端交互契约) |

## 说明

1. 本项目自身代码以 MIT 分发，原文见仓库与发行包根目录的 `LICENSE`。
2. 发行包内 `VERSION` 与 `SHA256SUMS` 用于完整性校验；`SHA256SUMS` 覆盖装配完成时的发行树。
