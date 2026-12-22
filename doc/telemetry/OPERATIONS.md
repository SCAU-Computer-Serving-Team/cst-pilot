# 遥测部署与运维

本文记录 CSTOA 与 `timserver_1` 双遥测接收端（独立仓库 `cst-pilot-server`）的部署参数、清理备份、命令行运维与发布回退顺序。

## 双端部署与环境变量

服务端环境变量：`TELEMETRY_PORT=8787`、`TELEMETRY_HOST=127.0.0.1`、`TELEMETRY_DB=/var/lib/cst-telemetry/telemetry.db`、`OA_INTROSPECT_URL`、`OA_SERVICE_TOKEN`（仅存服务器）。

| 项目 | CSTOA 接收端 | Tim 接收端（`timserver_1`） |
|---|---|---|
| 部署方式 | systemd `cst-telemetry.service`（用户 `csttele`，`ProtectSystem=strict`） | Docker Compose `cst-pilot-telemetry`（`/srv/cst-pilot-server`） |
| 公网入口 | `https://www.cstoa.top/api/telemetry`（固定带 `www` 防 301 丢 POST） | `https://8.163.28.9:8445/api/telemetry`（安全组仅放 TCP 8445） |
| 反代与 TLS | nginx `location = /api/telemetry` 转 `127.0.0.1:8787/v1/sessions` | Caddy 网关配专用 CA（`cst-telemetry-tls.timer` 余 <30 天自动续签） |
| 数据库与备份 | `/var/lib/cst-telemetry/telemetry.db`（备份 `backups/`） | `/srv/cst-pilot-server/data/telemetry.db`（备份 `backups/`） |
| OA 内省地址 | `http://127.0.0.1:8080/api/oauth/introspect` | `https://www.cstoa.top/api/oauth/introspect` |

两端独立存储、验签与确认，不同步数据库。版本核查执行 `telemetry-receiver version` 或 `GET /healthz`。

## 备份、清理与命令行运维

1. **自动清理**：启动及每 24 小时清满 180 天的 `errors` 原文、删满 90 天的 `uploads` 日志并重算 `daily_rollup`。每 15 秒扫描 `process_runs`，超 90 秒标失联并删满 90 天历史。
2. **每日备份**：两端由 `cst-telemetry-backup.timer` 执行 SQLite 在线一致性备份，保留 30 天。
3. **离线子命令**（终端须显式传 `TELEMETRY_DB`）：

| 子命令 | 用途 |
|---|---|
| `telemetry-receiver [serve]` | 启动 HTTP 服务与定时清理 |
| `telemetry-receiver version` | 输出提交哈希与构建时间 |
| `telemetry-receiver export-csv [out]` | 导出派生列明细 CSV（默认 `./telemetry-sessions.csv`，不含报错正文） |
| `telemetry-receiver rollup` | 从 `sessions` 全量重算 `daily_rollup` |
| `telemetry-receiver delete --mid <id> \| --device <id> \| --installation <id>` | 删除对应会话并重算汇总；按安装删除时保留 `installations` 公钥防冒用 |

客户端本地诊断写入 `data/telemetry/status.json`，按端点 URL SHA-256 前 16 位记录确认与最近失败类别，不存正文、凭据或原始地址。

## 发布与回退

协议或字段扩展按以下顺序推进：

1. **OA 侧先行**：发布 `/api/agent/llm/billing` 与响应头 `x-oneapi-request-id` 透传，核验成员归属校验。
2. **双端接收端升级**：先做 SQLite 备份，再部署新版 `telemetry-receiver`，经 `GET /api/telemetry` 与 `GET /healthz`（CSTOA 本机 `127.0.0.1:8787/healthz`，Tim 公网 `8445/healthz`）核验 `0.2` 能力声明。
3. **客户端发布**：接收端就绪后发布新版工具包。未就绪端点会由能力检查保留本地队列不误删。
4. **回退保护**：回退前停新协议流量并备份数据库，保留客户端队列与服务端 `sessions` 记录。
