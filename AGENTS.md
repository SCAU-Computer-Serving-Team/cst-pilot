# 提示词

## 项目入口与工程基准

1. 按需查阅 [OVERVIEW.md](doc/OVERVIEW.md)（架构与安全边界）、[TASKS.md](doc/TASKS.md)（当前待办）与 [ADR.md](doc/ADR.md)（架构决策）。日常编码以源码、类型与自动化测试为唯一真值。
2. Rust 核心遵循 `earendil-works/pi` 工程规范与大型 Cargo 工作区实践。
3. 前端与桌面端 UI 严格 1:1 还原三项设计核心文件，画布静态视觉与 Storybook 交互动效均为已定稿规范：
   1. `design/*.pen`（桌面基准 [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen)、Web [cst-pilot-web.pen](design/cst-pilot-web.pen)）：静态布局、字号字重、留白间距、列宽、分隔线、静态基础变量与 Shader 最高规范，静态范围优先级高于 `storybook.html`。
   2. [storybook.html](design/storybook.html)：交互瞬态、动效参数与渲染适配最高规范。
   3. [DESIGN.md](DESIGN.md)：文案术语、报错分层与设计红线最高规范。
4. 执行 Pen 设计或 UI 实现（Web / 桌面端 GPUI）前，先读 `emil` 系与 `gpui` 系 skills，并通过 Pencil MCP 读取操作指引；进入 UI 编码按以下顺序完成：
   1. **隔离上下文**：跨后端与 UI 的任务，先完成数据层与接口验收，再执行 `/compact` 或切独立会话/子代理进入 UI 编码。
   2. **先提参数再编码**：通过 Pencil MCP 导出目标 `.pen` 帧的字号、字重、间距、列宽、分隔线及子态节点，核对 `typography.rs` / `styles.css` 令牌映射，同步阅读 [storybook.html](design/storybook.html) 对应动效段，按视图模块拆文件实现。
   3. **1:1 实渲验收后交付**：UI 改动提交 PR 或交付前，按 [TESTING.md](doc/TESTING.md#23-ui-11-视觉与-cua-验收) 完成 Web 浏览器与桌面 `cua-driver` 深浅双态实渲截图，并与目标 `.pen` 帧及 `storybook.html` 逐项核对通过。
5. `doc/notes/` 为维护者个人记录目录，除非明确提及，否则不主动读取或修改。

## 文档与对话规范

1. 编写或修改 Markdown 文档时，遵守 `timdocize` 与 `lieflat-less-ai-tone` 规范。
2. 直白描述，禁用比喻、拟人以及夸张和程度副词，不写「我们」「大家」。
3. 每节先给结论再给理由，单段不超过 3 句，对比清单用表格，步骤用有序列表。
4. 删除过时实现与被推翻的决策，不保留过程流水记录。
5. 描述 `.pen` 画布节点时，同时提供 Node ID 和所在区域。涉及界面设计方案时，直接在画布中新建或修改节点。
6. 仅在用户显式指定负责指挥或委派任务时，通过 Lody MCP 查询与调度会话及模型档位，完工后关闭不再使用的子会话，用简短直白语句汇报结果。

## 工作流与运行调试

提交到远端前触发：

1. 涉及设计或 UI 改动时，运行 `node --test src/test/*.test.mjs` 确认静态变量与契约通过，并完成深浅双态 1:1 实渲视觉核对。
2. 新增跨模块架构决策时，按 150 字上限写入 [ADR.md](doc/ADR.md)。
3. 阶段性改动完成后必须执行编译与测试验证。

本地执行任何 Cargo 命令前，统一通过 [cargo-safe.ps1](scripts/dev/cargo-safe.ps1) 运行（自动预留 2 个逻辑核，禁止裸跑 `cargo`）。若 `target/` 目录总大小超过 35 GB，立即执行 `cargo clean` 清空缓存并重新编译（桌面 `release` 入口需包含 `cst-server`、`cst-desktop` 与 `cst-updater`）：

```powershell
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 check --workspace --all-targets --locked
pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 test --workspace --locked
```

常用本地启动与隔离调试入口（桌面 `winapp` 自动化与真机验收见 [TESTING.md](doc/TESTING.md)）：

```powershell
# 启动桌面端（--build 增量重编，--release 启动优化版）
.\pi-desktop.cmd

# 构建前端并启动独立 Web 服务
npm run build --prefix src/web/frontend
.\pi-web.cmd

# 隔离数据目录调试
$env:CST_PILOT_ROOT = 'E:\tmp\<YYYY-MM-DD>\kit'
$env:CST_OFFLINE = '1'
```
