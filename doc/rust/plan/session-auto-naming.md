# 会话自动命名与管理态对齐方案

本文定稿「会话自动命名」与「侧栏 / 全部会话管理态对齐」的核心设计。静态视觉基准见 [cst-pilot-desktop.pen](../../../design/cst-pilot-desktop.pen) 与 [cst-pilot-web.pen](../../../design/cst-pilot-web.pen)，交互动效基准见 [storybook.html](../../../design/storybook.html)。

---

## 1. 画布与交互对齐规范

| 区域 | 节点 ID（桌面 / Web） | 规范 |
| --- | --- | --- |
| `03 · 设置 > 模型偏好` | `lTWwV`（`p9DO9t`）、`qf4wx`（`jNJPz`） | 标题统一为「默认模型」，同时作为新会话与自动命名的默认模型源 |
| `03 · 设置 > 常规` | `q8TgB > lFQiH`（桌面 `JSaDC` / Web `Zazlp`） | 新增 `52px` 无框行「自动命名模型」；右侧触发器展示 `跟随默认` + 生效模型名，支持从已配置模型中单独指定 |
| 单选右键菜单 | `00C > UWt8w`（深色 `L0yot1`）、`hGjxW > o5Ppo`、桌面 `hXtL9 > gbNEA` | 顺序为 `重命名` → `AI 重命名`（`sparkles`）→ `管理` → 分隔线 → `删除` |
| 管理态右键菜单 | 侧栏 `WuTlS > fNUa6`；全部会话 `t5q3rs`（桌面 `bWKtm` / Web `neYaJ`） | 顺序为 `AI 重命名`（`sparkles`）→ 分隔线 → `删除`；补齐全部会话管理态右键菜单 |
| 侧栏管理态 | `00A > h5AY3 > STl1A`（`WuTlS > b5kCdx`） | 「最近」行右侧仅保留 `全选`，移除桌面端多余的 `删除` 按钮；批量操作统一由右键菜单承载 |
| 全部会话顶栏与操作行 | `hGjxW`、`t5q3rs`、`KvvVJ`、`hHcQ9`、桌面 `hXtL9` | 删除 `44px` 页头右侧管理/完成钮；`816px` 内容列顶部常驻 `32px` 操作行（非管理态右侧放 `管理`；管理态左侧放 `已选择 N 个`，右侧依次放 `全选`、`删除`、`完成`）。切入管理态纵向位移恒为 `0px`，仅行内标题右移 `24px` 露出复选框 |
| 快捷面板 `Ctrl+P` | `01 > X9p2ZR > mAdEz`（桌面 `FBodb` / Web `G1MNKT`） | 「当前会话命令」末尾新增 `AI 重命名`，仅在特定会话内可用 |

---

## 2. 后端核心设计

### 2.1 分层与模块

在 `cst-server` 抽离薄复用模块 `crates/cst-server/src/aux_llm.rs`，供语音整理（[polish.rs](../../../crates/cst-server/src/voice/polish.rs)）与会话命名（`crates/cst-server/src/session/auto_title.rs`）共用：

1. **模型解析**：支持 `FollowDefault`（取全局默认模型）与 `Explicit { provider, model_id }`（取常规设置指定模型），自动校验凭据有效性。
2. **单轮静默调用**：封装 `ModelRuntime::stream_simple`，强制 `tools: None`、`CacheRetention::None`、独立 `session_id`、尝试关闭思考档（钳制至最低支持档）并绑定硬超时与 `CancellationToken`。
3. **输入脱敏**：复用 BitLocker 恢复密码掩码与硬凭据脱敏逻辑。

通用核心层 `pi-*` 保持零业务依赖（`ADR-001`）。

### 2.2 触发、上下文与校验流程

```mermaid
flowchart TD
    T1["自动触发：首轮正常 AgentEnd"] --> G1{"无显式标题且非 fork 继承？"}
    G1 -- 否 --> SKIP["静默跳过"]
    G1 -- 是 --> CTX1["提取第 1 轮正文 + 脱敏"]

    T2["手动 AI 重命名：右键 / 批量右键 / Ctrl+P"] --> CTX2["提取近 4 轮正文 + 脱敏"]

    CTX1 --> LLM["调用 aux_llm（第 1 次）"]
    CTX2 --> LLM

    LLM -- 请求/凭据/超时失败 --> POP["居中弹窗告知失败原因"]
    LLM -- 返回文本 --> CHK["清洗 + 宽度权重校验（<= 24 单位）"]
    CHK -- 通过 --> GUARD{"写回前复核：存活且未被手改"}
    CHK -- 空串或超 24 单位 --> RETRY["带纠偏指令重试 1 次"]
    RETRY -- 请求失败或仍为空 --> POP
    RETRY -- 仍超 24 单位 --> TRUNC["截断至 <= 21 单位并补 ..."] --> GUARD
    RETRY -- 通过 --> GUARD

    GUARD -- 自动触发已被手改或删除 --> DROP["静默丢弃"]
    GUARD -- 允许落盘 --> SAVE["SessionPool::rename_session<br/>落盘 + 更新检索索引 + SSE sessions_changed"]
```

### 2.3 核心规则口径

| 项 | 规则 |
| --- | --- |
| 自动触发条件 | 会话首次出现正常完成（`Stop`）的 `AgentEnd` 且无显式标题时触发一次；若首轮报错或被中止则跳过，留待后续首次正常回复补触发 |
| 上下文截取与降噪 | 自动触发取第 1 轮正文；手动 `AI 重命名` 取当前分支近 4 轮正文。仅保留用户纯文本与助手纯文本回复，剔除 `thinking`、`toolCall`、`toolResult`、`bashExecution`、`cst-runbook-exec` 与隐藏环境快照。若用户无文字（如纯截图）且助手正文不足 `10` 字，仅追加本轮调用过的工具名清单（不含参数与输出） |
| 长度引导与校验 | 权重按 `CJK 与全角字符 = 2`、`其余 ASCII / 西文 / 数字 / 空格 = 1` 计算。提示词引导上限 `20` 单位（至多 `10` 个中文字或 `20` 个西文字母，按比例折算）；代码清洗首尾引号、包裹符与前缀后强校验 `<= 24` 单位 |
| 单次重试与截断兜底 | 首次校验为空或超 `24` 单位时带纠偏指令最多重试 `1` 次。重试后若仍超 `24` 单位，去除尾空格并在合法字符边界截断至 `<= 21` 单位后追加 `...`（总权重 `<= 24`）直接落盘；仅模型调用失败或重试后仍为空时弹窗报错并保留原标题 |
| 并发竞态保护 | 自动命名在途期间若用户手动改名，迟到的自动结果静默丢弃；手动 `AI 重命名` 完成后直接覆盖当前标题 |
| 失败弹窗与批量并发 | 运行失败以居中毛玻璃提示弹窗（`00C > K3x72`，含 `DESIGN.md` 标准中文报错句式与「知道了」按钮）告知。管理态批量 `AI 重命名` 限并发 `3` 执行并逐条刷新，结束后将全部失败合并为单个汇总弹窗 |

---

## 3. 接口与设置契约

| 层级 | 定义 |
| --- | --- |
| 共享设置接口 | `GET / PATCH /api/settings/auto-naming`（落盘 `data/config/auto-naming.json`，三端共享），字段 `model: null \| { provider: string, modelId: string }`（`null` 表示跟随全局默认模型）；保存后广播 `settings_changed`（`scope: "auto_naming"`） |
| HTTP 写接口 | `POST /api/sessions/:id/reset-title`，受 `AppActive` / `WebActive` 通道门禁保护，成功返回 `{ id, name }`，失败返回标准结构化错误 |
| 全局 SSE | `state` 通道新增 `title_generation_failed`（`{ sessionId, title, reason, automatic }`），驱动活动端弹出失败提示弹窗；命中 CSTOA 扣点时同步发 `quota_changed` |

---

## 4. 实施阶段

1. **后端与客户端（`cst-server`、`cst-client`）**：抽离 `aux_llm.rs`；实现 `auto_title.rs`、通用设置字段、`POST /api/sessions/:id/reset-title` 与失败事件推送；补齐权重校验、重试、截断加 `...`、降噪与并发屏障单测。
2. **双端 UI 对齐与接入（`cst-desktop`、`src/web/frontend`）**：按第 1 节对齐侧栏与全部会话管理态（删侧栏多余 `删除`、删全部会话顶栏钮、常驻 `32px` 栏与 `完成` 按钮、补齐管理态右键菜单）；接入设置页文案与「自动命名模型」、单选/批量 `AI 重命名`、`Ctrl+P` 命令与失败弹窗。
3. **验证与 1:1 实渲**：补齐自动化回归测试并按 [TESTING.md](../../TESTING.md#23-ui-11-视觉与-cua-验收) 完成双端深浅双态实渲核对。
