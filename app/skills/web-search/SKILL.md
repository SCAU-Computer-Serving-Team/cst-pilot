---
name: web-search
description: web-search 联网检索与正文读取：web_search 搜索、web_fetch 抓正文、get_search_content 续读缓存。Use when 核对错误码、官方修复步骤、驱动/硬件规格或命令参数语义。
---

# 联网检索（web_search / web_fetch / get_search_content）

## 流程与失败止损

1. 用 `web_search` 搜 1–3 个具体关键词（错误码、硬件 ID、命令开关），需要官方文档优先传 `includeDomains`（如 `learn.microsoft.com`）。
2. 摘要不够用时，用 `web_fetch` 抓 1–5 个高相关公开链接正文；超长正文用 `get_search_content` 传 `responseId` 分段或 `findText` 定位续读。
3. **完成判据**：关键结论附可打开来源并核实 URL 域名与日期（部分免费通道会忽略 `includeDomains`）。
4. **失败止损**：遇到 HTTP 402/429 或通道失败，最多切一次备用提供方；仍失败即停手向队员说明，**严禁**用 `web_fetch` 抓搜索引擎结果页（Bing/DuckDuckGo/Google/百度/搜狗/SearX 等）或空转延时。

## 通道差异与缓存边界

- **搜索通道差异**：Exa 免费回退会忽略域名、日期与深度参数，结果可能缺 `url`；DeepSeek 查询词加过滤算子合计限 128 字符，超限会省略算子并在 `notice` 说明。
- **`web_fetch` 模式**：`auto` 在所选通道可用时走云端抓取，否则直连（`provider: "direct"`，云端失败不自动改直连）。直连与云端都拦截私网和回环地址；直连另外拒绝二进制媒体类型。单条缓存限 2 MiB，`totalCharacters` 若未覆盖页面尾部可换 `direct` 单独重抓。
- **`get_search_content` 缓存**：仅读当前会话最近 32 条 / 8 MiB / 30 分钟内的缓存，失效则重搜。
- **超时与降级**：常规请求超时 30s（`deep` 60s），部分失败置 `degraded: true` 但保留成功项；全部失败返回 `isError: true`。
