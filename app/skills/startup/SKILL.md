---
name: startup
description: startup 开机自启盘点：注册表 Run 键、启动文件夹、自动启动服务与非内置计划任务。Use when 排查开机慢、后台常驻或弹窗驻留。
---

# startup

只读开机自启盘点工具（入参 `{}`，返回 `{ "startup": { ... }, "elapsedMs": N }`），超时上限 30 秒。原生 SCM 服务查询失败但回退 WMI 成功时，结果会同时返回完整 `services[]` 与 `degraded: true` + `collectionErrors`。

## 覆盖范围与防误判口径

| 集合字段 | 采样范围与防误判要点 |
|---|---|
| `regItems[]` | 仅采集 5 个 Run 键（HKLM/HKCU `Run`/`RunOnce` 与 `HKLM\...\Wow6432Node\Run`，不含 `Policies\Explorer\Run`、`Winlogon` 与 WMI 事件订阅），且仅包含字符串值（非字符串值跳过并记 `collectionErrors`）。`disabled` 为三态（`RunOnce` 固定 `null`），启用不代表一定启动成功 |
| `startupFolders[]` | 每项为 `{ name, disabled }` 对象，仅枚举当前用户与全用户启动文件夹中的普通文件，忽略子目录，不展开快捷方式目标 |
| `services[]` | 仅含自动启动服务（`Auto`，不含手动或触发启动），`Running` 排前。`path` 超 140 字截断附 `…`。`System32` 路径不能单独证明归属，截断或 `null` 不可直接拼修复命令 |
| `scheduledTasks[]` | 列出 `\Microsoft\Windows` 树之外可读的计划任务（含隐藏任务，系统内置任务计入 `windowsBuiltinTasksSkipped`）。`action` 仅摘要首个 `TASK_ACTION_EXEC` 可执行动作（COM 处理器任务 `action` 为 `null`，任务本身仍可执行），超 140 字截断前已脱敏，脱敏结果不可直接拼执行命令 |

## 报错与降级处置

1. 出现 `degraded: true` 或 `collectionErrors` 时，核对具体失败的根键（`HKLM`/`HKCU`）、服务或任务目录，严禁把空数组当成无自启项。
2. 需核查 `Winlogon`、`Policies\Explorer\Run`、完整服务路径或遇 SCM 分页超限时，结合只读 `pwsh` 补充查询。
