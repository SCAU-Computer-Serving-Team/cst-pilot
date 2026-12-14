# 待办与待决议题

本文仅记录当前尚未完成的开发任务、待决议题与发布前真机验收项。已完成项随合入移出，不再保留历史验收流水。

## 主线未完阶段

| 阶段 | 模块 | 剩余待办 | 依据 |
|---|---|---|---|
| 阶段 9.4 | `desktop` / `web` | 键盘友好交互按 `P1-4`（侧栏与抽屉）→ `P2`（对话浏览态、登录账号、灯箱与快捷面板视觉统一）收尾 | [9.4.keyboard-navigation.md](rust/plan/9.4.keyboard-navigation.md) · [ADR-024](ADR.md#adr-024设置页改用无框通栏细线流并确立-altm-键位与单键全选切换) |
| 阶段 10 | `desktop` / `tui` | 完成内置 TUI 分支树、命令清单块与半行视觉滚动的真窗、异构 DPI、中文输入法候选框与硬件采样停帧实测 | [10.tui.md](rust/plan/10.tui.md) · [ADR-043](ADR.md#adr-043内置-tui-原地承载底部半屏分支树独立命令清单块与半行视觉滚动) |
| 阶段 11 | `codemode` | 完成 `xtask dist` 静态产物导入表核验（确认无新增外置 DLL）与真窗交互验收（代码、三端界面、导出与自动化测试已落地） | [11.codemode.md](rust/plan/11.codemode.md) · [ADR-046](ADR.md#adr-046启用-pi-runtimecodemode-并采用复用既有工具护栏的只读脚本沙箱) |
| 阶段 12 | `release` | 构建单文件便携引导器（`portable.exe`），接入生产升级公钥 `CST_UPDATE_PUBLIC_KEY` | [ADR-006](ADR.md#adr-006阶段-11-采用单文件便携引导器与直观子目录分发) · [ADR-045](ADR.md#adr-045清退旧版-nodepi-过渡资产并统一开发启动入口) |
| 阶段 13 | `kit` / `server` / `desktop` / `web` | 完成 UAC 提权真窗运行、跨机历史清单与杀软环境实测验收（执行器、审查护栏、Hook、双端界面、导出与自动化测试已落地） | [13.runbook-execution.md](rust/plan/13.runbook-execution.md) · [ADR-048](ADR.md#adr-048交互式-runbook-采用用户主动触发-hookpowershell-51-与选项-a-边界) |
| 阶段 14 | `kit` / `desktop` / `tui` / `web` | 完成杀软（Defender/火绒/360）/WDAC 真机矩阵、`xtask dist` 发行包与升级验签验收（三层沙箱、`codemode` 联动、三端卡片、UAC 提权验证与自动化回归已落地） | [14.readonly-pwsh.md](rust/plan/14.readonly-pwsh.md) · [ADR-052](ADR.md#adr-052新增三层隔离的只读-powershell-51-诊断工具-pwsh) |
| 优化阶段 3 | `pi-core` / `web` / `desktop` | 3A：`pi-session` 内部结构整理与 Web 全局事件订阅、大组件拆分；3B：桌面端首帧与长会话复测，分记 ZIP 与解包体积 | [OVERVIEW.md](OVERVIEW.md) |

## 功能迭代待办

| 模块 | 待办项 |
|---|---|
| `web` | 面向 Chromium 86 单独构建兼容版 Tailwind 3.4 样式并验证组件交互 |
| `web` / `desktop` | 实现 `/dashboard` 用量概览、趋势与逐请求记录展示 |
| `web` / `desktop` | 确定会话分享的承载渠道、敏感信息核对与过期销毁规则后落地实现 |
| `web` / `desktop` | 实现当前会话内逐条查找（`Ctrl+F`） |
| `desktop` / `web` | 命令清单支持多选或一键顺序运行步骤 |
| `web` | P2 视觉微调：`.composer-chip .chip-remove` 热区放大至 `≥ 20×20px`、校准 `/sessions` 行高至 `40px`、对齐 `/login` 缩放标签与图标最小尺寸；对齐 [cst-pilot-web.pen](../design/cst-pilot-web.pen) 剩余交互页 |
| `telemetry` / `release` | 生产服务部署：上线 OA 请求级扣点接口 `/api/agent/llm/billing` 与版本升级签名清单接口 `/api/agent/releases/latest`（见 [OPERATIONS.md](telemetry/OPERATIONS.md#发布与回退)） |

## 待决议题

| 编号 | 议题 | 决策焦点 |
|---|---|---|
| `E2` | BitLocker AI 填参的客户端草稿与附件脱敏边界 | 确定前端本地草稿（`sessionStorage`）与图片附件出现恢复密码时的检测与清理规则 |
| `E5` | 会话分享发布与隐私核对规则 | 确定分享链接服务端承载、访问控制、过期销毁与上传前隐私确认流程 |
| `S1` | 会话效果评估指标 | 评估是否补充会话内重复提问或界面等待等效果指标 |
| `S4` | 模型报错原文保留上限 | 评估调整前 10 组报错原文上限或补充错误类别计数 |
| `O1` | 安装密钥遗失与异常批量注册治理 | 确定密钥丢失处理流程与异常批量注册告警阈值 |
| `O2` | 按日汇总 CSV 导出与成员姓名核对 | 为遥测接收端 CLI 补充 `daily_rollup` 汇总导出及成员资料核对 |

## 发布前真机与实盘待测

验收步骤与合格判据见 [TESTING.md](TESTING.md#3-windows-兼容性风险与发布前真机验收)：

- [ ] **存储多环境实盘验收（阶段 9.3 `1E`）**：覆盖 SATA/USB-SAT/RST 控制器、真实断连 SMB/UNC、4Kn 盘、BitLocker 加密与锁定两态、热拔插换盘与只读介质。
- [ ] **桌面端与 TUI 真窗验收**：覆盖 Windows 前台输入、UAC 提权、异构 DPI 跨屏拖动、中文输入法候选框、远程桌面与硬件诊断停帧。
- [ ] **Windows 兼容矩阵抽样**：完成 Win10（含 1809 / LTSC）、Win11、家庭中文版、神州网信政府版、WinPE 及国产杀软环境 `C01–C10` 抽样验收。
- [ ] **发行包签名与原位升级实测**：使用生产公钥完成干净 `xtask dist` 签名、U 盘原位升级与 15 秒健康检查回滚实测。
