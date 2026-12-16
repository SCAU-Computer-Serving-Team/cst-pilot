import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = process.env.CST_AUDIT_ROOT || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

function readText(rel) {
  return fs.readFileSync(path.join(root, rel), "utf8");
}

function parseCargoSections(text) {
  const sections = new Map();
  let current = "";
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.replace(/#.*$/, "").trim();
    if (!line) continue;
    const sec = line.match(/^\[([^\]]+)\]$/);
    if (sec) {
      current = sec[1].trim();
      if (!sections.has(current)) sections.set(current, []);
      continue;
    }
    if (!sections.has(current)) sections.set(current, []);
    sections.get(current).push(line);
  }
  return sections;
}

function normalDepsOf(crateName) {
  const text = readText(`crates/${crateName}/Cargo.toml`);
  const sections = parseCargoSections(text);
  const deps = new Map();
  for (const [secName, lines] of sections.entries()) {
    if (secName !== "dependencies" && !/^target\..*\.dependencies$/.test(secName)) continue;
    for (const line of lines) {
      const m = line.match(/^([A-Za-z0-9_-]+)(?:\.workspace)?\s*=\s*(.+)$/);
      if (m) deps.set(m[1], m[2].trim());
    }
  }
  return deps;
}

function walkFiles(relDir, exts) {
  const base = path.join(root, relDir);
  if (!fs.existsSync(base)) return [];
  const out = [];
  const visit = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (["node_modules", "build", "target", ".react-router"].includes(entry.name)) continue;
        visit(full);
      } else if (exts.some((ext) => entry.name.endsWith(ext))) {
        out.push(full);
      }
    }
  };
  visit(base);
  return out;
}

test("pi-* 通用核心层零 cst-* 依赖且保持单向 DAG (ADR-001)", () => {
  for (const crate of ["pi-ai", "pi-agent", "pi-session", "pi-runtime"]) {
    const deps = normalDepsOf(crate);
    for (const dep of deps.keys()) {
      assert.ok(!dep.startsWith("cst-"), `${crate} 不得依赖业务包 ${dep}`);
    }
  }
  assert.equal(normalDepsOf("pi-ai").has("pi-agent"), false);
  assert.equal(normalDepsOf("pi-ai").has("pi-session"), false);
  assert.equal(normalDepsOf("pi-ai").has("pi-runtime"), false);
  assert.equal(normalDepsOf("pi-agent").has("pi-session"), false);
  assert.equal(normalDepsOf("pi-agent").has("pi-runtime"), false);
  assert.equal(normalDepsOf("pi-session").has("pi-runtime"), false);
});

test("cst-kit 仅按可选 codemode 特性启用 pi-runtime，cst-server 保持零重型特性且不直接引入 rquickjs (ADR-001)", () => {
  for (const crate of ["cst-kit", "cst-server"]) {
    const deps = normalDepsOf(crate);
    const piRt = deps.get("pi-runtime") || "";
    assert.match(piRt, /default-features\s*=\s*false/, `${crate} 必须对 pi-runtime 设置 default-features = false`);
    assert.equal(deps.has("rquickjs"), false, `${crate} 不得直接依赖 rquickjs`);
    for (const forbidden of ["mcp", "cli-modes", "coding-tools", "clipboard"]) {
      assert.equal(piRt.includes(`"${forbidden}"`), false, `${crate} 不得启用 pi-runtime/${forbidden}`);
    }
  }
  const serverPiRt = normalDepsOf("cst-server").get("pi-runtime") || "";
  assert.equal(/(?<![A-Za-z0-9_-])features\s*=/.test(serverPiRt), false, "cst-server 不得直接启用 pi-runtime 可选特性");
});

test("cst-collect 纯内存边界：仅依赖 serde 与 serde_json (ADR-038)", () => {
  const deps = [...normalDepsOf("cst-collect").keys()].sort();
  assert.deepEqual(deps, ["serde", "serde_json"]);
});

test("cst-tui 零 GPUI/tokio 依赖且源码不含 async fn (ADR-037)", () => {
  const deps = normalDepsOf("cst-tui");
  for (const banned of ["gpui", "gpui-pre", "gpui-kit", "cst-desktop", "tokio", "reqwest"]) {
    assert.equal(deps.has(banned), false, `cst-tui 不得依赖 ${banned}`);
  }
  for (const file of walkFiles("crates/cst-tui/src", [".rs"])) {
    const text = fs.readFileSync(file, "utf8");
    assert.equal(/\basync\s+fn\b/.test(text), false, `${path.relative(root, file)} 违反 cst-tui 零 async fn 约束`);
  }
});

test("分层隔离：cst-os / cst-updater / cst-client / cst-desktop 不越界依赖", () => {
  for (const banned of ["pi-ai", "pi-agent", "pi-session", "pi-runtime", "cst-kit", "cst-server", "cst-client", "cst-desktop", "cst-tui", "cst-updater"]) {
    assert.equal(normalDepsOf("cst-os").has(banned), false, `cst-os 不得依赖 ${banned}`);
  }
  for (const banned of ["pi-ai", "pi-agent", "pi-session", "pi-runtime", "cst-kit", "cst-server", "wmi"]) {
    assert.equal(normalDepsOf("cst-updater").has(banned), false, `cst-updater 不得依赖 ${banned}`);
  }
  for (const banned of ["pi-ai", "pi-agent", "pi-session", "pi-runtime", "cst-kit", "cst-server", "gpui", "gpui-kit"]) {
    assert.equal(normalDepsOf("cst-client").has(banned), false, `cst-client 常规依赖不得包含 ${banned}`);
  }
  for (const banned of ["pi-ai", "pi-agent", "pi-session", "pi-runtime", "cst-kit", "cst-server"]) {
    assert.equal(normalDepsOf("cst-desktop").has(banned), false, `cst-desktop 不得直接依赖 ${banned}`);
  }
  const imageDeps = normalDepsOf("cst-image");
  for (const dep of imageDeps.keys()) {
    assert.ok(
      !dep.startsWith("pi-") &&
        !dep.startsWith("cst-") &&
        !dep.startsWith("gpui") &&
        !dep.startsWith("windows") &&
        dep !== "tokio" &&
        dep !== "reqwest",
      `cst-image 保持纯图像边界，不得依赖 ${dep}`,
    );
  }
  const captureDeps = normalDepsOf("cst-capture");
  const allowedCaptureWorkspaceDeps = new Set(["cst-os", "cst-image"]);
  for (const dep of captureDeps.keys()) {
    assert.ok(
      !dep.startsWith("pi-") &&
        !dep.startsWith("gpui") &&
        (!dep.startsWith("cst-") || allowedCaptureWorkspaceDeps.has(dep)),
      `cst-capture 仅允许依赖 cst-os 与 cst-image，不得越界依赖 ${dep}`,
    );
  }
});

test("根 Cargo.toml：xtask 与 cst-e2e 不在 default-members，dev profile 优化配置与 float_roundtrip 锁定 (ADR-009)", () => {
  const cargo = readText("Cargo.toml");
  const defaultMembers = cargo.match(/default-members\s*=\s*\[([\s\S]*?)\]/)?.[1] || "";
  assert.equal(defaultMembers.includes("crates/xtask"), false, "xtask 不应纳入 workspace.default-members");
  assert.equal(defaultMembers.includes("crates/cst-e2e"), false, "cst-e2e 不应纳入 workspace.default-members");
  assert.match(cargo, /\[profile\.dev\][\s\S]*?opt-level\s*=\s*1[\s\S]*?debug\s*=\s*0/);
  assert.match(cargo, /\[profile\.dev\.package\."\* "\]|\[profile\.dev\.package\."\*"]\r?\nopt-level\s*=\s*2/);
  const kitDeps = normalDepsOf("cst-kit");
  assert.match(kitDeps.get("serde_json") || "", /float_roundtrip/, "cst-kit 必须保持 serde_json float_roundtrip 特性");
});

test("cst-e2e 隔离边界：零反向依赖且 default 特性为空", () => {
  const e2eCargo = readText("crates/cst-e2e/Cargo.toml");
  assert.match(e2eCargo, /^default\s*=\s*\[\s*\]/m, "cst-e2e 的 default 特性必须为空以隔离重型依赖");
  for (const entry of fs.readdirSync(path.join(root, "crates"), { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name === "cst-e2e") continue;
    const manifestPath = path.join(root, "crates", entry.name, "Cargo.toml");
    if (!fs.existsSync(manifestPath)) continue;
    const text = fs.readFileSync(manifestPath, "utf8");
    assert.equal(
      /\bcst-e2e\b/.test(text),
      false,
      `生产包 crates/${entry.name} 不得依赖 cst-e2e`,
    );
  }
});

test("工作区零 WizTree 依赖且 Drop 实现不调用 block_on", () => {
  const lock = readText("Cargo.lock").toLowerCase();
  assert.equal(lock.includes("wiztree"), false, "Cargo.lock 不得出现 wiztree");

  const violations = [];
  for (const file of walkFiles("crates", [".rs"])) {
    if (file.includes(`${path.sep}tests${path.sep}`)) continue;
    const text = fs.readFileSync(file, "utf8");
    const matches = text.matchAll(/impl(?:<[^>]*>)?\s+Drop\s+for\s+[^{]+\{([\s\S]*?)^\}/gm);
    for (const m of matches) {
      if (/\bblock_on\s*\(/.test(m[1])) {
        violations.push(path.relative(root, file));
      }
    }
  }
  assert.deepEqual(violations, [], `Drop 实现禁止调用 block_on: ${violations.join(", ")}`);
});

test("Web 前端 app/data/ 保持单向依赖，不反向导入 routes 或视图层", () => {
  const violations = [];
  for (const file of walkFiles("src/web/frontend/app/data", [".ts", ".tsx"])) {
    if (file.endsWith(".test.ts")) continue;
    const text = fs.readFileSync(file, "utf8");
    for (const m of text.matchAll(/from\s+["']([^"']+)["']/g)) {
      const target = m[1];
      if (/^\.\.\/(routes|shell|settings|conversation|cards|palette|auth)\//.test(target)) {
        violations.push(`${path.relative(root, file)} -> ${target}`);
      }
    }
  }
  assert.deepEqual(violations, [], `app/data 不得反向依赖上层模块: ${violations.join("; ")}`);
});
