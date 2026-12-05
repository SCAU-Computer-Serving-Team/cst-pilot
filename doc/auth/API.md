# CSTOA 外部认证与模型接口契约

本文定义对接外部仓库 `cstoa-api-fastapi` 的远端接口、OAuth 令牌载荷与本机资料/额度映射规则。本机 `/api/auth/*` 与 `/api/models/*` 实现以 [crates/cst-server/src/routes/auth.rs](../../crates/cst-server/src/routes/auth.rs) 和 [models.rs](../../crates/cst-server/src/routes/models.rs) 为准。

## CSTOA 服务端接口

基准域名：`https://www.cstoa.top`

| 方法 | 路径 | 鉴权方式 | 用途 |
|---|---|---|---|
| `POST` | `/api/oauth/device_authorization` | 无（按 IP 限流） | 申请设备码，传入设备标识、平台、版本与 `scope`。返回 `device_code`、`user_code`、`verification_uri`、`verification_uri_complete`、`expires_in=300`、`interval=5` |
| `GET` | `/#/oauth/device`、`/api/oauth/device/info` | OA 网页会话 | 队员手机端扫码授权前端页与待审批设备信息查询接口 |
| `POST` | `/api/oauth/device/decision` | OA 登录 + TOTP | 批准或拒绝设备授权 |
| `POST` | `/api/oauth/token` | `device_code` 或 `refresh_token` | 换取或轮换 `access_token`。轮询错误遵循 RFC 8628（`authorization_pending`、`slow_down`、`expired_token`、`access_denied`） |
| `POST` | `/api/oauth/revoke` | OA 会话或设备令牌 | 吊销设备授权 |
| `POST` | `/api/oauth/introspect` | 接收端 `OA_SERVICE_TOKEN` | 遥测接收端校验 `access_token` 并解析 `mid` 与 `device_id` |
| `GET` / `DELETE` | `/api/member/devices`、`/api/member/devices/{device_id}` | OA 网页会话 | 查询或移除本人已授权设备 |
| `GET` | `/api/agent/profile` | Bearer `access_token` | 查询 OAuth 登录成员的学号、姓名与可用额度点 |
| `GET` | `/api/agent/key-profile` | Bearer `CSTOA APIKEY` | 校验 APIKEY 绑定的成员身份与可用额度点（已计入密钥限额） |
| `ANY` | `/api/agent/llm/v1/*` | Bearer `access_token` | OAuth 模型目录与推理代理，响应头透传 `x-oneapi-request-id` |
| `GET` / `POST` | `/v1/models`、`/v1/chat/completions` | Bearer `CSTOA APIKEY` | APIKEY 模型目录与推理接口 |
| `POST` | `/api/agent/llm/billing` | Bearer `access_token` 或 `APIKEY` | 按 `requestIds`（每批 ≤50）只读查询本人请求的实际消费额度点 |

## OAuth 令牌载荷与作用域

访问令牌使用 HMAC 签名，载荷字段如下：

| 字段 | 含义 |
|---|---|
| `mid` | 队员编号／学号 |
| `typ` | 固定为 `"agent"`，与 OA 网页会话凭据隔离 |
| `scope` | 已批准的作用域字符串数组（客户端当前固定申请 `["llm:chat"]`） |
| `device_id` | 绑定的工具包设备标识 |
| `pv` | 成员密码版本，改密后旧令牌立即失效 |
| `exp` / `jti` | 过期时间戳 / 令牌唯一标识 |

服务端已开放的 `scope` 值（`task:write` 为服务端预留未启用项）：

| 作用域（`scope`） | 权限范围 |
|---|---|
| `llm:chat` | 经 OA 代理调用模型服务，消耗本人额度 |
| `telemetry:write` | 以成员身份提交使用情况遥测 |
| `task:read` | 读取本人维修任务 |
| `repair:write` | 提交修机日志 |

## 上游资料与额度映射规则

本机 `/api/account` 与 `/api/quota` 将上游响应归一化为统一字段：

| 上游来源与字段 | 本机返回字段 | 映射规则 |
|---|---|---|
| CSTOA `data.memberId` | `profile.studentId` | 非空字符串时有效 |
| CSTOA `data.name` | `profile.name` | 姓名为空时保留 `studentId` 并标注姓名暂未提供 |
| CSTOA `data.balance` | `quota.balance`（`unit: "credit"`） | 仅在 `balanceAvailable=true` 且为非负整数时返回数值。`0` 表示有效零余额，查询失败返回 `balance: null` 与 `reason` |
| `provider=deepseek` | `quota.{balance, currency}` | 优先选取 `CNY` 可用余额，无 `CNY` 时取首个 `CNY/USD` 币种 |
| `provider=opencode-go` | `quota.windows.{rolling, weekly, monthly}` | 返回 5 小时、每周与每月三个用量窗口的 `status`、`percent` 与 `resetsAt` |
