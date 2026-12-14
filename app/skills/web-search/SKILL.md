---
name: web-search
description: web-search 联网检索、网页正文抓取与会话缓存续读（web_search / web_fetch / get_search_content）。Use when 核对错误码、官方修复步骤、驱动/硬件规格或命令参数语义。
---

# web-search（web_search / web_fetch / get_search_content）

## 检索流程与止损规则

1. **搜索（`web_search`）**：搜 1–3 个具体关键词（`query` 会插入 `queries[0]`，两者合计最多 3 条），查官方文档优先传 `includeDomains`（如 `learn.microsoft.com`）。
2. **抓正文与续读（`web_fetch` + `get_search_content`）**：摘要不足时抓 1–5 个高相关公开链接（`url` 插入 `urls[0]`，合计最多 5 条）。超长正文用 `get_search_content` 传 `responseId` 分段或 `findText` 定位，关键结论核实域名与日期后附可打开链接。
3. **故障转移与止损**：**省略 `provider` 时，`web_search` 已在内部按 `providerOrder` 自动故障转移。** 此时返回错误说明所有启用提供方均失败，直接停手告知队员。仅在显式传了 `provider` 时才手动切一次备用源。`web_fetch` 失败不自动切通道或降直连，云端失败可改传 `mode: "direct"`。**严禁**用 `web_fetch` 抓搜索引擎结果页或空转重试。

## 通道差异与缓存边界

| 环节 | 真实运行边界 |
|---|---|
| Exa 免费 MCP 回退 | 会忽略 `includeDomains`/`excludeDomains`/`afterDate`/`beforeDate`/`contentMode` 与 `mode: "deep"`，结果可能缺 `url` 且不附 `notice`，交付前须自行核实来源域名与日期 |
| DeepSeek 搜索 | 主词加过滤算子合计限 128 字符，超限省略算子并在 `notice` 说明。`mode: "deep"` 时 `numResults` 自动夹在 `10–50`。`languages`/`oriQuestion` 仅 DeepSeek 生效，`additionalQueries` 仅 Exa 付费 `deep` 生效 |
| `web_fetch` 截断与渲染 | `direct` 与 DeepSeek 返回 `truncated: true` 时，完整正文（单次全 URL 合并缓存上限 `2 MiB`）**已存入缓存**，直接用 `get_search_content` 续读即可。仅 `provider: "exa"` 在服务端按 `maxCharacters` 截断，需调大 `maxCharacters`（最高 `100,000`）或切 `mode: "direct"` 重抓。`direct` 无 JS 渲染能力且拒绝二进制媒体，SPA 页面常返回空正文，改用 `mode: "provider"` |
| `get_search_content` 缓存 | 与 `web_search`/`web_fetch` 共享纯进程内存 LRU 缓存（`32 条 / 8 MiB / 30 分钟`，重启失效）。`limit` 静默封顶 `6,000` 字符。`findText` 与 `offset`/`limit` 互斥，采用**大小写敏感精确子串**匹配，最多返回 20 处上下文窗口 |

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `离线模式` / `已在配置中关闭` | 启动了离线开关或在设置中关闭联网 | 停止联网，改为基于本地证据分析并如实告知队员 |
| `HTTP 401/403`、`402`、`429` | 密钥无效、额度不足或触发限流 | 显式指定了 `provider` 时可切一次备用源，否则直接停手向队员说明 |
| `网页正文为空` | 直连遇到需 JS 渲染的动态页面 | 改用 `mode: "provider"` 重抓一次，仍为空则换其他公开页面 |
| `网络正文超过 2 MiB` / `不支持的二进制或媒体类型` | 目标页面过大或指向 PDF、压缩包与图片 | 改用 `mode: "provider"` 获取清洗摘要，或换官方纯网页链接 |
| `网络策略禁止访问本机或内网地址`（含 TUN 提示） | 触发 SSRF 防护，或本机开启 TUN 代理导致域名解析落入 `198.18.0.0/15` | 严禁尝试内网地址。命中 TUN 网段时提示队员在「设置 → 工具配置」开启「放行 TUN 代理网段」 |
| `检索内容不存在或已过期` | 超出 `32 条 / 8 MiB / 30 分钟` 内存缓存或应用已重启 | 重新执行一次 `web_search` 或 `web_fetch` |
