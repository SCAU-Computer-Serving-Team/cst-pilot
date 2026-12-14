---
name: eventlog
description: eventlog Windows 事件日志场景查询与原文读取。Use when 排查异常重启、蓝屏、应用闪退、服务启动失败或磁盘告警。
---

# eventlog

只读 Windows 事件日志工具（`{ "<scope>": { ... }, "elapsedMs": N }`），超时上限 30 秒，默认 `hours: 24`（1–720）、`top: 100`（1–100）。参数定义见工具 Schema，本手册聚焦预设口径、截断判读与报错恢复。

## 场景口径与过滤陷阱

| `scope` | 通道与筛选逻辑 | 防误判要点 |
|---|---|---|
| `recent` | `System` + `Application`（默认 `level: "warn"`，含 Critical/Error/Warning） | 单通道失败不抛错，返回另一通道并置 `degraded: true`。高刷事件可能冲刷历史 |
| `boot` | `System`：`12,13,6005,6006,6009,41,6008,1001,1074,19,7045` 或 `WHEA-Logger`（`kind: "unexpected"` 仅 `41,6008`，`"bluescreen"` 仅 `1001`/WHEA） | `7045` 为新装服务，`19` 可能是更新或硬件告警，须核对 `provider` 与 `msg` |
| `crash` | `Application`：Error `1000`/`.NET 1026`，以及 `WER/1001`、`Hang/1002` 与 `SideBySide/33,35` | `app` 按渲染正文子串过滤，消息渲染失败记录会被跳过并计入 `unreadable`。注意剔除无关 WER 噪音 |
| `service` | `System`：`Service Control Manager` 离散 18 个失败 ID（7000–7043 区间内特定失败项） | `name` 按渲染正文子串过滤，渲染失败同样计入 `unreadable` |
| `disk` | `System`：ID `7,11,50,51,55,98,129,140,153,157` | 核对盘符与控制器告警，疑似掉盘联查 `disk(health)` 与 `sys(io)` |
| `security` | `Security`：4624/4625/4740（需管理员权限） | 普通权限返回 `admin: false` 与 `degraded: true`，不可把空列表判为无异常 |
| `query` | 自定义通道（默认 `System`）与 `ids`/`provider`/`level`/`msg` | 默认读取全级别（含大量 Information），务必附过滤条件，否则易触发 10 万条截断或超时 |
| `detail` | 必传 `logName`，再从 `recordId` 与 `id` 二选一（原文上限 20,000 字） | 传 `id` 仅返回通道内**最新一条**匹配记录。属性渲染失败返回 `found: false` 与 `degraded: true` |

`provider` 对除 `detail` 外的所有 `scope` 均生效，采用不区分大小写的正则表达式（1–128 字节），传入未转义元字符（如 `(`）会报错。

## 截断与完整性判读

| 字段信号 | 含义与防误判规则 |
|---|---|
| `coverageTruncated: true` | 通道现存最早事件晚于请求起点（如高频 WHEA 刷屏顶掉旧记录），同时置 `degraded: true` 并附 `channelCoverage[]`。此时空结果或短跨度仅说明旧记录已被覆写，**严禁**断言「过去几天无异常」或「故障刚突发」 |
| `noMatch: true` | 仅在无报错、无不可读、未截断且留存覆盖完整窗口，`total === 0` 时成立 |
| `countsTruncated: true` | 仅收录最先遇到的 100 组 `(provider, id)`，不代表已收齐最高频项，需缩小 `hours` 重查 |
| `scanTruncated: true` / 预览截断 | 单通道扫满 `100,000` 条即停（仅覆盖最新 10 万条）。列表 `msg` 截断为 200 字，`events[].time` 为本机时区 RFC3339。出现 `msgTruncated` 或 `outputTruncated` 时不可声称已读完整原文 |

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `logName 通道名无效` | 通道名超 100 字节、非字母数字开头或含非法字符 | 核对完整通道名（如 `System`、`Microsoft-Windows-WLAN-AutoConfig/Operational`） |
| `provider 正则无效或过于复杂` | `provider` 含未转义正则符号或超过大小上限 | 转义特殊符号或改用更短的关键字 |
| `query.ids 最多接受 16 个事件 ID` | 单次 `ids` 超过 16 项 | 拆分为两次查询或改用预设 `scope` |
| `目标事件通道采集全部失败` / 30s 超时 | 通道不存在、缺少管理员权限（如 `Security`）或宽泛查询量过大 | 核对通道名与权限，缩小 `hours` 或加 `level`/`ids` 后重试 |
