---
name: sys
description: sys 实时系统状态：overview 整机负载、proc 进程排行、gpu 显卡显存、io 磁盘读写、sensor 热区频率、ports 端口监听。Use when 排查卡顿、内存占用、温度降频、端口占用或进程行为。
---

# sys

只读实时系统检查工具（`{ "<scope>": { ... }, "elapsedMs": N }`），超时上限 30 秒，部分失败在 `[scope]` 内置 `degraded: true`。

## 场景与参数

`scope`：`overview`（默认）、`proc`、`gpu`、`io`、`sensor`、`ports`；`top` 默认 `10`（`ports` 默认 `50`），上限 `50`；`ports` 参数仅 `scope: "ports"` 有效，可传目标端口号数组精准过滤。

| `scope` | 核心字段与防误判口径 |
|---|---|
| `overview` | `cpuTotalPct`、`mem`（MiB）、`pagefile[]`、`pool.{nonpagedMB,pagedMB}`、`machine.{vendor,model,cpu,bios,biosDate}`、`uptime.{bootTime,totalHours}`。单次 `nonpagedMB` 偏高不单独定性驱动泄漏 |
| `proc` | 约 1.2s 双采差分：`byCpu[]` / `byMem[]` 含 `name`、`pid`、`wsMB`、`cpuPct`、`path`（无权限为 `null`）；瞬间突发会低估，窗口内新建/退出进程不入榜 |
| `gpu` | `byGpuPct[]`（跨适配器最繁忙单引擎，不累加）、`byDedicatedMB[]`、`adapters[]`（USB 也可能是外接显示设备）、`nvidia[]`（无 `nvidia-smi` 为 `null`）；`engineSamples` 不是负载进程数 |
| `io` | `disks[]`（`queueLen`/`busyPct`/`readKBs`/`writeKBs` KiB/s）与 `byIo[]`（进程 KiB/s）；物理盘吞吐与进程 IO 口径不同不可相加 |
| `sensor` | `thermalZones[].{zone,tempC,passivePct}`（`passivePct` 不单独证明过热）与 `frequency.{cores,minPctOfMax,avgPctOfMax}`（低频须结合负载看省电还是降频） |
| `ports` | `total`、`truncated`、`listeners[]: { proto, localAddr, localPort, pid, process, path }`。同进程同端口多地址已合并且 TCP 优先于 UDP；查特定高位端口时直接传 `ports: [3306, ...]` 避免被 `top` 截断 |
