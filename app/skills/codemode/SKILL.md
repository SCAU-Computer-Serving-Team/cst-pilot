---
name: codemode
description: 首选只读 QuickJS 脚本沙箱（codemode）。凡需并发调用多个只读或联网工具、过滤聚合大日志、执行数值统计、跨步复用中间结果或透传本机图片时优先使用；对 JS 沙箱限制、@options 语法或返回解包规则无把握时查阅。
---

# codemode

`codemode` 是现场排查的首选只读编排工具，在隔离的 QuickJS 异步沙箱内以单次调用完成多源采集、内存过滤、统计运算与图片透传。

## 执行步骤

1. **选型**：涉及 2 个及以上只读工具、大日志筛选、数值统计、跨步状态复用或读图汇总时，优先调用 `codemode`。单次简单查询可直接调目标只读工具；涉及修复命令管理或磁盘解锁时，退回顶层直调 `runbook` 或 `bitlocker`。
2. **编写脚本**：按以下结构传入原始 JS 异步函数体（`{ code }`），不包裹 Markdown 代码围栏：
   - 第 1 行（可选）：仅在需要覆盖默认超时或输出上限时写 `// @options: {"timeout_ms": 60000, "max_output_tokens": 8000}`。
   - 首个普通单行注释：写简短中文标题（如 `// 并发采集系统与近期错误日志`），作为界面卡片标题。
   - 采集与隔离：用 `Promise.allSettled` 或 `try/catch` 并发调用 `tools.*`，隔离单源报错。
   - 过滤后返回：在 JS 内存内筛除噪声，只 `return` 精简结构化结论。
3. **完成判据**：返回正文未混入整段原始日志，所有失败子调用及 `degraded`、`notice` 标记均已保留，未基于 `outputTruncated: true` 的截断片段下结论。

## JS 允许与禁止范围

| 类别 | 允许 | 禁止或不存在 |
|---|---|---|
| 语言特性 | ES2023 异步函数体、顶层 `await` 与 `return`、`JSON`、`RegExp`、`Map`、`Set`、`Math`、`Date`、`Promise` | `import`、`export`、Markdown 代码围栏、修改任何内置原型（已 `lockdown` 冻结） |
| 宿主全局函数 | `text()`、`image()`、`console.{log,info,warn,error,debug}`、`store()`、`load()`、`exit()`、`ALL_TOOLS`、`await searchTools(q)`、`await describeTool(name)` | `setTimeout`、`setInterval`、`fetch`、`fs`、`Buffer`、`process` |
| 子工具 `tools.*` | `read`、`ls`、`fffind`、`ffgrep`、`disk`、`sys`、`startup`、`eventlog`、`driver`、`web_search`、`web_fetch`、`get_search_content` | `runbook`、`bitlocker`、`codemode`（禁止递归调用） |

## 常见注意事项

1. **首行配置写法**：`// @options: { ... }` 须放在源码第 1 行并保留冒号；只支持 `timeout_ms`（`1000–120000`，默认 `30000`）和 `max_output_tokens`（`0–12000`，默认 `6000`）。写成 `timeoutMs`、`maxTokens` 或移至第 2 行都会报错。非管理员扫描 `C:\` 等大目录（`disk(usage)`、`ls(C:\)`、`fffind`）时，主动设置 `timeout_ms: 90000`。
2. **返回解包与字段核验**：`await tools.<name>(args)` 会自动把 JSON 文本解包为 JS 对象，非 JSON 文本原样返回字符串。注意 `eventlog`、`sys`、`driver`、`startup` 的数据统一包在 `<scope>` 键下（如 `ev.recent.events`、`ev.query.events`、`pr.proc.byMem`）；若提取结果为空，先打印 `Object.keys(r)` 核对结构，禁止直接断定沙箱子工具返回空壳。汇总结果时必须保留子工具返回的 `coverageTruncated`、`channelCoverage`、`degraded` 与 `notice`，避免丢弃环形日志覆盖或降级告警。
3. **异常隔离**：子工具出错会 reject Promise；`Promise.all` 遇到单个失败会中断整段脚本，多源采集优先用 `Promise.allSettled` 分别提取成功项与失败原因。
4. **时钟与挂起检测**：`Date.now()` 读取当前时间。沙箱没有定时器，不要用循环等待，也禁止调用其他子工具充当延时等待；没有待处理的子调用时，等待无法结算的 Promise 会报错。
5. **输出预算与裁剪**：正式结果用 `return` 或 `text()` 输出；`console.*` 会包裹进 `<console_output>` 并占用输出预算，只留必要调试行。模型可见文本受 `max_output_tokens` 与 `50 KiB` 双重约束，超出后头尾裁剪并标 `outputTruncated: true`。
6. **图片透传**：`const img = await tools.read({ path })` 返回 `{ type: "image", data, mimeType, path, bytes, ... }`，直接传给 `image(img)` 即可。`image()` 只接受该图片对象或 Base64 Data URI（PNG/JPEG/GIF/WebP），不支持 `http`/`https` 远端地址。
7. **跨脚本持久化（`store` / `load`）**：只存放小体积 JSON 摘要或 ID，调用 `store(key, undefined)` 删键。数据按会话分支隔离，在脚本成功退出（含调用 `exit()`）时脱敏落盘；脚本抛错或超时时本次写入自动丢弃。

## 常用子工具返回结构速查

| 子工具 | 核心返回路径 |
|---|---|
| `tools.sys` | `{ [scope]: { ... } }`（如 `overview.{cpuTotalPct,mem,machine,uptime}`、`proc.{byCpu,byMem}`、`io.{disks,byIo}`、`gpu.{byGpuPct,byDedicatedMB,adapters,nvidia}`、`sensor.{thermalZones,frequency}`） |
| `tools.disk` | `space[]`、`physicalDisks[].{DeviceId,FriendlyName,drives,isSystemDisk}`、`volumes[].{drive,totalGB,freeGB,physicalDiskIds,isSystemVolume}`、`smart[]`、`usage.{topDirs,topFiles,extAgg,staleFiles}` |
| `tools.ls` | `{ path, totalChildren, totalSize, method, entries[].{name,type,bytes,size,pct}, omitted? }` |
| `tools.driver` | `{ [scope]: ... }`（`core.{net[].{name,connId,connStatus,connStatusText,physical},display,drivers,services}`、`problem.devices[]`、`find.devices[]`、`external.{devices,removable}`） |
| `tools.startup` | `{ startup: { regItems[], startupFolders[], services[], notice } }` |
| `tools.eventlog` | `{ [scope]: { total, events[], counts[], firstTime, lastTime, coverageTruncated?, channelCoverage?, noMatch?, notice } }`、`detail.{found,logName,recordId,msg}` |
| `tools.read` | 文本 `{ path, kind:"text", content, offset, totalLines, truncated, nextOffset? }`；图片 `{ type:"image", data, mimeType, path, bytes }` |
| `tools.fffind` / `tools.ffgrep` | `fffind`: `{ root, matches[].{path,kind,sizeBytes,modified}, truncated, skipped }`；`ffgrep`: `{ root, matches[].{path,line,text,matched}, truncated, skippedLargeFiles? }` |
| `tools.web_search` | `{ provider, mode, responseId, queries[].{query, ok, resultCount, results[].{title,url,snippet,excerpt}, preview?, synthesis?} }` |
| `tools.web_fetch` | `{ provider, fetchMode, responseId, urls[].{url, ok, title?, content, totalCharacters?, truncated?, error?} }` |
| `tools.get_search_content` | `{ responseId, mode, content, totalCharacters, offset, returnedCharacters, truncated, nextOffset? }` |

## 资源上限

| 项目 | 上限 | 超限行为 |
|---|---|---|
| 全局并发脚本槽位 | `2` 个（排队上限 `30s`） | 返回 `timeout` 错误 |
| 单脚本子工具调用 | 最多 `64` 次，同时运行 `8` 路；工具查询另计，最多 `64` 次 | 调用次数超限时拒绝新调用，并发超限时排队 |
| `tools.read` 文本读取 | 单文件放宽至 `2 MiB / 20,000 行`；单脚本累计 `16 MiB` | 超出累计上限拒绝后续读取 |
| QuickJS 引擎预算 | 内存 `256 MiB`、栈 `512 KiB`、单步中断 `200,000` 次 | 中止执行并报错 |
| 图片与状态预算 | 图片 `<= 8` 张且累计 Base64 `<= 12 MiB`；`store` 单值 `<= 256 KiB` 字符、总计 `<= 1 MiB` 字符 | 抛错并拒绝落盘 |
