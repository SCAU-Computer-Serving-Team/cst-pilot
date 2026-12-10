import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = process.env.CST_AUDIT_ROOT || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

function readText(rel) {
  return fs.readFileSync(path.join(root, rel), "utf8");
}

function extractEnumVariants(source, enumName) {
  const re = new RegExp(`pub\\s+enum\\s+${enumName}\\s*\\{([\\s\\S]*?)\\n\\}`, "m");
  const body = source.match(re)?.[1];
  assert.ok(body, `无法解析枚举 ${enumName}`);
  const variants = [];
  let depth = 0;
  for (const rawLine of body.split(/\r?\n/)) {
    const line = rawLine.replace(/\/\/.*$/, "").trim();
    if (!line || line.startsWith("#[")) continue;
    if (depth === 0) {
      const m = line.match(/^([A-Z][A-Za-z0-9_]*)\b/);
      if (m) variants.push(m[1]);
    }
    for (const ch of line) {
      if (ch === "{") depth += 1;
      else if (ch === "}") depth -= 1;
    }
  }
  return variants.sort();
}

function extractRustConstStrings(source, constName) {
  const re = new RegExp(`pub\\s+const\\s+${constName}[^=]*=\\s*&\\[([\\s\\S]*?)\\];`, "m");
  const body = source.match(re)?.[1];
  assert.ok(body, `无法解析常量 ${constName}`);
  return [...body.matchAll(/"([^"]+)"/g)].map((m) => m[1]).sort();
}

function extractWebRoutesFromTs(routesTs) {
  const routes = [];
  const stack = [];
  for (const rawLine of routesTs.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("//")) continue;
    const routeMatch = line.match(/^route\(\s*"([^"]+)"\s*,/);
    if (routeMatch) {
      const seg = routeMatch[1];
      const prefix = stack.filter(Boolean).join("/");
      const full = prefix ? `/${prefix}/${seg}` : `/${seg}`;
      routes.push(full);
      if (line.endsWith("[")) {
        stack.push(seg);
      }
      continue;
    }
    if (/^index\(/.test(line)) {
      const prefix = stack.filter(Boolean).join("/");
      routes.push(prefix ? `/${prefix}` : "/");
      continue;
    }
    if (/^layout\(/.test(line) && line.endsWith("[")) {
      stack.push("");
      continue;
    }
    if (line.startsWith("]),") || line === "])") {
      stack.pop();
    }
  }
  return [...new Set(routes)].sort();
}

test("L0 界面树门禁：Web routes.ts 与 cst-e2e WEB_ROUTES 严格 1:1 匹配", () => {
  const webRoutes = extractWebRoutesFromTs(readText("src/web/frontend/app/routes.ts"));
  const uiTreeRs = readText("crates/cst-e2e/src/ui_tree.rs");
  const registered = extractRustConstStrings(uiTreeRs, "WEB_ROUTES");
  assert.deepEqual(
    registered,
    webRoutes,
    "src/web/frontend/app/routes.ts 新增或变更了路由，请同步更新 crates/cst-e2e/src/ui_tree.rs 的 WEB_ROUTES",
  );
});

test("L0 界面树门禁：桌面 ShellRoute / SettingsCategory 与 TUI TuiPopup 与 cst-e2e 登记表一致", () => {
  const uiTreeRs = readText("crates/cst-e2e/src/ui_tree.rs");

  const shellRoutes = extractEnumVariants(readText("crates/cst-desktop/src/shell/sidebar.rs"), "ShellRoute");
  const registeredShellRoutes = extractRustConstStrings(uiTreeRs, "DESKTOP_SHELL_ROUTES");
  assert.deepEqual(registeredShellRoutes, shellRoutes, "Desktop ShellRoute 与 DESKTOP_SHELL_ROUTES 不一致");

  const settingsTabs = extractEnumVariants(readText("crates/cst-desktop/src/settings/mod.rs"), "SettingsCategory");
  const registeredTabs = extractRustConstStrings(uiTreeRs, "DESKTOP_SETTINGS_TABS");
  assert.deepEqual(registeredTabs, settingsTabs, "Desktop SettingsCategory 与 DESKTOP_SETTINGS_TABS 不一致");

  const tuiPopups = extractEnumVariants(readText("crates/cst-tui/src/commands.rs"), "TuiPopup");
  const registeredPopups = extractRustConstStrings(uiTreeRs, "TUI_POPUPS");
  assert.deepEqual(registeredPopups, tuiPopups, "TUI TuiPopup 与 TUI_POPUPS 不一致");
});

test("桌面集成测试的 HTTP/SSE 场景统一由 cst-e2e 驱动", () => {
  const testDir = path.join(root, "crates/cst-desktop/tests");
  for (const file of fs.readdirSync(testDir, { recursive: true })) {
    if (!file.endsWith(".rs")) continue;
    assert.doesNotMatch(
      fs.readFileSync(path.join(testDir, file), "utf8"),
      /\bTcpListener\s*::\s*bind\s*\(/,
      `${file} 应使用 cst-e2e 的真实 RunningServer 测试 HTTP/SSE 场景`,
    );
  }
});
