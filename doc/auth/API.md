# CSTOA 外部认证与模型接口契约

本文定义对接外部仓库 `cstoa-api-fastapi` 的远端接口与 OAuth 令牌载荷。本机 `/api/auth/*`、`/api/account`、`/api/quota` 与 `/api/models/*` 实现以 [auth.rs](../../crates/cst-server/src/routes/auth.rs) 和 [models.rs](../../crates/cst-server/src/routes/models.rs) 为准。

## CSTOA 服务端接口

基准域名：`https://www.cstoa.top`

| 方法 | 路径 | 鉴权方式 | 用途 |
|---|---|---|---|
| `POST` | `/api/oauth/device_authorization` | 无（按 IP 限流） | 申请设备码（传入设备标识、平台、版本与 `scope`），返回 `device_code`、`user_code`、`verification_uri`、`verification_uri_complete`、`expires_in=300`、`interval=5` |
| `GET` | `/#/oauth/device`、`/api/oauth/device/info` | OA 网页会话 | 手机扫码授权页与待审批设备信息查询 |
| `POST` | `/api/oauth/device/decision` | OA 登录 + TOTP | 批准或拒绝设备授权 |
| `POST` | `/api/oauth/token` | `device_code` 或 `refresh_token` | 换取或轮换 `access_token`，轮询错误遵循 RFC 8628（`authorization_pending`、`slow_down`、`expired_token`、`access_denied`） |
| `POST` | `/api/oauth/revoke` | OA 会话或设备令牌 | 吊销设备授权 |
| `POST` | `/api/oauth/introspect` | 接收端 `OA_SERVICE_TOKEN` | 遥测接收端校验 `access_token` 并解析 `mid` 与 `device_id` |
| `GET` / `DELETE` | `/api/member/devices`、`/api/member/devices/{device_id}` | OA 网页会话 | 查询或移除本人已授权设备 |
| `GET` | `/api/agent/profile` | Bearer `access_token` | 查询 OAuth 登录成员学号、姓名与可用额度点 |
| `GET` | `/api/agent/key-profile` | Bearer `CSTOA APIKEY` | 校验 APIKEY 绑定成员身份与可用额度点 |
| `ANY` | `/api/agent/llm/v1/*` | Bearer `access_token` | OAuth 模型目录与推理代理，响应头透传 `x-oneapi-request-id` |
| `GET` / `POST` | `/v1/models`、`/v1/chat/completions` | Bearer `CSTOA APIKEY` | APIKEY 模型目录与推理接口 |
| `POST` | `/api/agent/llm/billing` | Bearer `access_token` 或 `APIKEY` | 按 `requestIds`（每批 ≤50）只读查询本人请求实际消费额度点 |

## OAuth 令牌载荷与作用域

访问令牌经 HMAC 签名：

| 字段 | 含义 |
|---|---|
| `mid` | 队员编号／学号 |
| `typ` | 固定 `"agent"`，与 OA 网页会话凭据隔离 |
| `scope` | 已批准作用域数组（客户端固定申请 `["llm:chat"]`） |
| `device_id` | 绑定的工具包设备标识 |
| `pv` | 成员密码版本，改密后旧令牌立即失效 |
| `exp` / `jti` | 过期时间戳 / 令牌唯一标识 |

服务端已开放 `scope`（`task:write` 为服务端预留未启用）：`llm:chat`（代理调用模型）、`telemetry:write`（成员身份提交遥测）、`task:read`（读维修任务）、`repair:write`（提交修机日志）。
