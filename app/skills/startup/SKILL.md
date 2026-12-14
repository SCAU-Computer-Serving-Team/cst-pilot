---
name: startup
description: startup 开机自启盘点：注册表 Run/RunOnce、启动文件夹、自动启动服务与非内置计划任务。Use when 排查开机慢、后台常驻、弹窗驻留或定时唤醒。
---

# startup

只读自启盘点工具（入参 `{}`，返回 `{ "startup": { ... }, "elapsedMs": N }`），超时上限 30 秒。

| 字段 | 内容与边界 |
|---|---|
| `regItems[]` | HKLM/HKCU `Run`、`RunOnce` 与 `Wow6432Node\Run`；`disabled` 为 `true`/`false`/`null` 三态（`RunOnce` 固定 `null`），启用不代表一定启动成功 |
| `startupFolders[]` | 当前用户（`user`）与全用户（`allUsers`）启动文件夹直接文件名，不展开快捷方式目标 |
| `services[]` | 自动启动服务（`Running` 排前，`path` 超 140 字截断附 `…`）；`System32` 路径不能单独证明归属，截断或 `null` 不可直接拼修复命令 |
| `scheduledTasks[]` | 列出 `\Microsoft\Windows` 树之外可读的计划任务，含隐藏任务。`action` 只摘要首个可读的可执行动作，超 140 字截断。系统任务按目录略过，计数见 `windowsBuiltinTasksSkipped` |
| `degraded` / `collectionErrors` | 采集失败或回退时核对 `collectionErrors`，空数组不能证明没有自启项。WMI 事件订阅未采集 |
