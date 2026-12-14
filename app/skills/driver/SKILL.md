---
name: driver
description: driver 设备状态与驱动诊断：异常设备（problem）、核心硬件与签名驱动（core）、外设存储（external）与条件查找（find）。Use when 排查设备感叹号、断网、蓝牙与音频异常或硬件 ID。
---

# driver

只读设备与驱动状态工具（`{ "<scope>": { ... }, "elapsedMs": N }`），超时上限 30 秒。部分采集失败或原生回退 WMI 时，会在 `[scope]` 内置 `degraded: true` 与 `collectionErrors`，失败后的空数组不代表健康。

## 各 `scope` 覆盖盲区与防误判

| `scope` | 采样盲区与判读要点 |
|---|---|
| `problem`（默认） | 仅筛 `Error` 或 `Unknown` 状态 PnP 设备。`errorCode: 0` 不能推翻异常 `status`，空列表仅表示未枚举到异常状态 |
| `core` | `net[]` 仅含 `NetConnectionID` 非空适配器（底层虚拟网卡与 WAN Miniport 改用 `find`），`PhysicalAdapter` 缺失投影为 `false`，`connStatusText` 仅覆盖 `0..=12`。`drivers[]` 原生路径仅枚举在位且属 NET/BLUETOOTH/MEDIA/DISPLAY 四类的有签名驱动（不含存储控制器或芯片组）。`services[]` 仅查 `bthserv`/`Audiosrv`，未安装时静默跳过。可拿 `hardwareIds` 联查 `web_search` |
| `external` | 仅按 `USB`/`BTHENUM`/`DISPLAY` 前缀与可移动磁盘筛选（可能含内置摄像头与内置屏，漏掉雷电/PCIe 扩展坞与 I2C 触控板，后者改用 `find`），不含 `hardwareIds` |
| `find` | 按 `name`/`class`（匹配 `PNPClass` 子串，`PNPClass` 为 `null` 不命中）/`id`（匹配 `deviceId`/`hardwareIds` 子串）AND 组合查找全量 PnP 设备，单项上限 `512` 字节。**无 `top` 参数**，传 `"USB"`/`"Microsoft"` 等宽泛词极易触发 `50 KiB` 截断，务必组合 `class` 或精确型号 |

## 报错原因与恢复

| 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `find 至少提供 name、class 或 id 条件之一` / `查找条件过长` | 条件全为空白，或单条件超过 512 字节 | 补充精确过滤词并控制在 512 字节以内 |
| `设备与驱动信息采集全部失败` | 原生 SetupAPI/SCM 与 WMI 均失败 | 按报错摘要提醒队员核查 WMI 服务与设备管理权限 |
| 返回 `outputTruncated: true` | `find` 命中设备过多超出 50 KiB 上限 | 叠加 `class` 或精确硬件 ID 子串重查 |
