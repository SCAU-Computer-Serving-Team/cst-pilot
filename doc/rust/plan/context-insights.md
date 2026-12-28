# 上下文洞察方案

本文定义桌面端、Web 端、内置 TUI 与后端实现「上下文洞察」的界面结构、统计口径、数据来源、待补字段与实施步骤。静态视觉定稿见桌面画布 [cst-pilot-desktop.pen](../../../design/cst-pilot-desktop.pen) 中的 `10 · 上下文洞察`（`tKT2C`）与 Web 画布 [cst-pilot-web.pen](../../../design/cst-pilot-web.pen) 中的 `09 · 上下文洞察`（`U1gzHR`）。

## 范围与入口

「上下文洞察」替代原「仪表盘」入口（双端侧栏母版 `L081M1`、`h5AY3` 与业务帧输入框浮层 `h5jG6d` 已同步收口），面向本地多会话与单会话排查场景，复用主侧栏与 864px 居中无框细线布局。内置 PowerShell 7 终端（`cst-pwsh.exe --shell`）禁历史落盘且无命令遥测，排除在上下文洞察之外。

| 端侧 / 入口 | 节点 ID（桌面 `tKT2C` / Web `U1gzHR`） | 展示内容与跳转目标 |
| --- | --- | --- |
| 主侧栏导航 | `L081M1` / `h5AY3` → `P93RpK`、`r790N`、`Du4dO`（Web：`c0P5pK`、`h1kTn`、`C7XPJ`） | 进入 `概览` 专题页，保留 `构成与工具`、`会话明细` 两个同级标签（不附带数量） |
| 输入框上下文浮层 | `h5jG6d` · `Uu7Wp` → `CwuSQ`（浅深双态） | 显示容量条、4 类占比（`工具` / `对话` / `系统与定义` / `技能与注入`）、`API计费`、按需显示的 `CSTOA 积分`（纯数值）、`平均缓存命中率` 与底栏右对齐无框「更多 >」入口 |
| 内置 TUI `/context` | 桌面 `Uu7Wp` → `tHOr1`（`uuEXv`、`q9oIL8`） | 固定 2 行：当前上下文进度条 + 会话累计（计费 Token、缓存命中、输出速率、`API计费`、按需 `CSTOA` 积分、压缩次数） |
| 入口路由表 | 桌面 `Uu7Wp` → `MG3bc` / Web `aCI1Z` → `Ij6Gz` | 主侧栏直达 `概览`，命令面板（`Ctrl+P`）在特定会话内直达 `当前会话 · 会话明细`、其他位置进入 `概览`，输入框浮层「更多 >」直达 `当前会话 · 会话明细`，桌面内置 TUI 命令输出 2 行摘要 |

## 页面结构

三个专题页共享顶栏标题、会话数、日期区间选择器触发器（`LdhTN` / `JxNSq` / `aOoFt`）与专题切换条。

### 01 · 概览（`P93RpK`）

| 区域 | 节点 ID | 职责与展示要点 |
| --- | --- | --- |
| 顶部四格指标 | `Xi4Au` | 保留标签与主数值：`计费 Token`、`API计费`（主值 `CNY`，同行次级字号并列 `USD`；存在未计价模型时在标签行右侧静默提示 `已计价 N/M`，全覆盖时隐藏，样例态隐藏）、`平均缓存命中`、`工具调用` |
| 每日趋势 | `Mx3Wa` | 支持 `Token / 缓存命中 / 积分` 单指标切换（`K9dEW8`，按本地自然日分桶；`积分` 仅在所选区间含 `cstoa` 使用时显示） |
| CSTOA 积分与活跃度 | `x6593`（`b1maT5` / `V7OBWW`） | 上下各占满 `864px` 整行（间距 `40px`，零 CSTOA 时隐藏上方区域）：上方展示当前余额（未登录/离线时返回 `null`，独立显示 `—`）、区间消耗 `3,640`（`Source Han Sans CN 28px`）、通宽 6px 蓝阶比例条与按模型拆分；下方 `近半年活跃度` 热力图（26 周 / 182 天、`26×26px` 格 + `6px` 间距、左侧 `32px` `周一/周三/周五/周日`）配 `会话 / Token` 切换（`LF7XD`）与点选日期筛选 |
| 模型与思考档位 | `U4qr7y` | 紧凑细线折叠表。表头 `tcSVW`、展开态 `QuSaM` 4 行（`基础` / `Token` / `性能` / `质量`）与收起态（`uxzVE`、`dRxg6`、`vFzgs`）共用 `128 / 128 / 136 / 104 / 88`（合计 `584px`）左对齐五列栅格；`Tokens` 列仅保留总量（推理量移入展开态 `Token` 行，且 `cache_write > 0` 时动态追加第 5 项 `缓存写入`） |
| 异常与质量信号 | `uEtsL` | 纯标题 + 6px 五段占比条（`sbb4P`）+ 单行内联明细（`VxHXt`）：`工具失败`、`输出截断`、`模型报错`、`工具降级`、`用户中止`（`runbook` 的失败、超时与拦截不混入工具异常） |
| 全宽会话列表 | `RO0tn`（`bv459`） | 864px 全宽 `会话` 表：顶部配总数角标 `12`、搜索框（支持标题/正文，补齐模型筛选后文案改为 `搜索标题、消息或模型`）与 3 档排序 `q19nj`（`最近更新 / Tokens / 当前 Context`）；列含 `标题 / 模型`（不展示分支叶序号）、`当前 Context`（含占比微条）、`Tokens`、`API计费`、`最近更新` |

### 02 · 构成与工具（`r790N`）

| 区域 | 节点 ID | 职责与展示要点 |
| --- | --- | --- |
| Token 构成与耗时分布 | `nfk91`（`XULSA` / `gxsjt`） | 标题保留 `Token 构成` / `耗时分布`（`gxsjt` 右侧保留速率 `平均输出 181 tok/s`）。左侧单列 8 行 + `共计` 行（无行间横线，行高 `24px`）；右侧与 `Du4dO` 的 `NV6cj` 对齐为 6 段耗时 + `共计` 行（无行间横线，行高 `24px`，独立 `insight-time-*` 色阶） |
| 工具调用与耗时 | `yYTf7` | 紧凑细线折叠表，8 列 `272 / 72 / 104 / 104 / 76 / 76 / 76 / 84`（合计 `864px`）：`工具`、`次数`、`总耗时`、`结果体积`、`失败`、`降级`、`截断`、`最近使用`；覆盖 `OPEN_TOOL_NAMES`（16 项）中已调用的 8 类工具，展开 `scope` 子行（`euvIB`）沿父表 8 列对齐，底部设独立 `共计 · 8 类工具` 行（`×168`、`3m 26s`、`591.2 KB`、`7 / 3 / 6`、`—`） |
| 子调用与 Runbook 双列 | `DBmzA`（`U4GaL` / `o8oLfb`） | 左侧 `codemode 嵌套子调用` 按耗时与次数纯文本排列（不放占比微条）；右侧 `Runbook 执行` 仅统计 `cst-runbook-exec`（新建清单 `engine: "bundled-pwsh7"`，排除无单 cmdlet 耗时的 `pwsh` 脚本与无日志的 `--shell`），带表头 `命令 \| 次数 \| 总耗时 \| 最近使用` 与 `hdr-div-x6` 底线 |
| 技能加载 | `Ykrsk`（`qBgfU`） | 3 列纯文本紧凑表（不放占比微条）：`技能`、`加载次数`、`最近加载`；底部设独立 `共计 · 7 个技能` 行（`×21`、`—`） |
| 上下文压缩与分支 | `CWIMF` | 三格指标：`自动压缩`、`上下文编辑`、`分支摘要`（仅保留标签与次数） |

### 03 · 会话明细（`Du4dO`）

整页聚焦单个会话。控制行（`uyx08`）保留会话下拉选择器（`uqoMc`）、分支选择（`WSQFT`，保留叶序号）与 `打开对话`（`egp48`）。摘要带 `KBnom` 之后分为 `上下文`（`tYAuY`）与 `时间`（`wwjsz`）两大板块。

| 板块 / 区域 | 节点 ID | 职责与展示要点 |
| --- | --- | --- |
| 容量标尺与指标带 | `KBnom`（Web `ftOv3`） | 顶行显示当前占用/窗口与模型（不放纯图标计数）；标尺 `u4OEfd` 与图例 `qCiSw`（Web `XKhdg`）按 4 列 × 2 行网格对齐展示 8 项：首行 `工具结果 30.4k`、`对话 19.6k`、`系统与定义 10.0k`、`Hooks 注入 2.6k`，次行 `技能注入 4.2k`、`压缩摘要 1.6k`、`压缩预留 16k`（`PiJyo`）、`输出预留 64k`（`XaeSW`）；下方 5 格指标仅保留标签与主数值；`Bt9Co`（`cstoa-wrap`）含顶线 `qVoph` 与积分行 `EPVdv`（仅展示本会话 `消耗`，不含全局 `余额`），未使用 `cstoa` 模型时整体隐藏 |
| 板块 01 · 上下文 | `tYAuY`（`j6yVU0` / `Vbth8`） | 板块标题 `X39Hf` 用 `$font-title`（`20px 600`）；内含全宽逐步演进柱图 `j6yVU0`（`总量 / Delta`）与 `Vbth8` 上下文构成明细（7 组可展开手风琴，右侧固定 `56 / 48 / 44` 展示 `净变化 / 当前 Token / 占比`，首轮或无变化留空，回收负值用 `$status-success`） |
| 板块 02 · 时间 | `wwjsz`（`NV6cj` / `a3kn7r` / `KuNyl`） | 板块标题 `awTPS` 用 `$font-title`（`20px 600`）；内含 `NV6cj` 6 段耗时（独立 `共计` 行 `6m 12s / 100.0%`）、`a3kn7r` 逐轮步骤记录（`sooLI` 含 4 项：`全部 22 / 压缩 1 / 异常 3 / 事件 2`，计入模型请求与结构事件；`FkW0S` `#19` 展开态按 `耗时 / 上下文 / 子调用` 逐行排版；`#12` 标 `拦截` `blocked · rule A2`；`#08` 标 `切档位` `medium → high`；`#01` 标 `成功`）与 `KuNyl` / `pgsoz` 本会话工具调用（7 列 + `共计 · 5 类工具`） |

### 关键交互子态（`Uu7Wp`）

1. **日期区间选择器（`gML5y`）**：320px 玻璃浮层，含 6 档预设（`今天 / 1 天 / 7 天 / 14 天 / 30 天 / 全部`）、月历区间网格、起止日期输入、`截至当前` 复选框及 `重置 / 应用`。
2. **时间线增量模式（`OegnX` / Web `uNIDp`）**：以 `0` 轴区分正增长步与压缩回收负值；不展示常驻柱顶数值（具体单步增减通过 0ms 悬停无框读数读取），纵轴刻度与无边框压缩回收标注（`K8B4Oc` / Web `eAVA6`）统一使用 `$font-caption`（`12px`）。
3. **DNA 顺序平铺（`UxIlm`）**：按消息真实进入上下文的顺序展示连续色带与逐项预览（估算值标 `≈`）。

## 统计与显隐口径

| 口径 | 规则 |
| --- | --- |
| 费用计价 | 全局、单会话与浮层统一按官方 API 价格表与 `app/telemetry/currency.json` 计算 `API计费`，`CNY` 与 `USD` 分币种独立展示，禁止跨币种求和 |
| 未计价提示 | 存在未计价模型时于 `Xi4Au` 标签行右侧显示 `已计价 N/M`，全覆盖时隐藏（样例态隐藏） |
| CSTOA 积分 | 只要当前会话或所选日期区间曾经使用过 `cstoa` 模型即显示，零使用时整体隐藏 `Bt9Co`（含 `qVoph` 与 `EPVdv`），不依赖当前登录状态；`余额` 仅出现在 `P93RpK`，离线/未登录返回 `null` 时独立显示 `—` 或隐藏 |
| 工具与命令边界 | 工具按 `failures` / `degraded` / `truncated` 正交计数；`pwsh` 无 `exit_code`，仅展示 `errorKind` 与 `rule`（`blocked` 耗时取 `details.elapsedMs` 或 `ToolResultMessage.duration_ms`）；`Runbook 执行` 仅统计 `cst-runbook-exec`（新建 `engine: "bundled-pwsh7"`）；`--shell` 不采集 |
| 异常汇总口径 | `uEtsL` 包含 `工具失败`、`输出截断`、`模型报错`、`工具降级`、`用户中止` 五项；`runbook` 的失败、超时与拦截不混入工具异常 |
| 逐轮计数与状态 | `sooLI` 的 `全部` 同时计入模型请求与结构事件（样例 `22`），结构事件合并为 `事件 N`（`> 0` 时显示），仅允许展示源码枚举状态（详表见下文） |
| Token 语义与跨端映射 | 后端统一输出 8 类原始数组：`工具定义`、`工具结果`、`工具调用`、`系统提示词`、`技能注入`、`对话消息`、`模型思考`、`注入与摘要`（单会话明细拆为 `Hooks 注入` 与 `压缩摘要`）。`Du4dO` `qCiSw` 与 `CwuSQ` 均将 `系统提示词 + 工具定义` 统称为 `系统与定义`；`CwuSQ` 其余 3 类为 `工具`、`对话`、`技能与注入`（含 Hooks、技能与摘要）。`Usage.reasoning` 缺失时显示 `—`；`cache_write > 0` 时 `QuSaM` 追加 `缓存写入` |
| 技能加载统计 | 统计 `read` 工具读取 `app/skills/*/SKILL.md` 与用户侧 `<skill name="...">` 注入，单次体积取对应 `SKILL.md` 估算 Token，避免与累计重复计费的 `技能注入` 混用 |
| 预留预算 | `PiJyo` 为压缩预留（`reserve_tokens`，默认 `16,384` ≈ `16k`）；`XaeSW` 为输出预留（取当前活跃模型 `max_tokens`，注意受 `adjust_max_tokens_for_thinking` 调整影响） |
| 分隔线与引导线 | 专题页与子态内禁止使用容器定向 `stroke` 替代分隔线；小区域之间靠 `40px` 留白分隔（`Du4dO` 主板块 `上下文` / `时间` 前额外留出 `48px` / `56px`）。横向行分隔线仅限 3 类：① 可展开表单/手风琴（`U4qr7y`、`yYTf7`、`Vbth8`、`a3kn7r`）；② 可跳转列表行（`bv459`、`MG3bc`）；③ `20px` 标题下细线与表格列头下沿 `hdr-div`（如 `o8oLfb`、`yYTf7`、`qBgfU`、`pgsoz`）。纯展示行之间不使用横线，`共计` 直接作为末行 |
| 分段切换控件 | 禁止外层底槽套内层高亮块；统一引用 `00B` 母版 `e0ZoH`、`WqGVV`、`FsRN4`、`iElXu`，外层透明无框。`tKT2C` 保留 7 组：`K9dEW8`、`LF7XD`、`q19nj`、`YpF1c`、`BKfl5`、`sooLI`（4 项：`全部 22 / 压缩 1 / 异常 3 / 事件 2`）、`B7Rrl` |
| 字体与字重 | 界面文案、日期、计数、百分比、耗时、容量、货币与思考档位统一用 `Source Han Sans CN`（`400 / 500 / 600`）；`JetBrainsMonoNL Nerd Font Mono` 仅用于模型/工具/钩子标识、命令与色值令牌且字重上限 `500`。`tKT2C` 与 Web `U1gzHR` 全画板正文与辅文最低字号统一为 `$font-ui`（`14px`，行高 `1.4286`），仅演进图纵轴刻度与 `OegnX` 压缩回收标注使用 `$font-caption`（`12px`，行高 `1.3333`）且不显示常驻柱顶值；`P93RpK`、`r790N` 区块标题与 `Du4dO` 板块标题用 `$font-title 600`（`20px`），`Du4dO` 二级标题用 `$font-body 600`（`16px`），表头/分类标签/主标识/摘要金额 `$font-ui 500`，其余 `$font-ui 400`；与图标同行居中的文字按 `DESIGN.md` §2.3 底部增加 `2px` 光学偏移 |
| 专属颜色令牌 | 26 项 `insight-*` 令牌仅在桌面 `tKT2C`（`Idn2E`）与 Web `U1gzHR`（`Ylwcd`）的专属色板中维护，不进入全局 50 项静态变量、`storybook.html` 与 `DESIGN.md` |

## 动效与交互原语

交互瞬态、动效参数与全部图标反馈以 [storybook.html](../../../design/storybook.html) 中的 `motion-context-insights` 演示为唯一权威。端侧实现遵守三项底线：所有 `:hover` 位移限定在支持悬停的指针设备，应用内控件统一使用系统箭头光标并在键盘聚焦态关闭悬停蓝线，减少动态模式下全部瞬时落位并清零延迟。

| 原语 / 图标 | 适用节点（`tKT2C`） | 交互反馈与动效参数 |
| --- | --- | --- |
| 专题底线与切页 | `O00Vj`、`D2olRm`、`Kphvr` | 专题底线仅过渡 `transform: translateX + scaleX`（`240ms --ease-in-out`，首帧无滑入）；三页切换按标签顺序 `±8px` 轻移入场（`180ms --ease-out`，无 `blur`）；页内筛选与 DNA 视图局部刷新 |
| 轻块选项 `lightSegSelect` | `K9dEW8`、`LF7XD`、`q19nj`、`YpF1c`、`BKfl5`、`sooLI`、`B7Rrl` | 外层透明无底槽；仅过渡 `background-color / border-color / color`（`150ms --ease-out`），按压 `scale(0.97)`（`120ms`）；会话排序走 FLIP 位移补位（`240ms --ease-out`） |
| 浮层与下拉 `dateRangePicker` | `LdhTN`、`JxNSq`、`aOoFt`、`gML5y`、`uqoMc`、`WSQFT` | 触发器打开期间保持持久按下态底色与边框，日历图标按压 `scale(0.94)`，箭标开 `240ms` / 关 `150ms` 旋转 `180°`；浮层沿触发锚点（`top right` / `top left`）开 `220ms` / 关 `150ms` 且 `Esc` 归还焦点；切月沿方向 `±10px` 滑入（`160ms`）；端点选中瞬时切换 |
| 热力图格 `heatmapCellHover` | `V7OBWW` | 禁止悬停放大遮挡邻格；悬停边框提亮（`120ms`），按压 `scale(0.92)`（`120ms`），切换 `会话 / Token` 底色过渡 `180ms`；网格容器托管悬停胶囊（首格 `80ms` 轻驻留，格间移动不收起并沿 GPU `translate3d` `120ms --ease-out` 滑移，视口防裁切，滚动或离开网格即收），提示文本显示完整 `YYYY/MM/DD` 日期与数值 |
| 合成层图表 `chartSegmentLink` | `Mx3Wa`、`x6593`、`j6yVU0`、`OegnX`、`uEtsL`、`XULSA`、`NV6cj` | 每日趋势柱图采用裁切轨 `transform: translateY`（`240ms --ease-out`，零 `height` 布局回流）；演进柱图采用 `clip-path: inset(...)` 连续过渡总量与 Delta 态（`240ms --ease-out`）；两处柱图按容器级连续扫掠（消除柱间缝隙闪烁），`0ms` 显示柱顶无框数值，轴底日期/步号配 `4px` 竖标沿 `translate3d` `140ms --ease-out` 滑移并仅避让邻近刻度（远端刻度保留 `0.42` 参照）；分段条与图例联动内置 `48ms` 间隙桥接，其余项降至 `opacity: 0.35–0.38`（`120ms ease`） |
| 折叠与图标反馈 `insightIconFeedback` | `U4qr7y`、`yYTf7`、`o8oLfb`、`Vbth8`、`a3kn7r`、`bv459`、`egp48`、`fDyIM` | 折叠行与竖向 L 型导轨（`scaleY` 生长）遵循快关慢开（开 `240ms` / 关 `180ms --ease-out`，收起内容先于高度淡出）；模型汇总行采用单节点竖向直滑（`translateY(0 ↔ 41px)`，无交叉淡入淡出）；行首箭头 `0° → 90°`（开 `240ms` / 关 `150ms`，按压 `scale(0.92)`）；展开全部双箭标双向对翻（`240ms --ease-spring`）配悬停微距；`更多 →` 右移 `3px`；`打开对话 ↗` 移 `(2, -2)px`；搜索放大镜聚焦着 `$accent-ink` 且清除 `×` 缩放显隐 |

## 专属颜色令牌

下列令牌仅对 `10 · 上下文洞察`（`tKT2C`）及对应端侧视图生效，画布色板位于 `tKT2C` 第二行右侧 `Idn2E`，不写入全局静态变量表。

| 令牌 | 浅色 | 深色 | 用途 |
| --- | --- | --- | --- |
| `insight-cat-tool-result` | `#1A4BE0` | `#3B6BF5` | 工具结果 |
| `insight-cat-tool-call` | `#3493FB` | `#3493FB` | 工具调用 |
| `insight-cat-tool-def` | `#7F888C` | `#7F888C` | 工具定义 |
| `insight-cat-sys` | `#5F676C` | `#AAB3B7` | 系统提示词 |
| `insight-cat-skill` | `#20A655` | `#3CB264` | 技能注入 |
| `insight-cat-dialog` | `#688FF8` | `#77B4FF` | 对话消息 |
| `insight-cat-thinking` | `#7785DE` | `#7785DE` | 模型思考（并用于 `uEtsL` 工具降级条） |
| `insight-cat-inject` | `#9776E5` | `#9776E5` | Hooks 注入 |
| `insight-cat-summary` | `#DF9520` | `#E4A247` | 压缩摘要 / 注入与摘要 |
| `insight-bar-0` ~ `insight-bar-4` | `#F4F4F5` / `#DDECFF` / `#A9D0FF` / `#688FF8` / `#1A4BE0` | `#21212C` / `#162434` / `#1D344F` / `#2E5787` / `#3B6BF5` | 热力图与柱状趋势 5 档蓝阶 |
| `insight-reserve-compact` | `#F1D8BB` | `#422F16` | 压缩预留（`PiJyo`） |
| `insight-reserve-output` | `#E4E4E7` | `#292936` | 输出预留（`XaeSW`） |
| `insight-signal-danger-soft` | `#FF8A80` | `#8B3531` | 异常条次级红「模型报错」 |
| `insight-tint-warning` | `#FAEEDF` | `#2C2012` | 降级徽标浅底 |
| `insight-tint-danger` | `#FFEAE8` | `#361917` | 失败/压缩徽标浅底 |
| `insight-tint-danger-text` | `#BF091B` | `#FF8A80` | 失败/压缩徽标文字（满足 AA >= 4.5:1） |
| `insight-time-wait` | `#A9D0FF` | `#A9D0FF` | 耗时：模型等待（TTFT） |
| `insight-time-think` | `#3B4EA8` | `#3B4EA8` | 耗时：模型思考 |
| `insight-time-reply` | `#137BE1` | `#137BE1` | 耗时：模型回复 |
| `insight-time-args` | `#0665BE` | `#1B85F2` | 耗时：工具参数生成 |
| `insight-time-exec` | `#189A4E` | `#189A4E` | 耗时：工具执行 |
| `insight-time-other` | `#C5CED2` | `#4F575B` | 耗时：其他开销 |

## 逐轮状态枚举与定义

逐轮步骤记录（`a3kn7r`）与子调用行仅允许展示下列源码真实存在的状态值。

| 层级 | 源码枚举 / 字段 | 界面标签 | 定义 |
| --- | --- | --- | --- |
| 模型响应 `StopReason`（[types.rs](../../../crates/pi-ai/src/types.rs#L583-L598)） | `pending` / `stop` / `toolUse` / `length` / `error` / `aborted` / `deferred` | `进行中` / `成功` / `工具调用` / `截断` / `失败` / `中止` / `挂起` | 请求终态枚举 |
| 工具结果（[normalize.rs](../../../crates/cst-collect/src/normalize.rs#L7-L14) · [types.rs](../../../crates/pi-ai/src/types.rs#L814-L825)） | `!is_error && !is_degraded && !is_truncated` | `成功` | 三项异常标志皆为假 |
| 工具结果（正交，可叠加） | `is_error` / `is_degraded` / `is_truncated` | `失败` / `降级` / `截断` | 分别对应执行错误、子调用异常或 `degradedFrom`、输出截断 |
| `codemode` 子调用（[bridge.rs](../../../crates/cst-kit/src/codemode/bridge.rs#L127-L561)） | `running` / `ok` / `error` / `cancelled` | `进行中` / `成功` / `失败` / `中止` | `details.calls[].status`（`ls` 若 `details.degraded` 为真额外标 `降级`） |
| 只读 `pwsh` 错误（[worker.rs](../../../crates/cst-kit/src/pwsh/worker.rs#L59-L66)） | `blocked` / `unavailable` / `timeout` / `cancelled` / `runtime` / `worker_crash` | `拦截` / `不可用` / `超时` / `中止` / `失败` / `进程崩溃` | `blocked` 附带规则 `L1A_EMPTY`、`L1A_SIZE`、`L1A_NUL` 或 `A1`–`A7`（[guard.rs](../../../crates/cst-kit/src/pwsh/guard.rs#L41-L56) · [rules.json](../../../tools/cst-pwsh/rules.json)）；耗时取 `details.elapsedMs` 或 `ToolResultMessage.duration_ms` |
| `runbook` 命令执行（[exec.rs](../../../crates/cst-kit/src/runbook/exec.rs#L46-L677)） | `running` / `succeeded` / `failed` / `timed_out` / `cancelled` / `blocked` | `进行中` / `成功` / `失败` / `超时` / `中止` / `拦截` | `RemoveItemSkipped`、`robocopy 1..7` 与 `dism`/`msiexec 3010` 均归入 `succeeded` 并附 `status_note`；新建清单 `engine: "bundled-pwsh7"` |
| 会话结构条目（[session_manager.rs](../../../crates/pi-session/src/session_manager.rs#L352-L359)） | `Compaction` / `BranchSummary` / `ContextEdit` / `ModelChange` / `ThinkingLevelChange` | `压缩` / `分支摘要` / `上下文编辑` / `切模型` / `切档位` | 非消息类追加树事件；`ThinkingLevelChange` 仅存新档位，旧档位须回溯前条记录 |

## 源码映射与待补字段

| 能力 | 现有源码位置 | 待补内容 |
| --- | --- | --- |
| 请求级耗时拆分 | [types.rs](../../../crates/pi-ai/src/types.rs#L749) | 现有 `AssistantMessage.duration_ms` 与 `ToolResultMessage.duration_ms`；需补可选 `ttft_ms`、`thinking_ms`、`reply_ms`、`tool_args_ms`（历史日志保持 `null`）与输出生成速率口径 |
| 压缩事件统计 | [session_manager.rs](../../../crates/pi-session/src/session_manager.rs#L222-L243) | `CompactionEntry` 已有 `tokens_before`；需补可选 `tokens_after` 与 `duration_ms` |
| CSTOA 积分按模型与日期拆分 | [billing.rs](../../../crates/cst-kit/src/telemetry/billing.rs#L15-L26) · [draft.rs](../../../crates/cst-kit/src/telemetry/draft.rs#L59) · [account.rs](../../../crates/cst-kit/src/auth/account.rs#L56) | 现有 `BillingRequest` 仅存 `{ request_id, quota_points }`；需补 `model` 与 `timestamp` 并在会话详情联查草稿；`account.rs` 在线返回余额、离线返回 `null` |
| 上下文构成 8 类细分 | [context.rs](../../../crates/pi-session/src/extensions/context.rs#L25-L32) · [compaction.rs](../../../crates/pi-session/src/compaction.rs#L369-L396) · [image_context.rs](../../../crates/cst-kit/src/image_context.rs#L3-L18) | 现有 `ContextBreakdown` 仅 6 项；需拆出 `tool_definitions`、`skills`、`hooks`（包含 `cst-env-snapshot`、`cst-runbook-exec` 与内存展开的 `cst-image-env-context`），并补 `SystemMessage` 分段解析（`OICeK`） |
| 聚合与检索 | [usage.rs](../../../crates/cst-server/src/session/usage.rs) · [index.rs](../../../crates/cst-server/src/session/index.rs#L319) · [search_index.rs](../../../crates/cst-server/src/session/search_index.rs#L10-L11) · [collect.rs](../../../crates/cst-kit/src/telemetry/collect.rs#L48-L65) | 需新增本地自然日区间聚合、工具 `scope` 回溯、`Tokens`/`当前 Context` 排序、`model` 过滤、`Runbook 执行` 聚合、`context_edits`/`branch_summaries` 与 `truncated` 扫描（`telemetry::collect::Metrics` 缺失上述三项） |
| 费用币种与技能清单 | [config.rs](../../../crates/cst-kit/src/telemetry/config.rs#L113-L129) · [layout.rs](../../../crates/cst-updater/src/layout.rs#L22) | 币种联表 `app/telemetry/currency.json`；技能清单来自 `REQUIRED_SKILL_NAMES`（12 项） |

## 实施顺序

设计定稿（桌面 `tKT2C`、Web `U1gzHR`、双端共享母版 `L081M1` / `h5AY3` / `h5jG6d` 与 [storybook.html](../../../design/storybook.html)）及三项深层调试子态（`OICeK` 系统提示分段、`OegnX` 增量 Delta 模式、`UxIlm` DNA 顺序平铺）均已定型。代码实施按以下顺序推进：

1. 在 `crates/pi-ai` 与 `crates/pi-session` 补齐 `ttft_ms`、`thinking_ms`、`reply_ms`、`tool_args_ms`、`CompactionEntry.tokens_after`、`duration_ms`，扩展 `ContextBreakdown` 至 8 类（含 `cst-image-env-context`），并补齐 `SystemMessage` 三段解析（`preamble` / `+ skills` / `cwd`）。
2. 在 `crates/cst-kit/src/telemetry` 为 `BillingRequest` 或结算索引补齐 `model` 与 `timestamp`。
3. 在 `crates/cst-server` 新增上下文洞察聚合接口，支持本地时区日边界区间筛选、`API计费` 分币种汇总、条件 `CSTOA 积分` 汇总、`Runbook 执行`（排除 `--shell`）、技能加载统计、工具 `scope` 回溯与 DNA 顺序条目。
4. 依次实现桌面端 GPUI 视图、Web 前端路由与内置 TUI `/context` 2 行输出，并补齐日期筛选、Delta / DNA 切换、离线 `balance: null` 与零 `cstoa` 使用场景测试。
