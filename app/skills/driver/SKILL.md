---
name: driver
description: driver 设备与驱动诊断：异常设备（problem）、核心硬件与签名驱动（core）、外设与可移动存储（external）、条件查找（find）。Use when 排查设备感叹号、断网、蓝牙/音频异常或硬件 ID。
---

# driver

只读设备与驱动状态工具（`{ "<scope>": { ... }, "elapsedMs": N }`），超时上限 30 秒，部分采集失败置 `[scope].degraded: true` 与 `collectionErrors`（失败后的空数组不代表健康）。

| `scope` | 参数与返回要点 |
|---|---|
| `problem`（默认） | 筛选 `Error` 或 `Unknown` 的 PnP 设备：`devices[]: { name, class, status, errorCode, deviceId, hardwareIds[] }`。`errorCode: 0` 不能推翻异常 `status`；无异常只代表未枚举到该状态 |
| `core` | `net[]`（含 `connStatusText` 与虚拟网卡；`PhysicalAdapter` 缺失投影为 `false`）、`bluetooth[]`、`audio[]`、`display[]`、`services[]`（`bthserv`、`Audiosrv`）、`drivers[]`（NET/BLUETOOTH/MEDIA/DISPLAY 签名驱动）。可拿 `hardwareIds` 联查 `web_search` |
| `external` | `USB`/`BTHENUM`/`DISPLAY` 前缀设备（不含 `hardwareIds`，可能含内置摄像头/内置屏）与 `removable[]` |
| `find` | 按 `name`、`class`（如 `Net`、`MEDIA`、`Bluetooth`、`Display`）、`id`（匹配 `deviceId` 与 `hardwareIds` 子串）AND 组合查找全量 PnP 设备 |
