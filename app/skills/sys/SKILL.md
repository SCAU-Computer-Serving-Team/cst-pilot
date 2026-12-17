---
name: sys
description: sys 实时系统状态诊断：整机负载（overview）、进程排行（proc）、磁盘读写（io）、显卡显存（gpu）、热区频率（sensor）与端口监听（ports）。Use when 排查卡顿、内存占用、温度降频或端口占用。
---

# sys

只读实时系统状态工具（`{ "<scope>": { ... }, "elapsedMs": N }`），超时上限 30 秒，部分采集失败在 `[scope]` 内置 `degraded: true` 与 `collectionErrors`（`gpu`/`sensor` 另附 `counterErrors`）。参数定义见工具 Schema。

## 各 `scope` 判读口径与防误判

| `scope` | 关键口径与易误判点 |
|---|---|
| `overview` | `uptime` 为对象 `{ bootTime, text, totalHours }`，`mem` 单位为 MiB。单次 `pool.nonpagedMB` 偏高不单独定性驱动泄漏，需结合进程排行与持续变化判断 |
| `proc` | 约 1.2s 双采差分。瞬间突发负载会低估，采样窗口内新建或退出的进程不入榜，无权限进程 `path` 为 `null` |
| `io` | `byIo[]` 统计进程全量 I/O 传输字节（含网络与管道，净增量 `<= 0` 或窗口内进出进程不入榜），**不可与 `disks[]` 物理盘吞吐直接相加**。原生采样缺计数时自动回退 WMI |
| `gpu` | `byGpuPct[]` 取跨适配器最繁忙单引擎最大值；`byDedicatedMB[]` 统计同 PID 跨适配器 `> 1 MiB` 的常驻本地显存（`Local Usage`，避免 WDDM `Dedicated Usage` 共享句柄虚高），附带已提交显存（`committedMB`）与共享显存（`sharedMB`），核显纯共享场景按已提交/共享排序；`adapterMemory[]` 为各适配器整卡显存（全厂商可用）。`adapters[]` 中 USB 可能是外接显示设备。`nvidia` 无 `nvidia-smi` 时为 `null`，执行或解析失败时为 `{"error": "..."}` 对象。`engineSamples` 为采样样本数，不代表负载进程数 |
| `sensor` | `thermalZones[]` 仅保留 `-50..=150°C` 有效温度热区（仅有 `passivePct` 无有效温度会被过滤）。`passivePct` 不单独证明过热，低频须结合负载区分省电还是降频 |
| `ports` | 同进程同端口多地址已合并且 TCP 优先 UDP。传空数组 `ports: []` 等同不过滤返回全量监听。查特定高位端口显式传 `ports: [3306, ...]` 避开 `top`（默认 50）截断。`pid: 0` 或瞬退进程 `process`/`path` 为 `null` |

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `GPU 诊断所有采集源均失败` | PDH 显卡计数器缺失且 `nvidia-smi` 不可用（常见于基础显示驱动或虚拟机） | 改用 `driver(scope: "core")` 核对显卡型号与驱动状态 |
| `ACPI 热区与处理器频率采集全部失败` | 桌面端主板或虚拟机未暴露 ACPI 热区对象，或 PDH 计数器损坏 | 改用 `sys(scope: "overview")` 与 `proc` 看负载，并向队员说明传感器未暴露 |
| `PDH 错误 0xC0000BB8/0xC0000BB9/0x800007D5` | 性能计数器对象不存在、未注册或采样窗内无有效样本 | 核对是否为受损性能计数器（可提醒队员后续排查 `lodctr /r`）或单次重试 |
| `整机/I/O 采集全部失败` | PDH 与 WMI 服务均不可用或权限受限 | 告知队员具体失败摘要并排查 WMI 服务状态 |
