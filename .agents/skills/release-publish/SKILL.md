---
name: release-publish
description: Sign, verify, upload, and activate a CST-Pilot Windows x64 portable release package (.zip, dist bundle, or unpacked kit directory) to official stable or beta update channels via pre-compiled xtask and OpenSSH stdio forwarding. Use when the user provides a release package to publish, asks to cut and publish a new release, or asks to verify or roll back an online update channel.
---

# 发行包签名与上线发布（Release Publish）

参数明细以 `.\target\release\xtask.exe dist --help` 与 `release --help` 为准。本文仅保留不可推导的安全隔离顺序、通道核验与回滚命令。

## 1. 无凭据预编译 `xtask` 与核验线上基线

1. 清空发布凭据变量后，通过 [cargo-safe.ps1](../../../scripts/dev/cargo-safe.ps1) 编译 `xtask.exe`，禁止在含私钥或管理令牌的环境中运行 Cargo：
   ```powershell
   Remove-Item Env:CST_RELEASE_PRIVATE_KEY_FILE, Env:CST_RELEASE_ADMIN_TOKEN -ErrorAction SilentlyContinue
   pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 build --release -p xtask --locked
   ```
2. 查询目标通道公开清单（`stable` 为 `https://www.cstoa.top/api/agent/releases/latest`，`beta` 为 `https://www.cstoa.top/api/agent/releases/beta`）。首次发布返回 `404`（`channel_empty`）。已有线上版本时，与用户核对新版本号、`--min-upgradable` 基线、更新说明与带外核准的归档 SHA-256。

## 1.5 预签发 PowerShell 7 运行时供应与重签

`app/tools/pwsh/` 以组件标签 `pwsh-runtime-<runtimeVersion>`（不标 Latest）托管于 GitHub Release，由 [runtime.lock.json](../../../tools/cst-pwsh/runtime.lock.json) 锁定归档与 `runtime-manifest.json` 摘要。[release-build.yml](../../../.github/workflows/release-build.yml) 自动拉取并验签；本地应急执行 `xtask dist` 前，需在无私钥环境下先准备已签运行时：

```powershell
pwsh -NoProfile -File tools/cst-pwsh/fetch-runtime.ps1 -OutDir app/tools/pwsh -XtaskExe .\target\release\xtask.exe
.\target\release\xtask.exe verify-pwsh-runtime --strict-keyless-env --dir app/tools/pwsh --check-lock
```

仅当修改 `tools/cst-pwsh/` 或升级 PowerShell 7 / `.NET 10` 时重新签发组件：
1. 在无私钥环境执行 `build-runtime.ps1` 并运行 `verify-runtime.ps1`（133 项全绿）。
2. 如正式发行要求 Windows 代码签名，先对暂存目录中的 `cst-pwsh.exe` 完成外部 Authenticode 签名，并在签后重新运行 `verify-runtime.ps1` 验证三模式启动正常（确认签名未破坏单文件宿主载荷定位；`pack-dist --require-authenticode` 仅检验三个 Rust 可执行文件）。
3. 使用预编译 `xtask.exe sign-pwsh-runtime --dir <stage> --runtime-version <ver> --out-zip <zip> --private-key-file $privKey` 离线签发并封包，上传至 `pwsh-runtime-<ver>` 组件 Release 后同步更新 `runtime.lock.json`。

## 2. 构建、离线预演与 SSH 直连上线

1. **优先使用 GitHub Actions 无私钥发版构建**（[release-build.yml](../../../.github/workflows/release-build.yml) 支持 `unsigned` 与 `signpath` 签名模式，产出 `.zip` 与 `.attestation.json`，下载至 `E:/tmp/<YYYY-MM-DD>/dist` 后核对 Actions Summary 中的 `commit` 与 `Attestation SHA-256`）。仅本地离线应急时从干净 `main` 构建（正式无密钥构建机附加 `--strict-keyless-env`，需插入外部 Authenticode 签名时拆分为 `xtask dist --stage-only` 与 `xtask pack-dist --require-authenticode`）：
   ```powershell
   .\target\release\xtask.exe dist --out E:/tmp/<YYYY-MM-DD>/dist --version vX.Y.Z --profile dist --channel stable
   ```
2. **离线预演（`--dry-run`，不注入管理令牌）**：
   ```powershell
   $privKey = [Environment]::GetEnvironmentVariable('CST_RELEASE_PRIVATE_KEY_FILE', 'User')
   # 场景 A：独立 ZIP（核对带外摘要）
   $approvedSha = '<64位小写SHA256>'
   $localSha = (Get-FileHash <ZIP路径> -Algorithm SHA256).Hash.ToLowerInvariant()
   if ($localSha -ne $approvedSha) { throw "摘要不一致：$localSha != $approvedSha" }
   .\target\release\xtask.exe release --package <ZIP路径> --min-upgradable vX.Y.Z --channel stable --expected-archive-sha256 $approvedSha --private-key-file $privKey --notes-file <说明文件.md> --dry-run

   # 场景 B：xtask dist 产物目录（带构建证明）
   # .\target\release\xtask.exe release --package <dist目录或ZIP> --min-upgradable vX.Y.Z --channel stable --expected-attestation-sha256 $attSha --expected-commit $commitSha --private-key-file $privKey --notes-file <说明文件.md> --dry-run
   ```
3. **经 OpenSSH `-W` 正式上线**（仅上传阶段注入用户级 `CST_RELEASE_ADMIN_TOKEN`，传完立即清除，暂不切换公开指针时加 `--no-activate`）：
   ```powershell
   $env:CST_RELEASE_ADMIN_TOKEN = [Environment]::GetEnvironmentVariable('CST_RELEASE_ADMIN_TOKEN', 'User')
   try {
       .\target\release\xtask.exe release --package <ZIP路径> --min-upgradable vX.Y.Z --channel stable --expected-archive-sha256 $approvedSha --private-key-file $privKey --notes-file <说明文件.md> --ssh-host cstoa
   } finally {
       Remove-Item Env:CST_RELEASE_ADMIN_TOKEN -ErrorAction SilentlyContinue
   }
   ```
   发布正式版（`stable`）后，同步将 `beta` 通道最新指针指向同一正式版本，确保桌面端「正式版 / 测试版」两个 `latest` 清单地址均指向当前正式版（预发布版本仅更新 `beta`）：
   ```powershell
   ssh cstoa "<telemetry-receiver> release activate --channel beta --version vX.Y.Z"
   ```
   随后分别请求 `https://www.cstoa.top/api/agent/releases/latest` 与 `https://www.cstoa.top/api/agent/releases/beta` 核对版本与 SHA-256。
4. **紧急回滚通道指针**（切回已入库的历史版本后，重新请求公开清单确认）：
   ```powershell
   ssh <ssh-host> "<telemetry-receiver> release activate --channel stable --version <历史版本号>"
   ```

## 3. 安全红线

- 禁止在终端输出、文档或 Git 提交中泄露私钥、`CST_RELEASE_ADMIN_TOKEN`、真实服务器 IP 或服务端内网路径。
- 禁止在持有私钥的账户下运行外部待签包内的 `.exe`，也禁止签署未经带外摘要或构建证明核准的归档。
- 禁止将 `.zip`、`*.attestation.json`、`manifest.signed.json` 提交至 Git，临时产物放 `E:/tmp/<YYYY-MM-DD>/`。
