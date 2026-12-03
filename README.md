# CST Pilot

> Computer Service Team · Portable Diagnostics Kit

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
  <img alt="node" src="https://img.shields.io/badge/Node.js-22.19%2B-339933?logo=nodedotjs&logoColor=white&labelColor=2b2d31">
  <img alt="typescript" src="https://img.shields.io/badge/TypeScript-5.9-3178c6?logo=typescript&logoColor=white&labelColor=2b2d31">
  <img alt="react" src="https://img.shields.io/badge/React-19.3-61dafb?logo=react&logoColor=black&labelColor=2b2d31">
  <img alt="tailwind" src="https://img.shields.io/badge/Tailwind%20CSS-4.3-06b6d4?logo=tailwindcss&logoColor=white&labelColor=2b2d31">
  <img alt="heroui" src="https://img.shields.io/badge/HeroUI-3.2-8b5cf6?labelColor=2b2d31">
  <img alt="pi" src="https://img.shields.io/badge/pi-0.85.1-8257e5?labelColor=2b2d31">
  <img alt="powershell" src="https://img.shields.io/badge/PowerShell-7.6-5391fe?logo=powershell&logoColor=white&labelColor=2b2d31">
  <img alt="biome" src="https://img.shields.io/badge/Biome-2.3-60a5fa?logo=biome&logoColor=white&labelColor=2b2d31">
</p>

<p align="center">
  <b>下载</b>：<a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/latest">最新发行版</a> · <a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases">全部版本</a>
</p>

**CST Pilot** 是计算机维护队（Computer Service Team，**CST**）的便携式专用 Agent，为队员提供现场维修时的 AI 技术支持。

特点：

1. **基于开源项目 Pi**。在 [Pi](https://github.com/earendil-works/pi) 的基础上，针对计算机诊断定制。
2. **专门的诊断能力**。配有诊断提示词、技能说明和工具，可以查看磁盘状态、进程占用、设备与驱动等信息。
3. **操作可控**。诊断查询只读，常规修复由队员手动执行。BitLocker 解锁与解密需在 TUI 或 Web 本地输入或确认。
4. **扫描高效**。使用纯 Rust `$MFT` 直读与并行 Win32 遍历加速磁盘扫描，零临时文件落盘。
5. **即插即用**。发行版可存放在 U 盘，内置所需运行环境，无需在机主电脑上安装 Node、Python 或 npm。

## 功能

1. 扫描磁盘状态与文件占用，分析 C 盘等磁盘的空间使用情况，给出清理建议。
2. 查看进程的 CPU、内存和 GPU 占用，帮助定位资源占用异常。
3. 获取硬件参数，以及可读取的温度、风扇和电压数据。
4. 查看整机负载：内存、CPU 总占用率、页面文件、开机时长。
5. 盘点开机自启：注册表启动项、启动文件夹、自启服务，识别已禁用的项目。
6. 查询 Windows 事件日志：错误与警告、开关机与蓝屏历史、应用崩溃、服务故障、登录记录。
7. 检查设备与驱动：异常设备、网卡、蓝牙、音频、显示设备及外接设备。
8. 把需要手动执行的修复命令整理成 txt 清单，保存在工具包的 `artifacts/<日期>/runbook/` 下，按风险分档，供队员逐条复制执行。
9. 在 TUI 或 Web 查询 BitLocker 状态，使用恢复密码解锁卷，或经本地确认发起完整解密。
10. 在 Web 导出日间／夜间样式的会话 PNG 或离线 HTML，保存在 `artifacts/<日期>/sessions/`；支持指定日期与选取轮次。

支持终端和本机 Web 界面。启动后执行 `/web`，即可在浏览器中聊天、查看历史会话、切换模型和管理授权。后续迭代与发行验证见[待办与议题](doc/TASKS.md)。

具体用法与权限、硬件限制见 [工具规格](doc/tools/SPEC.md) 与 [工具接口](doc/tools/API.md)。

## 开发轨道与目录结构

当前仓库并行维护两条轨道，阶段 11 完成发行打包切换后移除旧 TypeScript 扩展目录：

| 轨道 | 代码与入口 | 对齐基线 | 用途 |
|---|---|---|---|
| Rust 主线 | `crates/`、`pi-web-rust.cmd`、`src/web/frontend/` | 上游 Pi `1.5.0` | 核心服务、原生诊断工具链、Web/桌面/TUI 新架构，子包分工见 [CRATES.md](doc/rust/CRATES.md) |
| `v0.6.2` 过渡轨 | `agent/home/extensions/`、`pi.cmd`、`pi-web.cmd`、`pack/` | 上游 Pi `0.85.1` | 现行便携发行版维护与跨端回归对照 |

### 开发版（本仓库）

在 Windows 运行 `pi-desktop-rust.cmd` 打开 Rust 桌面端。顶栏「图形 / 终端」切换工作台，两种视图保留当前会话和草稿。默认启动视图在「设置 · 常规」中选择。

```text
cst-pilot/
|-- pi-desktop-rust.cmd        Rust 同窗图形与终端入口
|-- pi-web-rust.cmd            Rust 独立 Web 服务调试入口（主线）
|-- pi.cmd                     TUI 启动入口（v0.6.2 过渡轨）
|-- pi-web.cmd                 启动 TUI 宿主并打开 Web（v0.6.2 过渡轨）
|-- launcher.ps1               管理员授权与便携运行环境
|-- crates/                    Rust 工作区（pi-* 核心、业务库、cst-server）
|-- assets/                    品牌资源
|-- design/                    设计核心文件（storybook.html、.pen 画布）与着色器资源
|-- agent/home/
|   |-- extensions/            v0.6.2 过渡期 TypeScript 扩展
|   `-- skills/                诊断工具的使用说明
|-- src/web/frontend/          Web 前端源码
|-- doc/                       产品、设计、工具与测试文档
`-- pack/                      v0.6.2 发行版构建脚本
```

### 发行版

```text
cst-pilot/
|-- pi.cmd
|-- pi-web.cmd
|-- launcher.ps1
|-- agent/
|   |-- .runtime/              Pi 运行时，由 pi.cmd 调用
|   `-- home/                  扩展、技能、配置与预构建 Web 界面
|-- pwsh/                      便携诊断程序
|-- assets/, doc/, licenses/   品牌资源、文档与第三方许可
|-- README.md, LICENSE, THIRD-PARTY-NOTICES.md
`-- VERSION, SHA256SUMS, BUILD-INFO.json
```

发行包不含密钥和会话记录。使用后，配置、凭据与会话保存在工具包的 `agent/home/` 下。

## 注意事项

1. 支持 Windows 10/11 x64。启动统一请求 Windows 管理员授权；取消授权或没有管理员凭据时不启动。传感器数据能否读取取决于硬件与驱动。
2. 本仓库用于代码开发，不包含完整便携运行环境。开发准备见 [贡献规范](CONTRIBUTING.md)。
3. 发行包默认使用 DeepSeek 官方 `deepseek-flash`，不包含密钥。队员也可连接 CSTOA 团队服务；所需资源请联系队内委员。联网检索默认使用无需密钥的 Exa MCP。
4. 项目遥测默认启用，未登录时使用工具包安装签名上传，会话统计同时发送到 CSTOA 服务器和 Tim 的 `timserver_1`。CSTOA 登录仅提供经验证的上传账号。收集范围见 [信息收集契约](doc/contract.md)。
5. 本项目采用 [MIT 许可证](LICENSE)，第三方条款见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。

其他运行限制见 [后台服务与运行协调规格](doc/server/SPEC.md)。

## 使用方式

从 [Releases](https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/latest) 下载发行版 ZIP，完整解压到电脑或 U 盘，然后双击 `pi.cmd` 启动终端界面，或双击 `pi-web.cmd` 启动终端宿主并自动打开 Web。在 Windows 用户账户控制（UAC）窗口中确认授权；普通账户需要输入管理员凭据。

交互界面优先在已安装的 Windows Terminal（`wt`）中打开；未安装或启动请求失败时使用系统控制台，不安装终端软件。

1. 首次运行时执行 `/login`，为默认 DeepSeek 服务填写 API key，或登录CSTOA使用社团统一提供的模型。Web 缺少密钥时会提示配置；新会话默认模型在“设置 → 模型偏好”中选择。
2. 描述机主遇到的问题，让 Agent 调用工具协助排查。
3. 使用 `pi.cmd` 启动后，执行 `/web` 可切换到浏览器；也可以双击`pi-web.cmd` 自动完成此步骤。终端会进入待机，请保持终端窗口打开。


## 致谢

名称中的 **pilot** 致敬本项目所基于的 [pi coding agent](https://github.com/earendil-works/pi)。感谢这个伟大的开源项目。

[更新记录](CHANGELOG.md) · [产品规格](doc/SPEC.md) · [文档索引](doc/README.md)
