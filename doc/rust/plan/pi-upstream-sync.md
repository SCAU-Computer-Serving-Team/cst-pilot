# 上游 Pi 核心同步计划

本计划梳理 `earendil-works/pi` 自 `v1.5.0` 至 `v1.11.0`（含 `main` 至 `ad57f345a4`）的同步范围，分 3 个阶段将高价值核心修复与扩展能力合入 `cst-pilot` 的 Rust Pi 核心层。模型目录与 Google 兼容字段已于提交 `35e11fc4` 完成。

---

## 一、范围与边界

| 类别 | 包含内容 | 处置 |
| --- | --- | --- |
| 协议容错与缓存修复 | `pi-ai` 上下文预算、溢出判定、重试正则、Claude 5.6 严格工具回退、Google 签名与拦截、OpenAI Compat 推理细节、OpenAI Responses/Codex 缓存保持与 `check_auth` 竞态 | 阶段 1 实施 |
| 沙箱、代理与会话增强 | `codemode` 沙箱容错与禁用 API 提示、`pi-agent` 隐藏工具直调纠错、`pi-session` 并发入队、`/tree` 分支摘要修正、外部用量记账与 `ModelRuntime::dispose` | 阶段 2 实施 |
| 协议与配置扩展 | Anthropic Message Threads 服务端续传、`claudeCodeToolNames` 开关、模型 `rank`/`label`、`Provider::default_model_id` 与 `models.json` 分类器声明 | 阶段 3 实施 |
| MCP 与隐藏工具发现 | 无状态 MCP `2026-07-28` 协议、`pendingNamespaces`、Windows 进程树清理、`api()` 命名空间发现与紧凑 `codemode` 系统提示段 | 暂缓，日后引入 MCP 时处理 |
| 系统提示词分叉项 | 上游英文提示段、`<model>` 节、省略纯文本工具 `codemode` 尾注、TUI 四项通知开关 | 不纳入（见第二节评估） |
| 上游独立生态与非标协议 | 图片生成链路、Google AI Ultra、Radius、Bedrock、Azure、Mistral、`llama.cpp`、OSC 7577、`pi-durable`、`pi-chord`、`pi-env`、`apps/roam` | 不纳入 |

---

## 二、系统提示词分叉评估

`cst-pilot` 按 [ADR-047](../../ADR.md) 与 [ADR-055](../../ADR.md) 直接将纯中文 [AGENTS.md](../../../app/prompts/AGENTS.md) 注入 `preamble`，跳过上游英文 `tools`/`rules`/`docs` 段落，仅复用 `pi-session` 拼装 `<skills>` 与 `<cwd>`。对照源码核查后，上游涉及系统提示词的 4 项改动评估如下：

| 上游改动 | `cst-pilot` 源码核实 | 评估结论 |
| --- | --- | --- |
| 紧凑 `codemode` 系统提示段 + `api()` | [crates/cst-kit/src/codemode/mod.rs](../../../crates/cst-kit/src/codemode/mod.rs) 自带精简中文描述，13 个可嵌套只读工具全部直出，无大量隐藏命名空间 | 暂缓，随 MCP 引入再按中文体系设计 |
| 省略纯文本工具 `codemode` 尾注 | 核查全部 13 个 `ALLOWED_NESTED_TOOLS`（含 `fffind`、`ffgrep`、`read`、`pwsh` 及全部诊断与联网工具），13 个全部声明了结构化 `output_schema` | 零收益（0 Token 节省），保持 [prepare_codemode_loadout](../../../crates/cst-kit/src/codemode/mod.rs) 现状 |
| `codemode` 工具描述禁用 Node API | 当前中文描述仅写「无原生文件系统、网络与定时器」，未点名 `process`/`require`/`fs`/`fetch` | 采纳，直接补充到中文描述中即可，不改 [AGENTS.md](../../../app/prompts/AGENTS.md) |
| 系统提示词 `<model>` 节（`#12969`） | 上游用英文 `You are powered by the model ...` 防止 Qwen4 35B A3B 近半轮次跳过推理。本项目主力模型不依赖该段，引入英文与纯中文主提示词及人设冲突 | 不纳入，跳过 |

另外，上游 `v1.6.1` 的四项终端文本通知开关（`notices.cacheMisses`/`cacheWarming`/`compactionCosts`/`reasoningDrops`）在 `cst-pilot` 无消费端（缓存命中率已由 [ADR-057](../../ADR.md) 的 `ContextMonitor` 实时呈现），同步剔除。

---

## 三、阶段 1：`pi-ai` 协议容错、重试与缓存修复

本阶段聚焦低风险后端修复，直接消除误压缩、断流不重试、签名回放报错与提示词缓存失效问题。

| 编号 | 改动项 | 目标文件 | 核心实现要点 |
| --- | --- | --- | --- |
| `S1-1` | 上下文输出预算安全余量 | `crates/pi-ai/src/api.rs` | `clamp_max_tokens_to_context` 改为预留输入估算值 15% 余量，接近满窗时最大输出封顶 32,768，避免 OpenRouter 等异构分词网关报 400 触发误压缩。 |
| `S1-2` | 溢出判定边界修正 | `crates/pi-ai/src/overflow.rs` | 为 `request_too_large` 增加词边界以排除 `plugin_request_too_large` 等复合码。新增 OpenCode Go `decoded body exceeds 50331648 bytes` 请求体超限匹配。 |
| `S1-3` | 自动重试分类器补全 | `crates/pi-ai/src/retry.rs` | 补充 `schema_enforcement_failed`、`MALFORMED_RESPONSE`、Cloudflare `525` 与常见断流、限流及 socket 错误正则。 |
| `S1-4` | Claude 5.6 严格工具回退 | `crates/pi-ai/src/api/anthropic_messages.rs` | 新增 `strict_tool_rejections` 会话级状态与清理钩子。遇到非 JSON Schema 关键字 400 拒绝或 `schema_enforcement_failed` 停止原因时，自动降级 `strict: "prefer"` 工具并重试。 |
| `S1-5` | Google 签名、拦截与严格工具 | `crates/pi-ai/src/api/google_generative_ai.rs` | `is_valid_base64_signature` 放行 URL-safe Base64（`-` 与 `_`）。解析 `promptFeedback` 拦截原因与安全评级直接报错，按 `compat.supports_strict_mode` 输出 `VALIDATED` 函数调用模式。 |
| `S1-6` | OpenAI Compat 推理与结束码 | `crates/pi-ai/src/api/openai_completions.rs` | `append_openai_reasoning_detail` 按 `index` 区分相邻块并保留纯签名分片。支持解析与回放 Copilot `reasoning_opaque`，记录 OpenRouter `native_finish_reason` 并将空 `stop.MALFORMED_RESPONSE` 转为可重试错误。 |
| `S1-7` | OpenAI Responses / Codex 缓存 | `crates/pi-ai/src/api/openai_responses.rs` | 非 Codex 亲和头 `session_id` 改为 `session-id`。Codex GPT-6.2 系统提示词改为首条 `developer` 输入项并省略顶层 `instructions`，思考档位切换走 `configuration_update`，回放工具调用补齐 `status: "completed"` 并记录 `openai_input_transformations` 诊断。 |
| `S1-8` | 认证检查竞态与响应钩子 | `crates/pi-ai/src/models.rs`、`crates/pi-ai/src/api.rs` | `Models::check_auth` 复用单次读取结果，禁止触发过期 OAuth 令牌刷新。`invoke_on_response` 覆盖 HTTP 4xx/5xx 与每次重试尝试。 |

---

## 四、阶段 2：沙箱、代理与会话增强

| 编号 | 改动项 | 目标文件 | 核心实现要点 |
| --- | --- | --- | --- |
| `S2-1` | `codemode` 沙箱容错与宽松调用 | `crates/pi-runtime/src/codemode/prelude.rs`、`crates/pi-runtime/src/codemode/declarations.rs`、`crates/pi-runtime/src/codemode/sandbox.rs`、`crates/cst-kit/src/codemode/mod.rs` | `tools` 代理支持大小写与标点宽松匹配（如 `tools.Pwsh` 命中 `tools.pwsh`）。修复脚本内 `const tools`/`const console` 遮蔽报错与全局遮蔽提示，`console.*` 正常输出 `NaN`/`Infinity`，畸形本地 `$ref` 百分号转义降级为 `unknown`。中文描述补充无 `process`/`require`/`fs`/`fetch` 提示。 |
| `S2-2` | 隐藏工具直调纠错 | `crates/pi-agent/src/agent_loop.rs`、`crates/pi-runtime/src/extensions/codemode.rs` | `AgentLoopConfig` 新增可选 `missing_tool_error` 回调。模型直接调用仅限 `codemode` 访问的工具时，返回明确的 `await tools.<name>(args)` 引导报错。 |
| `S2-3` | 并发 `prompt()` 与 `/tree` 摘要修正 | `crates/pi-session/src/agent_session/prompt.rs`、`crates/pi-session/src/tree.rs` | 空闲会话同一事件循环内并发收到两次 `prompt()` 时，第二次按 `streaming_behavior` 自动排队。`/tree` 选中用户消息切分支时将撤回的该条用户消息纳入分支摘要。 |
| `S2-4` | 外部用量记账与运行时释放 | `crates/pi-session/src/usage_totals.rs`、`crates/pi-runtime/src/model_runtime.rs` | 补充 `append_usage` 记录辅助模型调用（如语音云端整理）的 Token 与费用。新增 `ModelRuntime::dispose()`，切会话或退出时等待在途凭据写盘完成。 |

---

## 五、阶段 3：`pi-ai` 与 `pi-runtime` 协议及配置扩展

| 编号 | 改动项 | 目标文件 | 核心实现要点 |
| --- | --- | --- | --- |
| `S3-1` | Anthropic Message Threads 服务端续传 | `crates/pi-ai/src/api/anthropic_messages.rs`、`crates/pi-ai/src/types.rs`、`crates/pi-runtime/src/cache_warmer.rs` | 对 `api.anthropic.com`（及 `compat.supports_message_threads = true`）启用 `message-threads-2026-08-12` Beta 增量发送，前文变更或服务端拒接时自动回退全量请求。新增 `StreamOptions.disable_continuation` 供缓存预热跳过续传状态，并接入会话资源清理。 |
| `S3-2` | Anthropic OAuth 工具名控制 | `crates/pi-ai/src/api/anthropic_messages.rs`、`crates/pi-ai/src/types.rs` | 新增可选 `claude_code_tool_names` 配置（默认兼容既有重命名），允许 Anthropic OAuth 请求按原始工具名发送。 |
| `S3-3` | 模型排序标签与服务商默认推荐 | `crates/pi-ai/src/types.rs`、`crates/pi-ai/src/models.rs`、`crates/pi-runtime/src/model_resolver.rs` | `Model` 补充可选 `rank` 与 `label` 字段以对齐上游元数据；`Provider` 补充可选 `default_model_id` 回调，供动态服务商（如 `cstoa`）在刷新目录时下发推荐默认模型。 |
| `S3-4` | `models.json` 分类器声明与覆写 | `crates/pi-runtime/src/model_config.rs` | 允许 `models.json` 声明 `"type": "classifier"` 自定义分类器条目与 `classifierModelOverrides`，并对协议不匹配的错误声明做显式拦截。 |

---

## 六、验证与收口清单

每个阶段完成后均需通过以下检查再合入：

1. **编译与全量测试**：运行 `pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 check --workspace --all-targets --locked` 与 `pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 test --workspace --locked`。
2. **协议与运行时契约测试**：补齐 Claude 5.6 严格工具回退、Anthropic Message Threads 增量与回退、Google URL-safe 签名与 `promptFeedback` 拦截、OpenAI Responses 缓存结构、`codemode` 宽松匹配与遮蔽修复以及并发 `prompt()` 入队单测。
3. **架构决策记录**：若阶段 2 或阶段 3 改变 `codemode`、会话用量记账或 Anthropic 服务端续传的跨模块契约，按 150 字上限补记至 [ADR.md](../../ADR.md)。
