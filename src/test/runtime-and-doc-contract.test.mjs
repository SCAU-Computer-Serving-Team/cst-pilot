import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = process.env.CST_AUDIT_ROOT || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

function readText(rel) {
  return fs.readFileSync(path.join(root, rel), "utf8");
}

test("REQUIRED_SKILL_NAMES 与 app/skills/*/SKILL.md 严格 1:1 匹配", () => {
  const layoutRs = readText("crates/cst-os/src/layout.rs");
  const block = layoutRs.match(/REQUIRED_SKILL_NAMES:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];/)?.[1];
  assert.ok(block, "无法解析 REQUIRED_SKILL_NAMES");
  const codeSkills = [...block.matchAll(/"([a-z0-9-]+)"/g)].map((m) => m[1]).sort();

  const dirSkills = fs
    .readdirSync(path.join(root, "app/skills"), { withFileTypes: true })
    .filter((d) => d.isDirectory() && fs.existsSync(path.join(root, "app/skills", d.name, "SKILL.md")))
    .map((d) => d.name)
    .sort();
  assert.deepEqual(dirSkills, codeSkills, "app/skills 目录与 REQUIRED_SKILL_NAMES 不一致");

  for (const [rel, pattern] of [
    ["crates/cst-desktop/src/workbench/composer.rs", /command:\s*"\/skill:([a-z0-9-]+)"/g],
    ["crates/cst-tui/src/commands.rs", /command:\s*"\/skill:([a-z0-9-]+)"/g],
    ["src/web/frontend/app/composer/composer.tsx", /"\/skill:([a-z0-9-]+)"\s*:/g],
  ]) {
    const clientSkills = [...readText(rel).matchAll(pattern)].map((m) => m[1]).sort();
    assert.deepEqual(clientSkills, codeSkills, `${rel} 技能补全与 REQUIRED_SKILL_NAMES 不一致`);
  }
});

test("隔离桌面工具包复制内置 PowerShell 7 运行时与过渡占位脚本", () => {
  const script = readText("scripts/dev/desktop-ux-e2e.ps1");
  assert.match(script, /\$toolsDir = Join-Path \$KitRoot 'app\\tools'/);
  assert.match(script, /New-Item -ItemType Directory[^\r\n]+\$toolsDir/);
  assert.match(script, /Copy-Item -LiteralPath \(Join-Path \$repoRoot 'app\\tools\\pwsh-bootstrap\.ps1'\) -Destination \$toolsDir/);
  assert.match(script, /Join-Path \$repoRoot 'app\\tools\\pwsh'/);

  const placeholderBytes = fs.readFileSync(path.join(root, "app/tools/pwsh-bootstrap.ps1"));
  assert.ok(placeholderBytes.length > 0 && placeholderBytes.length < 1024, "过渡占位脚本必须非空且小于 1024 字节");
  assert.ok(fs.existsSync(path.join(root, "tools/cst-pwsh/rules.json")), "缺少 tools/cst-pwsh/rules.json");
  assert.ok(fs.existsSync(path.join(root, "tools/cst-pwsh/runtime.lock.json")), "缺少 tools/cst-pwsh/runtime.lock.json");
  assert.ok(fs.existsSync(path.join(root, "tools/cst-pwsh/fetch-runtime.ps1")), "缺少 tools/cst-pwsh/fetch-runtime.ps1");
});

test("预签发 PowerShell 7 运行时锁文件与发版工作流对齐", () => {
  const lock = JSON.parse(readText("tools/cst-pwsh/runtime.lock.json"));
  const presigned = lock.presignedArchive;
  assert.ok(presigned && typeof presigned === "object", "runtime.lock.json 缺少 presignedArchive");
  assert.equal(presigned.tag, `pwsh-runtime-${lock.runtimeVersion}`);
  assert.equal(presigned.fileName, `cst-pwsh-runtime-${lock.runtimeVersion}-${lock.platform}.zip`);
  assert.equal(
    presigned.url,
    `https://github.com/SCAU-Computer-Serving-Team/cst-pilot/releases/download/${presigned.tag}/${presigned.fileName}`,
  );
  assert.ok(Number.isInteger(presigned.bytes) && presigned.bytes > 0);
  assert.match(presigned.sha256, /^[0-9a-f]{64}$/);
  assert.match(presigned.manifestSha256, /^[0-9a-f]{64}$/);
  assert.equal(presigned.fileCount, lock.expectedRootFiles.length + lock.moduleFiles.length);
  assert.ok(Number.isInteger(presigned.totalBytes) && presigned.totalBytes > 0);

  const manifestRs = readText("crates/cst-updater/src/manifest.rs");
  const officialFp = manifestRs.match(/OFFICIAL_PUBLIC_KEY_FINGERPRINT:\s*&str\s*=\s*"([0-9a-f]{16})"/)?.[1];
  assert.ok(officialFp, "无法解析 OFFICIAL_PUBLIC_KEY_FINGERPRINT");
  assert.equal(presigned.keyFingerprint, officialFp, "presignedArchive.keyFingerprint 必须与内置官方公钥指纹一致");

  const workflow = readText(".github/workflows/release-build.yml");
  const fetchIdx = workflow.indexOf("tools/cst-pwsh/fetch-runtime.ps1");
  const verifyIdx = workflow.indexOf("verify-pwsh-runtime --strict-keyless-env --dir app/tools/pwsh --check-lock");
  const distIdx = workflow.indexOf("'--stage-only'");
  assert.ok(fetchIdx > 0, "release-build.yml 必须调用 tools/cst-pwsh/fetch-runtime.ps1");
  assert.ok(verifyIdx > fetchIdx, "release-build.yml 必须在拉取后执行 xtask verify-pwsh-runtime");
  assert.ok(distIdx > verifyIdx, "release-build.yml 必须在 xtask dist --stage-only 之前完成预签运行时验签");
});

test("OPEN_TOOL_NAMES 唯一无重且为 16 个受控开放工具", () => {
  const kitRs = readText("crates/cst-kit/src/kit.rs");
  const block = kitRs.match(/OPEN_TOOL_NAMES:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];/)?.[1];
  assert.ok(block, "无法解析 OPEN_TOOL_NAMES");
  const tools = [...block.matchAll(/"([a-z0-9_]+)"/g)].map((m) => m[1]);
  assert.equal(new Set(tools).size, tools.length, "OPEN_TOOL_NAMES 存在重复工具名");
  assert.equal(tools.length, 16, `OPEN_TOOL_NAMES 应为 16 个工具，实际为 ${tools.length}`);
  for (const forbidden of ["bash", "powershell", "write", "edit"]) {
    assert.equal(tools.includes(forbidden), false, `禁止开放通用写/执行工具 ${forbidden}`);
  }
});

test("cst-log 单行与分片上限严格 <= fffgrep 可检索上限 (ADR-038)", () => {
  const logSrc = [
    readText("crates/cst-log/src/lib.rs"),
    readText("crates/cst-log/src/projector.rs"),
    readText("crates/cst-log/src/subscriber.rs"),
  ].join("\n");
  const grepRs = `${readText("crates/cst-kit/src/tools/fff/mod.rs")}\n${readText("crates/cst-kit/src/tools/fff/grep_engine.rs")}`;

  const evalExpr = (expr) => expr.replace(/[_\s]/g, "").split("*").reduce((a, b) => a * Number(b), 1);
  const logLineMax = evalExpr(logSrc.match(/MAX_LOG_LINE_BYTES\s*:\s*usize\s*=\s*([0-9_*\s]+);/)?.[1] || "0");
  const grepLineMax = evalExpr(grepRs.match(/MAX_LINE_BYTES\s*:\s*usize\s*=\s*([0-9_*\s]+);/)?.[1] || "0");
  const grepDirMax = evalExpr(grepRs.match(/MAX_DIR_FILE_BYTES\s*:\s*u64\s*=\s*([0-9_*\s]+);/)?.[1] || "0");
  const logSliceMax = evalExpr(logSrc.match(/DEFAULT_MAX_SLICE_BYTES\s*:\s*u64\s*=\s*([0-9_*\s]+);/)?.[1] || "0");
  assert.ok(logLineMax > 0 && grepLineMax > 0, `无法解析行上限: log=${logLineMax} grep=${grepLineMax}`);
  assert.ok(logLineMax <= grepLineMax, `cst-log 单行上限 ${logLineMax} 超过 ffgrep 上限 ${grepLineMax}`);
  if (logSliceMax > 0 && grepDirMax > 0) {
    assert.ok(logSliceMax <= grepDirMax, `cst-log 分片上限 ${logSliceMax} 超过 ffgrep 单文件上限 ${grepDirMax}`);
  }
});

test("cst-collect JSON 字段名遵守非缩写规范（禁止 ts/pid/msg/err/ver）", () => {
  const eventRs = readText("crates/cst-collect/src/event.rs");
  const banned = new Set(["ts", "pid", "msg", "err", "ver"]);
  const hits = [];
  for (const m of eventRs.matchAll(/pub\s+([a-z0-9_]+)\s*:/g)) {
    if (banned.has(m[1])) hits.push(m[1]);
  }
  for (const m of eventRs.matchAll(/rename\s*=\s*"([A-Za-z0-9_]+)"/g)) {
    if (banned.has(m[1])) hits.push(m[1]);
  }
  assert.deepEqual(hits, [], `cst-collect 出现禁用缩写字段: ${hits.join(", ")}`);
});

test("doc/ADR.md 编号严格单调唯一且每条含标准元数据段", () => {
  const adrPath = path.join(root, "doc/ADR.md");
  assert.ok(fs.existsSync(adrPath), "缺少 doc/ADR.md");
  const text = fs.readFileSync(adrPath, "utf8");
  const sections = text.split(/^## /m).slice(1);
  let prev = 0;
  for (const sec of sections) {
    const head = sec.split(/\r?\n/)[0];
    const m = head.match(/^ADR-(\d+)/);
    if (!m) continue;
    const num = Number(m[1]);
    assert.ok(num > prev, `ADR 编号非严格递增: ADR-${num} 出现在 ADR-${prev} 之后`);
    prev = num;
    assert.match(sec, /\*\*日期 \/ 状态\*\*/, `ADR-${m[1]} 缺少 日期 / 状态`);
    assert.match(sec, /\*\*结论\*\*/, `ADR-${m[1]} 缺少 结论`);
    assert.match(sec, /\*\*依据\*\*/, `ADR-${m[1]} 缺少 依据`);
    assert.match(sec, /\*\*放弃\*\*/, `ADR-${m[1]} 缺少 放弃`);
  }
});

test("FffindInput schemars 长度与正数约束与运行时校验一致", () => {
  const fffMod = readText("crates/cst-kit/src/tools/fff/mod.rs");
  const schemaMax = Number(fffMod.match(/#\[schemars\(length\(max\s*=\s*(\d+)\)\)\]\s*\n\s*pub\s+ext:/)?.[1]);
  const runtimeMax = Number(fffMod.match(/if\s+list\.len\(\)\s*>\s*(\d+)/)?.[1]);
  assert.ok(schemaMax > 0 && runtimeMax > 0, "无法解析 FffindInput.ext 上限");
  assert.equal(schemaMax, runtimeMax, `FffindInput.ext schemars max=${schemaMax} 与运行时 max=${runtimeMax} 不一致`);
  assert.match(
    fffMod,
    /#\[schemars\(range\(max\s*=\s*87600\.0\),\s*extend\("exclusiveMinimum"\s*=\s*0\.0\)\)\]\s*\n\s*pub\s+modified_within_hours:/,
    "modifiedWithinHours 必须声明 exclusiveMinimum = 0.0 对齐运行时 > 0 校验",
  );
});

test("storage 缓存常量唯一事实源校验（300s 鲜度 / 180s 空闲淘汰 / 6 卷 / 512 MiB）", () => {
  const freshness = readText("crates/cst-kit/src/storage/freshness.rs");
  const cache = readText("crates/cst-kit/src/storage/cache.rs");
  const modRs = readText("crates/cst-kit/src/storage/mod.rs");
  assert.match(freshness, /pub\s+const\s+SNAPSHOT_TTL\s*:\s*Duration\s*=\s*Duration::from_secs\(300\)/);
  assert.match(cache, /pub\s+const\s+IDLE_EVICT_TTL\s*:\s*Duration\s*=\s*Duration::from_secs\(180\)/);
  assert.match(cache, /pub\s+const\s+MAX_CACHED_VOLUMES\s*:\s*usize\s*=\s*6\b/);
  assert.match(cache, /pub\s+const\s+MAX_CACHED_BYTES\s*:\s*usize\s*=\s*512\s*\*\s*1024\s*\*\s*1024\b/);
  assert.match(modRs, /pub\s+struct\s+StorageCacheLimits\b/);
});

test("scripts/dev/cargo-safe.ps1 存在且自动预留 2 个逻辑核", () => {
  const ps1Path = path.join(root, "scripts/dev/cargo-safe.ps1");
  assert.ok(fs.existsSync(ps1Path), "缺少 scripts/dev/cargo-safe.ps1");
  const body = fs.readFileSync(ps1Path, "utf8");
  assert.match(body, /ProcessorAffinity/);
  assert.match(body, /ProcessorCount\s*-\s*2/);
});
