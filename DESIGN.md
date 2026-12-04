# CST Pilot 设计系统

本文确立 `cst-pilot` 的设计核心文件体系，并作为全产品的文本最高规范。业务边界、通信契约与运行落盘规则见 [桌面端规格](doc/desktop/SPEC.md)、[Web 规格](doc/web/SPEC.md) 及 [系统架构](doc/ARCHITECTURE.md)。

## 设计核心文件

全产品设计规范由三类核心文件协同定义，各自承担唯一权威职责：

| 核心文件 | 权威范围 | 查阅内容 |
|---|---|---|
| [storybook.html](design/storybook.html) | **动效、令牌与交互行为参考最高规范** | 交互瞬态色（Hover / Active / Focus）、动效时长/缓动/缩放与渲染适配变量；母版实时交互、控件九态、焦点栈与减少动态降级 |
| [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen) 等 `.pen` 画布 | **静态设计、Shader 与整体设计最高规范** | 整体窗口骨架、页面流、静态组件与静态基础变量（颜色、圆角、间距、盒高、字号）；`00A–00H` 母版几何；`00F` 与 [design/asset/](design/asset/) 着色器绑定参数 |
| [DESIGN.md](DESIGN.md) | **文本最高规范** | 视觉定调、三端通道边界、字体分发与回退、运行期硬件保护、跨端异常分流、界面文案术语及设计红线 |

静态与交互边界：

1. **静态范围以 `.pen` 为更高优先级**：[storybook.html](design/storybook.html) 的静态组件与静态基础变量严格对应各 `.pen` 设计稿，不得出现 `.pen` 未定义的静态组件或静态基础变量。
2. **交互瞬态与动效归属交互侧**：Hover / Active / Focus 等交互瞬态色、聚焦阴影、动效时长/缓动/缩放及 CSS 渲染适配参数属于交互侧，不属于 `.pen` 静态范围，由 [storybook.html](design/storybook.html) 规范并与静态基础变量分域管理。

画布文件分工如下：

| 画布路径 | 角色与状态 |
|---|---|
| [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen) | 桌面端与内置 TUI 主流基准画布（`桌面端设计稿` 页含「设计规范」板、`00A–00H` 母版与 `01–07` 业务主区；`Storybook · 动效与交互` 页通过 `browser` 节点挂载 [storybook.html](design/storybook.html)；`终端 · Markdown 与工具态` 页 `IoYJe` 承载终端 Markdown、统一工具态与队列互斥设计） |
| [cst-pilot-web.pen](design/cst-pilot-web.pen) | Web 端单文件画布（`Web 端设计稿` 页含 50 项静态变量、`mode: [light, dark]` 轴、`LKIQI` 规范板、`00A–00F`/`00H` 母版与 `01–07` 主区，保留 Web `0px` 满幅工作区、`44px` 收起态页头、响应式断点与通道状态；`Storybook · 动效与交互` 页通过 `browser` 节点挂载 [storybook.html](design/storybook.html)；`Web 实时调试` 页通过桌面/手机双 `browser` 节点挂载 [pen-web-host.html](design/pen-web-host.html) 接入实时 Web 调试；余项见[待办](doc/TASKS.md#文档与设计规范待办)） |
| [cst-pilot-colors.pen](design/cst-pilot-colors.pen) / [heroui-colors.pen](design/heroui-colors.pen) | 底层色阶与外部组件库参考画布，正式界面直接消费 [storybook.html](design/storybook.html) 语义令牌 |

## 视觉定调与三端边界

`cst-pilot` 定位于冷静紧凑的现场诊断工具界面。中性灰阶构建底面，高对比色仅用于单一主操作与状态图标，层级依赖字重、留白与 `1px` 分隔线建立。

| 操作通道 | 适用范围 | 规范状态 |
|---|---|---|
| GPUI 桌面端 | 执行全部语义令牌、整体版式、三档材质、着色器背景与系统箭头光标 | 主流基准 |
| 窗口内置 TUI | 共用窗口外壳与顶栏，复用语义色阶、报错句式、焦点法则与草稿状态 | 主流基准 |
| 本机 Web 端 | 共享设计语言、动效与报错分流；增加窄视口断点（`≤960px` 聊天侧栏抽屉化，`≤760px` 设置侧栏抽屉化，`390px` 单列）与静态着色回退 | 画布与前端核心规范已对齐，余项持续收敛 |

## 令牌、用色与字体约束

静态基础变量（颜色、圆角、间距、固定盒高、字号）的定义以 `.pen` 设计稿为更高优先级，[storybook.html](design/storybook.html) 严格对应 `.pen` 变量与母版并不得新增 `.pen` 未定义的静态变量。交互瞬态色、动效参数与 CSS 渲染适配变量归属交互侧，以 [storybook.html](design/storybook.html) 为参考最高规范并与静态变量分域管理。

1. **用色硬约束**：正文与交互控件前背景对比度满足 WCAG AA（`≥ 4.5:1`）。成功、警告、危险语义色仅赋给状态图标或浅底徽标，边框与底面保持中性。同一局部视图内最多存在一个 `$accent-solid` 实心主操作。
2. **字体与编码回退**：除代码、命令行、路径、终端等宽网格与状态栏 Nerd 图标使用 `JetBrainsMonoNL Nerd Font Mono`（原生无连字、严格单列等宽）外，其余全部界面与正文（含快捷键标签、时间、指标数值、代码中文注释与表格常规容量列，配合 `tabular-nums`）统一使用思源黑体（`Source Han Sans CN`）。发行包按 SIL OFL 1.1 随包分发双端共用字体 `assets/fonts/SourceHanSansCN-VF.otf`（覆盖 30,926 个 Unicode 码位与 `250–900` 字重）与 `assets/fonts/JetBrainsMonoNLNerdFontMono-{Regular,Medium}.ttf`（v3.5.1，覆盖 12,226 个字形与 Nerd Font 图标集，见[字体构建与分发](doc/release/ARCHITECTURE.md#字体构建与分发)）。Nerd Font 私有区图标仅用于终端状态栏、工具行状态与模态标题等非复制界面铬件，不混入可复制正文。
3. **缺字回退与等宽数字**：超出字库范围的罕见扩展汉字与彩色 Emoji 交由系统字体回退链渲染，保留可复制文本。字体损坏或缺失时回退系统默认字体并弹出非阻塞提示。倒计时、计时秒数、百分比与页码固定启用 `tabular-nums`。
4. **汉字光学对齐与嵌套圆角**：与图标同行水平居中的中文按钮及导航文字底部增加 `2px` 光学偏移，展开箭头紧随标题右侧 `8px`（[cst-pilot-desktop.pen](design/cst-pilot-desktop.pen)「设计规范」区域 `np3Ew`）。嵌套容器圆角按 `max(4px, 外层圆角 - 内边距)` 递进，分组内连续列表行与表格内部单元格取 `0px`。

## 静态结构与着色器保护

界面骨架、母版复用与三档表面材质配方以 [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen) 为准。静态设计稿与前端实现共同遵守以下结构与运行期保护规则：

1. **亲密性与对齐脊线**：同级分组靠留白与 `1px` `$border-subtle` 细线区分，禁止卡片嵌套卡片。设置页等采用底部 `1px` 细线分隔的无框流式列表行，保持 `0..816px` 对齐脊线，鼠标悬停不铺灰色背景块，改为将底部 `1px` 细线沿 `150ms ease-out` 平滑过渡至 `$accent-solid`（按下为 `$accent-solid-hover`，减少动态下 `0ms` 瞬切）；行内或独立的可跳转/展开动作字样及伴随箭头（如 `管理 >`、`配置 >`、`连接 >`、`查看全部… >`、`← 提供商`）静止态用 `$text-secondary`，悬停对应行或控件时沿同一 `150ms ease-out` 曲线平滑高亮至 `$text-primary`（深色更白 `#EDEDEF`，浅色更黑 `#141416`）。键盘聚焦态激活时关闭细线与悬停提亮，无框跳转/展开行的底部细线保持 `$border-subtle`，右侧动作字样与箭头同步提亮至 `$text-primary`，避免与四角/游标滑移指示器产生双高光。浮层菜单项无底边细线，维持轻底悬停。普通工具折叠组与卡内明细各缩进 `24px`，不再产生第三级缩进；垂直引导线起于状态图标或分支圆点正下方并连续延伸至末行；卡内数值列按最长标签左对齐。
2. **动态背景与毛玻璃**：主页与登录页背景对应 [blue-hour.glsl](design/asset/blue-hour.glsl)、[blue-sky.glsl](design/asset/blue-sky.glsl) 与 [night-sky.glsl](design/asset/night-sky.glsl)（配套调色板见 [design/asset/](design/asset/)），浮层毛玻璃对应 [frosted-glass.glsl](design/asset/frosted-glass.glsl)。常规聊天工作台、会话管理与设置页保持静态底面。
3. **硬件诊断停帧与静态回退**：激活期间按显示器刷新率（60–240 Hz）垂直同步并保留 ClearType 亚像素锐度。离开动态页、窗口失焦或最小化、覆盖 `WebActive` 锁定层，以及执行 `sys(gpu)` / `sys(sensor)` 硬件采样期间立即冻结时间轴（`0 FPS`）。系统开启减少动态、处于远程桌面或使用软光栅及低特性级驱动时，回退单帧静态画面或 [blue-hour.css](design/asset/blue-hour.css) 与半透明实底浮层。

## Markdown 富文本排版

对话流中的 Assistant 富文本回复遵循 [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen) `00H · Markdown 富文本`（区域 `MzGTw`，定稿母版 `HmEJM`）与 [storybook.html](design/storybook.html)「Markdown 富文本」条目，桌面端与本机 Web 端采用统一视觉规格。

除代码、命令行与文件路径使用 `JetBrainsMonoNL Nerd Font Mono` 外，正文、标题、代码中文注释、常规西文与非代码数值统一使用思源黑体（`Source Han Sans CN`）。

| 元素 | 视觉与排版规格 |
|---|---|
| 正文与段落 | `Source Han Sans CN` `16/26`（`line-height: 1.625`），`$text-primary`，段间距 `16px`（`$space-section`） |
| 标题阶梯 | 均使用 `Source Han Sans CN` 字重 `600`：`H1` `24/32` 配底部 `1px` `$border-subtle` 细线（下内边距 `10px`）；`H2` `20/28`；`H3` `17/25`；`H4–H5` `15/24`；`H6` `14/22` 且降为 `$text-secondary` |
| 行内样式 | 行内代码使用 `JetBrainsMonoNL Nerd Font Mono` `13px`、`$bg-surface` 底色、`1px` `$border-subtle` 描边、`4px` 圆角（`$radius-control`）、内边距 `1px 5px`；加粗 `700`、斜体常规倾斜、删除线退为 `$text-secondary`；外部链接使用 `$accent-ink` 配底部 `1px` 细线与手型光标 |
| 列表与任务项 | 列表项间距 `6px`（`$space-detail`），标记列宽 `22px` 右对齐且使用 `$text-muted`（无序 `•` / `◦`，有序 `1.` / `A.` / `a.`）；任务复选框对齐系统 `16×16px` 规格（`4px` 圆角、已选铺 `$accent-solid` 配 `$text-on-accent` 对勾，已完成项文字退为 `$text-secondary`） |
| 引用块与分割线 | 引用块左侧 `3px` `$border-strong` 竖线，铺 `$bg-surface` 浅底，右侧 `4px` 圆角，内边距 `10px 14px`，正文 `15/24` `$text-secondary`；水平分割线 `1px` `$border-subtle` |
| 表格 | 外框 `8px` 圆角（`$radius-row`）配 `1px` `$border-subtle` 描边，**去掉单元格内部竖线**仅保留行间 `1px` 横线；表头 `$bg-surface` 配 `13px` `$text-secondary`（字重 `500`）；路径列使用 `JetBrainsMonoNL Nerd Font Mono 13px`，其余普通与容量数值单元格使用思源黑体并启用 `tabular-nums`，数据行启用悬停高亮，宽表横向可滚动 |
| 代码块 | `8px` 圆角（`$radius-row`）配 `1px` `$border-subtle` 描边与 `$bg-surface` 底面，`JetBrainsMonoNL Nerd Font Mono` `13/21`；右上角并排显示语言名（`12px` `$text-muted`）与 `28×28px` 复制钮（点击切换 `$status-success` 勾选 `1.6s`）；语法高亮采用 3 色克制方案：注释 `$text-muted`（中文注释使用思源黑体）、关键字与命令 `$accent-ink`、参数/字符串/数值 `$status-success`，普通文本保持 `$text-primary` |

## 动效与跨端交互契约

动效时长、缓动曲线、控件九态及单组件交互逻辑以 [storybook.html](design/storybook.html) 为最高规范。常规切页禁止使用 `ease-in` 入场曲线与高斯模糊（`blur()`），局部元素位移不超过 `40px`。

| 触发频率 | 典型场景 | 策略边界 |
|---|---|---|
| 百次级 | `Ctrl+P` / `Ctrl+O` 快捷面板、方向键移动、快捷键切档 | `0ms` 瞬时响应 |
| 十次级 | 按钮按压、下拉菜单、折叠展开、相邻 Tooltip | 短过渡与微反馈；相邻悬停跳过初始延迟 |
| 低频级 | 模态弹窗、侧栏收展、分类切页、大图放大 | 快关慢开；关闭过程无回弹且零延迟 |
| 一次性 | 冷启动或从终端首次拉起主页欢迎屏 | 允许错位入场，总延迟上限 `300ms`，站内返回不重播 |

1. **连续性与流式稳定**：折叠区、侧栏与双级选择器中途反向触发时从当前状态平滑折返。流式追加词元不重播段落动画，不破坏文本选区。运行态扫光（`RunningLight`）按字素推进，结束或离屏立即复原。
2. **光标与 `Esc` 焦点栈**：应用内按钮、菜单项、标签与列表行统一使用系统箭头光标；手型指针与下划线仅用于外部网页链接或打开外部文件。每次按 `Esc` 仅关闭最顶层表面，并在 `1` 帧内将焦点归还原触发控件；设置页顶层无浮层、搜索框与子页时按 `Esc` 返回进入设置前的页面。设置页下拉触发器统一使用 `Enter`、`Space` 或 `Alt+↓` 展开，普通 `↑`/`↓` 保留给纵向导航。
3. **输入法与密码隔离**：多行输入框、搜索框与重命名框处于 IME 组合态时，候选窗跟随光标，组合期内 `Enter`、`Esc`、`Tab` 与方向键全部交还输入法。BitLocker 恢复密码框聚焦期间解绑 IME，失焦后恢复；凭据不进入草稿、撤销历史、日志或遥测。
4. **乐观更新与双通道锁定**：发送消息、启用模型排序与批量删除采用本地乐观更新，失败后回滚并保留草稿。开启网页模式后，桌面端全窗口覆盖 `WebActive` 锁定遮罩拦截写操作；关闭软件时若存在运行任务、未决收件箱、进行中导出或非空草稿，弹出退出确认框并将默认焦点置于「继续使用」。

### 异常三级分流与顶部通知

全系统异常按发生位置与打断级别固定分流，禁止在多处重复提示：

| 级别 | 触发位置 | 承载方式 |
|---|---|---|
| 1 级 | 表单字段校验失败（如 BitLocker `400`） | 仅出错输入框边框标为 `$status-danger`，字段下方展示单行原因，保留已填内容 |
| 2 级 | 对话工作台外异常（主页建会话、设置保存、模型拉取） | 主区顶部居中 `40px` 毛玻璃报错条（[storybook.html](design/storybook.html)「顶部报错提示」），仅图标配简短原因，无关闭钮，定时自动收起 |
| 3A 级 | 对话流内已被服务端受理的模型或网关异常 | Assistant 标准正文输出单段中文句式，底部最多附单个默认收起的「详情」折叠块 |
| 3B 级 | 本机存储写满未受理（`507`） | 右侧用户气泡旁显示警示标，下方保留纯图标重试、编辑与移除操作 |

常规异步回执（如「已自动保存」、批量删除结果、断线重连提示）统一由主区顶部居中「顶部通知」承载，常规展示 `2.6` 秒后自动退场，悬停或聚焦期间暂停计时。

## 文案与内容策略

界面文案与色值、间距享有同等约束力。语气保持冷静直白，禁用感叹号、拟人寒暄、营销修辞与防御性免责声明。

1. **上下文经济性**：容器标题、状态图标或按钮位置已交代语境时，内部文案不再复述。补充说明必须至少包含作用范围、不可逆后果或恢复路径之一，否则删除。
2. **高密度区纯图标**：表格组头、气泡底栏与报错气泡旁优先使用纯图标按钮配悬浮提示。模型列表组头右侧固定排布 `search`、`refresh-cw` 与 `plus` 三个纯图标按钮。
3. **唯一术语表**：

| 标准术语 | 禁用混称 | 适用位置 |
|---|---|---|
| 对话 / 新建对话 | 聊天室 / 新提问 / Topic | 侧栏入口与会话单元 |
| 模型服务 | 供应商 / 渠道 / 后端平台 | 设置页模型网关配置 |
| 思考强度 | 推理深度 / 思考预算 / Reasoning | 模型级联菜单第二项，最高档固定为 `Max` |
| 额度点 | 积分 / Token 余额 / 点数 | `cstoa` 专属计量单位 |
| 分支树 / 分支会话 | 历史图谱 / 克隆对话 | `/tree` 与 `/fork` 对应功能 |
| 恢复密码 | 解锁码 / BitLocker 密钥串 | BitLocker 48 位数字输入字段 |

4. **三级报错标准句式**：凭据彼此独立，报错必须点明出问题的具体服务名，采用「`{服务名} {故障现象}，{处理指引}。`」：
   - 凭据失效：`{服务名} 凭据无效或已过期，请在「设置 · 模型服务」更新后重试。`
   - 请求限流：`{服务名} 请求过于频繁，请稍后重试或切换其他模型。`
   - 网络或网关异常：`{服务名} 服务响应异常，请检查网络后重新发送。`
5. **真实数据与时间单位格式**：模型名、诊断字段与命令输出取自源码真实定义，禁止编造假姓名、假学号或虚构模型名。列表时间写为 `YYYY/MM/DD HH:mm`（窄幅 `YYYY/MM/DD`），耗时写为 `3.2s`，数字与容量单位间留一个半角空格（如 `219.4 GB`、`48 MB`）。

## 设计红线与画布纪律

| 正向准则 | 负向禁令 |
|---|---|
| [storybook.html](design/storybook.html) 的静态组件与静态基础变量严格对应 `.pen` 设计稿（`.pen` 优先级更高），交互瞬态与动效变量归属交互侧分域管理 | 禁止在 `storybook.html` 中定义 `.pen` 未包含的静态组件或静态基础变量，禁止将交互瞬态/动效变量混入静态变量分组 |
| 同级分组靠留白与 `1px` `$border-subtle` 细线划分 | 禁止卡片套卡片、分组框内嵌描边子卡或逐行加外框 |
| `$accent-solid` 仅留给当前表面唯一主操作 | 禁止彩色胶囊堆叠分类标签，或用主色铺满次级按钮 |
| 高密度组头与气泡底栏采用纯图标按钮配提示 | 禁止复述按钮或图标已表达的含义，禁止添加礼貌废话 |
| 对话内模型报错走 Assistant 正文配折叠「详情」 | 禁止在主提示区暴露原始 JSON、英文错误码或堆栈 |
| 关键操作与管理功能均提供显式按钮、右键或快捷键 | 禁止把悬停作为重命名、删除或查看报错的唯一入口 |
| 入场动效与减少动态、诊断停帧严格对齐 [storybook.html](design/storybook.html) | 禁止 `ease-in` 入场、常规切页加 `blur()` 或硬件采样期间着色器空转 |
| 画布、演示与界面示例全部采用源码真实字段 | 禁止脱离后端结构拼凑字段或使用虚构示例数据 |

`.pen` 画布工程纪律：

1. 顶层声明 `mode: [light, dark]` 主题轴并绑定语义变量，不手抄裸色值。
2. 左上角放置紧凑「设计规范」样张板（如 [cst-pilot-desktop.pen](design/cst-pilot-desktop.pen)「设计规范」区域 `LKIQI`），规则正文统一沉淀在本文。
3. 主区上方（`y < 0`）建立 `00A–00H` 可复用母版，业务帧通过 `ref` 实例引用。
4. 业务主区沿 `y = 0` 单行横向顺延，全图保持零节点裁切溢出。
