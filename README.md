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
  <img alt="rust" src="https://img.shields.io/badge/Rust-2024-dea584?logo=rust&logoColor=white&labelColor=2b2d31">
  <img alt="react" src="https://img.shields.io/badge/React-19-61dafb?logo=react&logoColor=black&labelColor=2b2d31">
  <img alt="tailwind" src="https://img.shields.io/badge/Tailwind%20CSS-4-06b6d4?logo=tailwindcss&logoColor=white&labelColor=2b2d31">
  <img alt="typescript" src="https://img.shields.io/badge/TypeScript-5.9-3178c6?logo=typescript&logoColor=white&labelColor=2b2d31">
  <img alt="biome" src="https://img.shields.io/badge/Biome-2.3-60a5fa?logo=biome&logoColor=white&labelColor=2b2d31">
</p>

<p align="center">
  <b>下载</b>：<a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/latest">最新发行版</a> · <a href="https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases">全部版本</a>
</p>

**CST Pilot** 是计算机维护队（Computer Service Team，**CST**）的便携式 Windows 现场诊断工具，基于自研 Rust Pi 核心构建，在机主电脑上即插即用，不向系统安装运行环境或驱动。

## 核心能力

1. **只读软硬件诊断**：覆盖整机负载、进程与 GPU 占用、硬件传感、开机自启、Windows 事件日志、设备与驱动，以及纯 Rust `$MFT` / Win32 并行磁盘扫描与全电脑文件检索。
2. **受控修复交付**：常规修复由队员手动执行，工具按风险分档生成 `.txt` 命令清单至 `artifacts/<日期>/runbook/`，并支持一键在记事本打开。
3. **BitLocker 受控操作**：支持只读状态查询，以及经本地隐藏输入或显式确认的恢复密码解锁与解密。
4. **三端工作台**：公用后台服务同时支撑 GPUI 原生桌面端、同窗内置终端（TUI）与本机浏览器 Web 界面，支持会话长图 PNG 与离线 HTML 导出。
5. **原位验签升级**：经双重 Ed25519 验签检查并原位升级只读程序区，保留全部配置与会话历史，异常时自动回滚。

## 开发与启动

支持 Windows 10/11 x64。本机运行 Cargo 命令请通过 [cargo-safe.ps1](scripts/dev/cargo-safe.ps1)（自动预留 2 个逻辑核）：

```powershell
# 启动 Rust 桌面端（顶栏可随时切换图形 / 终端视图，--release 启动优化版）
.\pi-desktop-rust.cmd

# 构建前端并启动 Rust 独立 Web 调试服务
npm run build --prefix src/web/frontend
.\pi-web-rust.cmd

# 运行契约与文档链接检查
node --test src/test/*.test.mjs
```

完整架构、模块源码入口与安全隔离边界见 [项目总览](doc/OVERVIEW.md)，测试与真机验收见 [测试与兼容手册](doc/TESTING.md)。

## 顶层目录

| 目录 | 用途 |
|---|---|
| `crates/` | Rust 工作区：通用核心 `pi-*`、原生诊断与业务核 `cst-kit`、后台服务 `cst-server`、桌面/终端 `cst-{client,desktop,tui}`、更新器 `cst-updater` 与构建工具 `xtask` |
| `src/web/frontend/` | React 19 本机 Web 工作台前端源码 |
| `src/test/` | 架构边界、设计令牌、工具契约与文档链接自动化测试 |
| `app/` | 随发行包只读分发的运行期提示词、诊断技能、默认模板与遥测配置 |
| `design/` | `.pen` 设计画布、[storybook.html](design/storybook.html) 与着色器资源 |
| `doc/` | 精简项目文档（总览、待办、架构决策、测试手册与外部协议） |
| `scripts/dev/` | 本地开发、无回显填密、录屏与 `cargo-safe.ps1` 辅助脚本 |
| `agent/`、`pack/` | 过渡期旧版便携入口与打包资产（阶段 11 清理） |

## 许可与隐私

- 遥测默认启用，未登录时采用匿名安装签名，不采集对话正文、凭据与机主文件名，字段边界见 [信息收集契约](doc/contract.md)。
- 本项目采用 [MIT 许可证](LICENSE)，第三方声明见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
- 名称中的 **pilot** 致敬本项目所基于的开源项目 [pi](https://github.com/earendil-works/pi)。

[更新记录](CHANGELOG.md) · [项目总览](doc/OVERVIEW.md) · [待办议题](doc/TASKS.md) · [测试手册](doc/TESTING.md)
