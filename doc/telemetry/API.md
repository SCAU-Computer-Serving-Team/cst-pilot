# 遥测传输协议与外部接收端接口

本文定义客户端遥测配置、上传签名算法与外部接收端（独立仓库 `cst-pilot-server`）的 HTTP 线协议。字段语义与隐私边界见 [../contract.md](../contract.md)，Rust 实现见 [crates/cst-kit/src/telemetry](../../crates/cst-kit/src/telemetry)。

## 客户端配置

`data/config/telemetry.json` 在服务启动时读取：

```json
{
  "enabled": true,
  "endpoints": [
    { "url": "https://www.cstoa.top/api/telemetry" },
    { "url": "https://8.163.28.9:8445/api/telemetry", "caFile": "timserver_1.crt" }
  ],
  "authProvider": "cstoa"
}
```

公网端点必须使用 HTTPS（本机回环测试允许 HTTP），拒绝包含用户名、密码或片段的 URL。`caFile` 限定 `[A-Za-z0-9_-]+\.crt`，固定从 `app/telemetry/<caFile>` 读取并保留主机名核验。同目录 `app/telemetry/currency.json` 提供服务商币种映射（`CNY` / `USD`）。

## 上传鉴权与安装签名

| 请求头 | 格式与规则 |
|---|---|
| `Authorization` | `Bearer <OA access_token>` 或 `Installation <installationId>` |
| `X-Telemetry-Installation` | 客户端签名时固定携带，服务端在 `Bearer` 鉴权下由此读取 `installationId`（`0.2` 协议必填） |
| `X-Telemetry-Key` | Ed25519 公钥的 DER/SPKI 字节，base64url 编码（无 `=` 填充） |
| `X-Telemetry-Time` | 当前 Unix 毫秒时间戳字符串，服务端允许 `±10` 分钟偏差 |
| `X-Telemetry-Signature` | Ed25519 签名的 base64url 编码（无填充） |

签名密钥派生与原文构造：

1. **私钥种子**：`seed = HMAC-SHA256(identityKey, UTF-8("upload-signing"))`（32 字节，与 `environmentId` 派生域隔离）。
2. **签名原文**：以下 4 行使用 `\n` 连接，末尾无换行：
   ```text
   telemetry-upload
   <installationId>
   <X-Telemetry-Time 原文>
   <请求体原始 UTF-8 字节的 SHA-256 小写十六进制>
   ```

## 接收端与账单接口

### 1. 能力声明与健康检查

- `GET /v1/sessions`（公网经 `/api/telemetry` 转发）：返回服务端支持的协议与能力列表。客户端确认包含 `"0.2"` 与 `session-snapshots`、`revision-acks` 后启用 `0.2` 版本化会话快照，额外包含 `heartbeat` 时启用在线心跳：
  ```json
  { "protocols": ["0.1", "0.2"], "capabilities": ["session-snapshots", "revision-acks", "heartbeat"] }
  ```
- `GET /healthz`：返回 `{ "ok": true, "sessions": 128, "version": "...", "builtAt": "..." }`。

### 2. 上传与心跳：`POST /v1/sessions`

- **请求限制**：单批 `records` 最多 50 条，请求体最大 1 MiB。`0.2` 携带 `heartbeat` 时允许 `records: []`。
- **`0.2` 响应（HTTP `202`）**：
  ```json
  {
    "v": "0.2",
    "accepted": 1,
    "rejected": 0,
    "reasons": {},
    "acks": [{ "recordId": "31de2e2e-...", "revision": 2, "status": "stored" }],
    "heartbeatAck": { "runId": "9b1deb4d-...", "sequence": 4, "status": "stored" }
  }
  ```
  - `acks[].status` 为 `"stored"`、`"duplicate"` 或 `"stale"` 时均表示服务端已确认，核对队列记录一致后移除。
  - `acks[].status` 为 `"rejected"` 且 `reason` 属确定性协议或归属错误（`bad-revision`、`bad-final-state`、`bad-record-id`、`unknown-type`、`too-many-elements`、`installation-mismatch`、`immutable-legacy-record`、`owner-mismatch`、`instance-mismatch`、`already-final`、`envelope-version-mismatch`）时移除并登记拒收状态；其他原因保留待查。
- **HTTP 状态码处理**：
  - `401` / `403`：使用 OA `Bearer` 时自动回退 `Installation` 签名重发，保留队列。
  - `429` / `5xx` / 超时（单次 5 秒）：保留队列等待下次触发或 30 秒重试。
  - `400` / `413`：`0.2` 快照保留队列，`0.1` 批次从对应队列移除。
  - `404` / `410`：当前进程停止请求该端点，保留磁盘队列。

### 3. CSTOA 请求账单查询：`POST /api/agent/llm/billing`

- **请求**：携带有效 CSTOA OAuth `access_token` 或 `APIKEY`，正文 `{ "requestIds": ["..."] }`（每批 ≤50，单次超时 2 秒，总预算 ≤4.5 秒，禁止重定向）。
- **响应**：返回归属当前成员的已确认扣点明细，汇总为 `cstoaBilling: { requests, settledRequests, quotaPoints }`。
