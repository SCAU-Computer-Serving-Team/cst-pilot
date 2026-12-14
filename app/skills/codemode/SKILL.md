---
name: codemode
description: codemode 只读 QuickJS 异步脚本编排沙箱。Use when 并发调用 2 个及以上只读/联网工具、筛选大日志、跨步复用结果或汇总本机图片。
---

# codemode

在隔离 QuickJS 沙箱内用原始 ES2023 异步脚本（不包 Markdown 围栏）编排多路采集与内存筛选。可用工具列表与全局辅助见工具 Schema，本手册聚焦结构解包、防踩坑与报错恢复。

## 一次写对的 5 条规则

1. **脚本头与输出组织**：首行可选配置 `// @options: {"timeout_ms": 90000, "max_output_tokens": 6000}`（须放第 1 行且保留冒号，`timeout_ms` 上限 `120000`、`max_output_tokens` 上限 `12000`），首个普通单行注释写简短中文卡片标题。多次 `text()`（含顶层 `return`）按分节拼接，`console.log` 汇总在 `<console_output>`。调用 `exit()` 会立即终止并落盘 `store` 与已产出内容，但不再触发 `return`。
2. **返回结构解包**：`await tools.<name>(args)` 自动解包 JSON。`eventlog`、`sys`、`driver`、`startup` 与 **`disk(scope="usage")`** 的数据均包在 `<scope>` 键下（`disk` 其余 scope 在顶层）。此外 `pwsh` 合法 JSON 解包在 `res.data`，`read` 文本在 `res.content`，`web_fetch` 在 `res.urls[]`。字段不确定时先调 `await describeTool(name)` 或打印 `Object.keys(r)`，不直接断定空壳。
3. **并发容错与降级透传**：子工具返回 `is_error: true` 在 JS 侧会直接 reject（抛 Error），未捕获会中断整段脚本，并发采集务必用 `Promise.allSettled`。汇总结果时手动保留 `degraded`/`notice`/`coverageTruncated`/`channelCoverage`，宿主自动提取 `[子工具系统提醒]` 仅扫描顶层与下一层对象，更深嵌套不会自动补提醒。
4. **硬预算与 `store` 管理**：全局 2 槽位（排队 30s），单脚本 `tools.*` 最多 64 次调用（8 路并发，单次参数 JSON 上限 `262,144` 字符），`searchTools`/`describeTool` 另计 64 次。`tools.read` 单次放宽至 `2 MiB / 20,000 行`，累计上限 `16 MiB`（同时计入文本与图片原始字节），`image()` 最多 8 张 / `12 MiB` Base64。`store` 单键 `256 KiB` 字符、总库 `1 MiB` 字符，成功退出才落盘，传 `store(key, undefined)` 删除旧键释放空间。
5. **串行工具与循环预算**：`tools.pwsh` 底层串行，同类 PowerShell 查询合并为 1 次调用返回组合哈希表。QuickJS 同步指令上限 `200,000` 步、堆 `256 MiB`，大文本先由 `tools.ffgrep` 过滤，不在 JS 内做超大数组嵌套循环。

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `脚本同步指令步数超过沙箱上限` | 死循环或对大数组做密集同步循环，耗尽 `200,000` 步预算 | 改用 `tools.ffgrep`、分页参数或缩小集合后再处理 |
| `Execution timed out` / `等待槽位超时` | 超过 `timeout_ms`（默认 90s）或 2 个并发槽位满 | 首行 `@options` 最高将 `timeout_ms` 提至 `120000`，或拆开耗时子调用 |
| `累计 tools.read 超过 16 MiB` / `超过上限（最多 64 次）` | 循环内反复读大文件或逐项调用过多子工具 | 改用 `tools.ffgrep` 定点检索，或合并同类 `tools.pwsh` 查询 |
| `promise that can never settle` | `await` 了永远不会 resolve 的自定义 Promise（沙箱无定时器） | 只 `await` `tools.*` 调用或已知会 settled 的 Promise |
| 子工具 reject 导致脚本中断 | 某路子调用报错（如文件不存在、离线或 `pwsh` 拦截）且未 `try/catch` | 改用 `Promise.allSettled`，在返回结果中带出失败子项原因 |
