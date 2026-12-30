# CST Pilot

> 华南农业大学计算机维护队 · 便携式 Windows 现场诊断工具

<p align="center">
  <img src="assets/logo.png" alt="CST Pilot" width="820">
</p>

<p align="center">
  <a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/latest"><img alt="release" src="https://img.shields.io/github/v/release/SCAU-Computer-Serving-Team/cst-pilot?label=release&logo=github&logoColor=white&labelColor=2b2d31&color=5865f2"></a>
  <a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases"><img alt="downloads" src="https://img.shields.io/github/downloads/SCAU-Computer-Serving-Team/cst-pilot/total?label=downloads&logo=github&logoColor=white&labelColor=2b2d31&color=2ea043"></a>
  <a href="LICENSE"><img alt="license" src="https://img.shields.io/github/license/SCAU-Computer-Serving-Team/cst-pilot?label=license&labelColor=2b2d31&color=2ea043"></a>
</p>

<p align="center">
  <img alt="platform" src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078d6?logo=windows11&logoColor=white&labelColor=2b2d31">
  <img alt="rust" src="https://img.shields.io/badge/Rust-2024-dea584?logo=rust&logoColor=white&labelColor=2b2d31">
  <img alt="react" src="https://img.shields.io/badge/React-19-61dafb?logo=react&logoColor=black&labelColor=2b2d31">
  <img alt="tailwind" src="https://img.shields.io/badge/Tailwind%20CSS-4-06b6d4?logo=tailwindcss&logoColor=white&labelColor=2b2d31">
  <img alt="typescript" src="https://img.shields.io/badge/TypeScript-5.9-3178c6?logo=typescript&logoColor=white&labelColor=2b2d31">
  <img alt="biome" src="https://img.shields.io/badge/Biome-2.3-60a5fa?logo=biome&logoColor=white&labelColor=2b2d31">
</p>

<p align="center">
  <b>官网</b>：<a href="https://cst-pilot.cstoa.top/">cst-pilot.cstoa.top</a> ·
  <b>下载</b>：<a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/latest">最新发行版</a> ·
  <a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases">全部版本</a>
</p>

**CST Pilot** 是计算机维护队（Computer Service Team，**CST**）打造的便携式 Windows 现场诊断工具，基于自研 Rust + GPUI 核心构建。工具包免安装放入 U 盘即可运行，不必安装依赖。通过统一的本机后台服务支撑桌面端、同窗内置终端（TUI）与网页端三个界面。

## 快速开始

1. 前往 [cst-pilot.cstoa.top](https://cst-pilot.cstoa.top/) 或 [GitHub Releases](https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/latest) 下载最新版 Windows x64 压缩包（适用于 Windows 10 / 11 x64）。
2. 解压到新目录后双击运行 `cst-pilot.exe`。使用说明与开源协议位于 `docs/`。
3. 安装包不包含模型密钥，可在设置页配置提供商 API Key、自定义网关或使用 CSTOA 扫码登录。

## 核心能力

### 桌面、终端与网页工作台

- **原生桌面端**：采用浅色与 Eigengrau（`#16161D`）深色双主题及窄屏自适应。支持图片拖放粘贴和全局快捷键截图（`F1` 框选标注、`左 Ctrl + 右 Ctrl` 静默快截并采集前台窗口环境），同时提供逐词流式输出、气泡行内编辑与阻尼加速滚动。
- **离线语音输入与 AI 整理**：按需下载签名离线语音包后即可本地实时流式语音转写，默认按右 `Alt` 开关录音。联网时自动调用已配置的轻量化快模型完成标点补全、去口语填充词与排障术语规范，断网或异常时静默保留本地原稿。
- **三端随时切换**：顶栏可直接切换 GPUI 桌面端、Ratatui 同窗内置终端与本机网页端。三端共享全部会话记录与凭据，同时同步截图与模型配置，并实时更新上下文占用与进度。
- **跨会话检索、自动命名与快捷键**：首轮对话自动生成会话标题并支持单选或批量 `AI 重命名`，支持按关键词或拼音跨会话搜索并定位命中消息行。常用操作支持纯键盘完成（`Ctrl+O` 打开会话或产物、`Ctrl+P` 唤起命令面板、`Ctrl+J` 聚焦输入框、方向键导航）。
- **上下文洞察、导出与原位更新**：三端支持 `/context` 查看上下文构成、Delta 增量演进、DNA 色带与本地耗时/费用统计。支持预览并导出高清长图 PNG 或可离线展开详情的 HTML 文件，支持软件内检查更新并在「设置 · 常规 · 软件更新」切换「正式版 / 测试版」通道，经双重 Ed25519 验签后原位替换程序区并保留个人数据，异常时自动回滚。

### 诊断工具与安全维护

工具包固定开放 16 项只读与受控工具，禁用通用命令执行与文件写入：

| 类别 | 工具与能力 | 说明 |
|---|---|---|
| 高速磁盘与文件检索 | `disk`、`ls`、`fffind`、`ffgrep`、`read` | 基于 `$MFT` 单遍流式快照与 Win32 并行接口，现代常见 NTFS 系统下首次建立整卷索引平均约 `0.3～0.6` 秒，缓存命中后查询在 `0.04` 秒以内 |
| 硬件传感与系统诊断 | `sys`、`startup`、`eventlog`、`driver` | 读取 CPU、内存、GPU 负载与温度传感器、活动网络端口、进程状态、开机自启项、Windows 事件日志及驱动状态 |
| 内置 PowerShell 7 排障 | `pwsh`、`/shell` | 随包内置裁剪版 PowerShell 7.6 LTS（独立 Ed25519 验签），在降权 Medium 完整性级别、单进程作业对象与 `ConstrainedLanguage` 沙箱内运行只读查询，并支持 `/shell` 打开内置交互终端 |
| 只读脚本分析 | `codemode` | 在只读 QuickJS 沙箱内并发调用只读工具筛选并汇总数据，支持将异常摘要或图像带入对话 |
| 交互式修复清单 | `runbook` | 按「安全」「低风险」「需确认」分档展示，支持在界面点击通过内置 PowerShell 7 执行单条命令、高风险行内二次确认及导出 `.txt` 供记事本打开 |
| BitLocker 控制 | `bitlocker` | 支持只读查询加密状态；解锁或解密时经本地隐藏输入框读取恢复密钥并关闭输入法，密钥不进入模型上下文、日志或遥测 |
| 联网检索 | `web_search`、`web_fetch`、`get_search_content` | 断网环境下本地工具正常运行；联网支持 Exa 与 DeepSeek 检索，可在「设置 → 工具配置」放行 TUN 代理网段并测试连通 |

### 模型接入与会话控制

- **多提供商与登录**：基于开源项目 [pi](https://github.com/earendil-works/pi) 的核心架构，内置 26 家以上模型提供商（含 Google Vertex 与自定义网关），支持模型目录热更新、密钥连通性测试及 CSTOA 扫码查看额度。
- **实时插队、排队与重试**：流式输出期间可直接插队（Steer）立即截断当前回复并切入新指令，已启动的本机在途工具继续完成当前执行。支持排队发送、中止自动清理与网络异常自动重试。
- **分支树与上下文压缩**：通过 `/tree` 或 `/fork` 从任意历史节点分叉排查，或运行 `/compact` 压缩早期记录保留核心结论。

## 目录分区与安全隔离

工具包将运行状态限制在自身目录四个分区内：

| 目录           | 用途                                        |
| ------------ | ----------------------------------------- |
| `app/`       | 只读程序区：后台服务、更新器、提示词、诊断技能、默认模板与共享字体         |
| `data/`      | 用户持久数据：模型与外观配置、凭据、会话记录、收件箱、运行日志与遥测        |
| `artifacts/` | 现场交付产物：按日期归档的命令清单 `.txt` 与会话导出 PNG / HTML |
| `.state/`    | 运行态与锁文件：服务凭证、写锁与升级事务                      |


## 源码开发与构建

开发环境为 Windows 10/11 x64。本机运行 Cargo 命令须通过 [cargo-safe.ps1](scripts/dev/cargo-safe.ps1)（自动预留 2 个逻辑核）：

```powershell
# 启动桌面端（--release 启动优化版，顶栏可切换 TUI / 网页视图）
.\pi-desktop.cmd

# 构建 Web 前端并启动独立 Web 调试服务
npm run build --prefix src/web/frontend
.\pi-web.cmd

# 检查工作区并运行文档、边界与单元测试
node --test src/test/*.test.mjs
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 check --workspace --all-targets --locked
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 test --workspace --locked
```

| 目录                  | 用途                                                                                                                                       |
| ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/`           | Rust 工作区：通用核心 `pi-*`、诊断与业务核 `cst-kit`、后台服务 `cst-server`、桌面与终端 `cst-{client,desktop,tui}`、更新器 `cst-updater`、端到端测试 `cst-e2e` 与打包工具 `xtask` |
| `src/web/frontend/` | React 19 本机 Web 工作台前端源码                                                                                                                  |
| `src/test/`         | 架构边界、设计变量、工具契约与文档链接自动化测试                                                                                                                 |
| `app/`              | 随包只读分发的运行期提示词、诊断技能、模板与遥测配置                                                                                                               |
| `design/`           | 项目的设计资产                                                                                                                                  |
| `doc/`              | 架构总览、决策记录、测试手册与外部协议文档                                                                                                                    |
| `scripts/dev/`      | 本地构建、无回显填密与辅助脚本                                                                                                                          |

## 隐私与许可

- **隐私与遥测**：默认启用匿名遥测，未登录时使用安装签名上传，不采集对话正文、凭据与机主文件名，可在 `data/config/telemetry.json` 中关闭。完整条款见 [隐私政策（Privacy Policy）](PRIVACY.md)，字段边界见 [信息收集契约](doc/contract.md)。
- **构建与校验**：正式发行包通过本仓库无私钥工作流 [release-build.yml](.github/workflows/release-build.yml) 从公开源码构建并附带 `SHA256SUMS` 与构建证明，软件内原位更新经内置 Ed25519 公钥双重验签。
- **开源许可**：采用 [MIT 许可证](LICENSE)，第三方声明见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。项目名称中的 **pilot** 致敬所基于的开源项目 [pi](https://github.com/earendil-works/pi)。

[更新记录](CHANGELOG.md) · [项目总览](doc/OVERVIEW.md) 