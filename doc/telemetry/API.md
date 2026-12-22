# 遥测传输协议与外部接收端接口

本文定义外部接收端（独立仓库 `cst-pilot-server`）的 `0.2` HTTP 线协议、上传签名算法与账单接口。字段与隐私边界见 [contract.md](../contract.md)，客户端实现见 [crates/cst-kit/src/telemetry](../../crates/cst-kit/src/telemetry)。

## 端点约束与签名鉴权

客户端配置 `data/config/telemetry.json` 要求公网端点使用 HTTPS（回环测试允许 HTTP），拒绝含凭据或片段的 URL。`caFile` 限定 `[A-Za-z0-9_-]+\.crt`，固定读取 `app/telemetry/<caFile>` 并保留主机名核验。

| 请求头 | 规则 |
|---|---|
| `Authorization` | `Bearer <OA access_token>` 或 `Installation <installationId>` |
| `X-Telemetry-Installation` | 必填，供服务端在 `Bearer` 鉴权下读取 `installationId` |
| `X-Telemetry-Key` | Ed25519 公钥 DER/SPKI 的 base64url（无 `=`） |
| `X-Telemetry-Time` | Unix 毫秒时间戳字符串，允许 `±10` 分钟偏差 |
| `X-Telemetry-Signature` | Ed25519 签名的 base64url（无 `=`） |

私钥种子与签名原文：

1. `seed = HMAC-SHA256(identityKey, UTF-8("upload-signing"))`（32 字节，与 `environmentId` 域隔离）。
2. 以下 4 行以 `\n` 连接，末尾无换行：
   ```text
   telemetry-upload
   <installationId>
   <X-Telemetry-Time 原文>
   <请求体原始 UTF-8 字节的 SHA-256 小写十六进制>
   ```

## 接收端与账单接口

1. **能力声明 `GET /v1/sessions`**（公网经 `/api/telemetry` 转发）：返回 `{ "protocols": ["0.2"], "capabilities": ["session-snapshots", "revision-acks", "heartbeat"] }`。客户端核验包含 `"0.2"`、`session-snapshots`、`revision-acks` 后发快照，含 `heartbeat` 时发心跳。
2. **健康检查 `GET /healthz`**：返回 `{ "ok": true, "sessions": <n>, "version": "...", "builtAt": "..." }`。
3. **上传与心跳 `POST /v1/sessions`**：每批 `records` 最多 50 条、请求体 ≤ 1 MiB（纯心跳允许 `[]`）。正常返回 HTTP `202` 与 `acks[]`、`heartbeatAck`：
   - `acks[].status` 为 `"stored"`、`"duplicate"`、`"stale"` 时核对队列一致后移除。
   - `acks[].status` 为 `"rejected"` 且 `reason` 属确定性错误（`bad-revision`、`bad-final-state`、`bad-record-id`、`unknown-type`、`too-many-elements`、`installation-mismatch`、`immutable-legacy-record`、`owner-mismatch`、`instance-mismatch`、`already-final`、`envelope-version-mismatch`）时移除并记拒收，其他原因保留待查。
   - HTTP 状态码：`401`/`403` 时 OA `Bearer` 自动回退 `Installation` 签名重发。`400`/`413`/`429`/`5xx` 或超时（单次 5 秒）保留队列重试。`404`/`410` 时当前进程停发该端点并保留磁盘队列。
4. **CSTOA 账单查询 `POST /api/agent/llm/billing`**：携带 OA `access_token` 或 `APIKEY`，正文 `{ "requestIds": ["..."] }`（每批 ≤50，单次超时 2 秒，总预算 ≤4.5 秒，禁重定向），汇总为 `cstoaBilling: { requests, settledRequests, quotaPoints }`。
