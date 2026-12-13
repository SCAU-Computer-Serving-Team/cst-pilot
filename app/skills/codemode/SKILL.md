---
name: codemode
description: codemode 只读 QuickJS 沙箱。Use when 并发调用 2+ 只读或联网工具、筛选大日志、跨步复用结果或汇总本机图片。
---

# codemode

在隔离 QuickJS 沙箱内用原始 ES2023 异步脚本（不包 Markdown 围栏）一次编排多路采集与统计。

## 编写规范与完成判据

1. **脚本结构**：
   - 首行可选配置：`// @options: {"timeout_ms": 90000, "max_output_tokens": 6000}`（须放第 1 行且保留冒号；默认 `timeout_ms` 为 `90000`，上限 `120000`）。
   - 首个普通单行注释：写简短中文卡片标题。
   - 用 `Promise.allSettled` 并发调用 `tools.*` 隔离单路失败；在 JS 内存筛除噪声，只 `return` 结构化结论。
2. **完成判据**：正文不含大段原始日志，子调用报错与 `degraded`/`notice`/`coverageTruncated`/`channelCoverage` 已保留传出，未拿 `outputTruncated: true` 片段下结论。

## 边界与防踩坑

| 项目 | 说明 |
|---|---|
| 可用子工具 | `read`（文本上限放宽至 `2 MiB / 20,000 行`）、`ls`、`fffind`、`ffgrep`、`disk`、`sys`、`startup`、`eventlog`、`driver`、`pwsh`、`web_search`、`web_fetch`、`get_search_content`；禁止 `runbook`、`bitlocker`、`codemode` |
| 字段解包 | `await tools.<name>(args)` 自动解包 JSON。`eventlog`、`sys`、`driver`、`startup` 数据包在 `<scope>` 键下（如 `ev.recent.events`、`pr.proc.byMem`）；字段缺失先看 `await describeTool(name)` 或打印 `Object.keys(r)`，不直接断定工具返回空壳 |
| 禁用能力 | 无 `import`/`export`、`setTimeout`、`fetch`、`fs`、`Buffer`、`process`；禁止写死循环或借子工具延时 |
| 图片与状态 | `image(img)` 接受 `tools.read` 图片对象或 Base64 Data URI（不支持 HTTP 链接）。`store`/`load` 按分支隔离并在成功退出时落盘，异常或超时不保存 |
| 资源硬上限 | 全局并发 2 槽位（排队 30s）；单脚本最多 64 次子调用（8 路并发）；`read` 累计 `16 MiB`、图片 `<= 8` 张 / `12 MiB`；可见输出受 `max_output_tokens` 与 `50 KiB` 约束 |
