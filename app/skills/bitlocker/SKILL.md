---
name: bitlocker
description: bitlocker 卷加密状态查询、恢复密码解锁、完整解密与恢复密钥双端备份规范。Use when 排查 BitLocker 状态、解锁锁定卷、解密或备份恢复保护器。
---

# bitlocker

实时查询与受控操作 BitLocker 卷（无缓存，仅支持顶层调用，不可在 `codemode` 内调用）。单阶段 WMI 预算 60 秒，本地交互弹窗限时 180 秒。

## 调用流程与参数要点

1. **实时查询（`status`）**：省略 `drive` 返回全部可枚举卷，传 `drive` 但该卷不存在或不支持 BitLocker 时直接报错。**`drive` 仅接受 `"C"` 或 `"C:"`，拒绝 `"C:\\"` 或 `"C:/"`。**
2. **解锁（`unlock`，必填 `drive`）**：先查 `status` 确认 `lockStatus === 1`。默认省略 `recoveryPassword` 由本地界面隐藏输入 48 位密钥（8 组 6 位数字连字符分隔，登录密码或 PIN 无法替代）。操作后核对 `operation.status` 并实时复查 `lockStatus === 0`。
3. **完整解密（`decrypt`）**：仅在机主明确要求解除保护时调用（需管理员与本地确认，不作常规排障手段）。**省略 `drive` 会对全部已解锁且未解密的卷发起批量确认解密**，只解单卷时必须显式传 `drive`。返回 `accepted` 后后台执行，仅在 `status` 确认 `conversionStatus === 0` 时才算完成（`encryptionPercentage === 0` 不可单独证明完成）。

## 状态口径与密钥边界

1. **关键状态码**：`conversionStatus` 中 `0` 表示完全解密，`1` 表示完全加密，`2/3` 表示加解密中，`4/5` 表示暂停。`lockStatus` 中 `0` 为解锁、`1` 为锁定。未激活卷的自动解锁字段静默投影为 `false`，查询报错、`degraded: true` 或字段 `null` 均不能判定为未加密。
2. **凭据交互边界**：缺恢复密码时引导去 `https://aka.ms/myrecoverykey` 按 `keyProtectors[].id` 找回。机主若已在当前轮发出密钥，可在当轮提请一次本地确认弹窗（内存凭据 `180s` 过期且单次消费）。严禁在后续轮次重用已脱敏占位符 `[BitLocker 恢复密码已隐藏]` 或将密钥贴回对话。
3. **本机与 U 盘双端备份**：经 `runbook` 执行 PowerShell，先 `New-Item -ItemType Directory -Force` 建目录，再执行 `manage-bde -protectors -get D: | Tee-Object -FilePath "$env:USERPROFILE\Desktop\bitlocker-D.txt" | Out-File -Encoding UTF8 "<kit_root>\artifacts\<日期>\backups\bitlocker-D.txt"`。文件名里的盘符字母**禁止带冒号**，导出明文严禁贴回对话或用 `read` 查看，交机后由队员决定是否删除 U 盘副本。
4. **禁用能力**：不支持数据卷密码与外部密钥，也不支持 `repair-bde` 和自动删除保护器。

## `operation.status` 与报错恢复

| 状态 / 报错特征 | 真实原因 | 正确处置 |
|---|---|---|
| `rejected`：`需要管理员权限` / `执行操作需要本地交互` | 宿主未提权，或当前运行通道不支持本地安全弹窗 | 提示队员以管理员身份在桌面端/TUI 本地操作 |
| `rejected`：`卷已锁定` / `目标卷已有操作进行中` | `decrypt` 遇到未解锁卷，或前次后台操作仍持单卷管道锁 | 先执行 `unlock` 解锁。已有操作进行中则稍后用 `status` 复查进度 |
| `rejected`：`0x80310027` / `0x80070005` 等原生返回码 | 常见为 48 位恢复密码校验失败（`0x80310027`）或拒绝访问（`0x80070005`） | 核对 `keyProtectors[].id` 与 48 位密钥或管理员权限，避免盲目重复提交 |
| `cancelled` | 用户取消确认，或 180 秒本地输入/确认超时 | 停止当前操作并告知队员，待确认后再发起 |
| `unknown` | WMI 60 秒超时或异常中断，后台 COM 可能仍在执行并持锁 | **严禁自动重试**，待后台结束后用 `status` 实时复查实际状态 |
| `未在 BitLocker 卷列表中找到唯一匹配的盘符` | `drive` 拼错或带斜杠，或者磁盘离线与不支持 BitLocker | 去掉斜杠重试，或省略 `drive` 调 `status` 查看当前卷列表 |
