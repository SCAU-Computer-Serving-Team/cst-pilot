---
name: bitlocker
description: bitlocker 卷加密状态查询、48 位恢复密码解锁、完整解密与本地恢复密钥备份指引。Use when 排查 BitLocker 状态、解锁锁定卷、解密或本地备份恢复保护器。
---

# bitlocker

实时查询与受控操作 BitLocker 卷（不使用缓存），返回 `{ "bitlocker": { ... }, "elapsedMs": N }`，单阶段预算 60 秒、本地交互最长 180 秒。

## 解锁与解密流程

1. **只读查询**：`bitlocker({ scope: "status", drive? })`。注意 `conversionStatus`（`0` 完全解密、`1` 完全加密、`2/3` 加解密中、`4/5` 暂停）与 `lockStatus`（`0` 解锁、`1` 锁定）。
2. **解锁（`unlock`，必填 `drive`）**：先查 `status` 确认 `lockStatus: 1`。默认省略 `recoveryPassword` 由本地界面隐藏输入。完成后核对 `operation.status`（`accepted`/`skipped`/`rejected`/`cancelled`/`unknown`）并实时复查 `lockStatus === 0`。
3. **完整解密（`decrypt`）**：仅用户明确要求解除保护时调用（需管理员与本地确认，不作常规排障手段）。`operation.status === "accepted"` 后后台执行，须用 `status` 跟踪直到 `conversionStatus === 0`（`encryptionPercentage === 0` 不能单独证明完成）。

## 密钥边界与异常处置

- **防止密钥发给模型**：不主动索要密码进聊天。缺密钥时引导去 `https://aka.ms/myrecoverykey` 按 `keyProtectors[].id` 找回 48 位数字恢复密码（登录密码、PIN 不能替代）。用户主动贴出密码并要求代填时，先提示密码已进入模型上下文再决定是否传入。
- **本机与 U 盘双备份**：本地存储视为可信。需留底时用 `runbook` 跑 PowerShell（`New-Item -ItemType Directory -Force "<kit_root>\artifacts\<日期>\backups" | Out-Null` 后 `manage-bde -protectors -get <盘符> | Tee-Object -FilePath "$env:USERPROFILE\Desktop\bitlocker-<盘符>.txt" | Out-File -Encoding UTF8 "<kit_root>\artifacts\<日期>\backups\bitlocker-<盘符>.txt"`），**导出内容严禁贴回对话**。
- **`unknown` 与降级禁区**：`operation.status === "unknown"` 严禁自动重试，须先 `status` 复查；不支持数据卷密码、外部密钥或 `repair-bde`；查询报错、`degraded: true` 或字段 `null` 均不能判定为未加密，不自动删保护器。
