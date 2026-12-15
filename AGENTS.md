# 提示词

## 项目入口与工程基准

1. 需要了解项目架构、模块职责、安全边界或当前待办时，按需查阅 [OVERVIEW.md](doc/OVERVIEW.md)、[TASKS.md](doc/TASKS.md) 与 [ADR.md](doc/ADR.md)。日常编码以源码、类型与自动化测试为唯一真值。
2. Rust 核心遵循 `earendil-works/pi` 工程规范与大型 Cargo 工作区实践。
3. 执行前端与设计任务时，遵循三项设计核心文件：
   1. [storybook.html](design/storybook.html)：交互瞬态、动效与渲染适配最高规范。
   2. `design/*.pen`（以 [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen) 为基准）：静态组件、静态基础变量与 Shader 最高规范，静态范围优先级高于 `storybook.html`。
   3. [DESIGN.md](DESIGN.md)：文案、术语、报错分层与设计红线最高规范。
4. 执行前端或 Pen 设计任务前，先阅读 `emil` 系与 `gpui` 系 skills，并通过 MCP 获取 Pen 操作方式。
5. `doc/notes/` 为维护者个人记录目录，除非明确提及，否则不主动读取或修改。

## 文档与对话规范

1. 编写或修改 Markdown 文档时，遵守 `timdocize` 与 `lieflat-less-ai-tone` 规范。
2. 直白描述，不用比喻、拟人、夸张和程度副词，不写「我们」「大家」。
3. 每节先给结论再给理由，单段不超过 3 句，对比清单用表格，步骤用有序列表。
4. 删除过时实现与被推翻的决策，不保留过程流水记录。
5. 描述 `.pen` 画布节点时，同时提供 Node ID 和所在区域；涉及界面设计方案时，直接在画布中新建或修改节点。
6. 仅在用户显式指定负责指挥时，通过 `hc` 了解会话与模型档位，完工后用简短直白语句汇报结果。

## 工作流与运行调试

提交到远端前触发：

1. 涉及设计改动时，运行 `node --test src/test/*.test.mjs` 确认 `storybook.html` 静态变量与 `.pen` 一致。
2. 新增跨模块架构决策时，按 150 字上限写入 [ADR.md](doc/ADR.md)。
3. 阶段性改动完成后必须执行编译与测试验证。

本地执行任何 Cargo 命令前，统一通过 [cargo-safe.ps1](scripts/dev/cargo-safe.ps1) 运行（自动预留 2 个逻辑核，禁止裸跑 `cargo`）；当 `target/` 目录总大小超过 35 GB 时，立即执行 `cargo clean` 清空缓存并重新编译（桌面 `release` 入口需包含 `cst-server`、`cst-desktop` 与 `cst-updater`）：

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
