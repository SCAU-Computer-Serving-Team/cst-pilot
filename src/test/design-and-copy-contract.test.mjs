import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";

const root = process.env.CST_AUDIT_ROOT || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

function readText(rel) {
  return fs.readFileSync(path.join(root, rel), "utf8");
}

function walkFiles(relDir, exts) {
  const base = path.join(root, relDir);
  if (!fs.existsSync(base)) return [];
  const out = [];
  const visit = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (["node_modules", "build", "target", "tests", "__tests__"].includes(entry.name)) continue;
        visit(full);
      } else if (exts.some((ext) => entry.name.endsWith(ext)) && !entry.name.includes(".test.")) {
        out.push(full);
      }
    }
  };
  visit(base);
  return out;
}

test("Storybook 语音演示与输入框保持相同的重复字符删除边界", () => {
  const storybook = readText("design/storybook.html");
  assert.match(storybook, /整理模型<\/span>[\s\S]{0,650}>测试连接<\/span>/);
  const demo = storybook.split('id: "motion-voice-input"')[1];
  const handler = demo.match(/editorEl\.addEventListener\("input", \(\) => \{[\s\S]*?\n {6}\}\);/)[0];
  for (const [prev, next, expected] of [[1, 0, "polishing"], [1, 1, "idle"], [6, 5, "idle"], [6, 6, "polishing"]]) {
    const noop = () => {};
    const ctx = {
      editorEl: { addEventListener: (_, fn) => fn() },
      prevPlainText: "哈".repeat(7),
      prevSelection: { start: prev, end: prev },
      fsm: { kind: "polishing", span: { start: 1, end: 6, expectedText: "哈".repeat(5) } },
      getPlainText: () => "哈".repeat(6),
      getCaretRange: () => ({ start: next, end: next }),
      clearSims: noop, updateReadout: noop, logAction: noop,
      renderEditorWithSpan: noop, renderPlainEditor: noop, applyUiState: noop,
    };
    runInNewContext(handler, ctx);
    assert.equal(ctx.fsm.kind, expected, `caret ${prev} -> ${next}`);
  }
});

test("录音图注和两个演示保留截停前识别的文本", () => {
  for (const surface of ["desktop", "web"]) {
    const pen = readText(`design/cst-pilot-${surface}.pen`);
    assert.doesNotMatch(pen, /取消丢弃|(?:声波|采音轨)与 ×/);
    assert.match(pen, /■ 停止并保留文本/);
  }
  const story = readText("design/storybook.html");
  assert.match(story, /inputEl\.readOnly = nextMode === "recording" \|\| nextMode === "flushing"/);
  assert.match(story, /trimmed === DEMO_RAW_CHUNKS\.at\(-1\)\.text \? DEMO_POLISHED : trimmed/);
  const source = story.slice(story.indexOf("let beforeVoiceEdit = null;"), story.indexOf("const submitDemo = () =>", story.indexOf("let beforeVoiceEdit = null;")));
  const events = {};
  const inputEl = {
    addEventListener: (name, listener) => { events[name] = listener; },
    value: "左原稿右", selectionStart: 0, selectionEnd: 0,
  };
  let mode = "polishing";
  const voiceAnchor = { prefix: "左", raw: "原稿", suffix: "右" };
  runInNewContext(source, {
    inputEl, voiceAnchor, voiceRail: { getState: () => mode },
    setVoiceMode: (next) => { mode = next; }, slashOpen: false, syncInputHeight() {},
  });
  events.beforeinput();
  inputEl.value = "新左原稿右";
  inputEl.selectionStart = inputEl.selectionEnd = 1;
  events.input();
  assert.equal(voiceAnchor.prefix, "新左");
  assert.equal(mode, "polishing");
  inputEl.selectionStart = inputEl.selectionEnd = 3;
  events.beforeinput();
  inputEl.value = "新左原改稿右";
  events.input();
  assert.equal(mode, "idle");
  assert.match(story, /voiceAnchor\.raw === fullVoiceSample/);
});

function parseHexRgb(hex) {
  const h = hex.replace("#", "");
  return [Number.parseInt(h.slice(0, 2), 16), Number.parseInt(h.slice(2, 4), 16), Number.parseInt(h.slice(4, 6), 16)];
}

function relativeLuminance(hex) {
  const [r, g, b] = parseHexRgb(hex).map((c) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(fg, bg) {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

test("Storybook 全部 28 项静态非颜色变量与 desktop.pen 精确一致且无未定义静态变量", () => {
  const desktopPen = JSON.parse(readText("design/cst-pilot-desktop.pen"));
  const storybook = readText("design/storybook.html");
  const penNonColor = Object.fromEntries(
    Object.entries(desktopPen.variables)
      .filter(([, def]) => def.type === "number")
      .map(([k, def]) => [k, `${def.value}px`]),
  );
  assert.equal(Object.keys(penNonColor).length, 28);

  const lightBlock = storybook.match(/\[data-theme="light"\]\s*\{([\s\S]*?)\n\s*\}/)?.[1] || "";
  assert.ok(lightBlock, "storybook.html 缺少 light 变量块");
  const staticSection = lightBlock.split("/* --- B.")[0];
  const sbStaticVars = Object.fromEntries(
    [...staticSection.matchAll(/--([\w-]+):\s*([^;]+);/g)].map(([, k, v]) => [k, v.trim()]),
  );
  const penKeys = new Set(Object.keys(desktopPen.variables));
  const extraStatic = Object.keys(sbStaticVars).filter((k) => !penKeys.has(k));
  assert.deepEqual(extraStatic, [], `storybook.html 静态段包含 .pen 未定义变量: ${extraStatic.join(", ")}`);

  const rootBlock = storybook.match(/\n\s*:root\s*\{([\s\S]*?)\n\s*\}/)?.[1] || "";
  assert.ok(rootBlock, "storybook.html 缺少 :root 变量块");
  const rootStatic = rootBlock.split("/* --- B.")[0];
  const sbRootStaticVars = Object.fromEntries(
    [...rootStatic.matchAll(/--([\w-]+):\s*([^;]+);/g)].map(([, k, v]) => [k, v.trim()]),
  );
  const missingNonColor = [];
  for (const [k, expected] of Object.entries(penNonColor)) {
    if (sbRootStaticVars[k] !== expected) missingNonColor.push(`${k}: expected=${expected} actual=${sbRootStaticVars[k]}`);
  }
  const extraRootStatic = Object.keys(sbRootStaticVars).filter((k) => !penKeys.has(k));
  assert.deepEqual(
    { missingNonColor, extraRootStatic },
    { missingNonColor: [], extraRootStatic: [] },
    "storybook.html :root Section A 与 desktop.pen 21 项非颜色静态变量不一致",
  );
});

test("Storybook @agent-index 列出的全部母版 ID 在 cst-pilot-desktop.pen 中存在且为 reusable", () => {
  const desktopPen = JSON.parse(readText("design/cst-pilot-desktop.pen"));
  const storybook = readText("design/storybook.html");
  const map = new Map();
  const visit = (n) => {
    if (n?.id) map.set(n.id, n);
    for (const c of n?.children ?? []) visit(c);
  };
  visit(desktopPen);

  const idx = storybook.match(/@agent-index:start([\s\S]*?)@agent-index:end/)?.[1] || "";
  const issues = [];
  for (const line of idx.split(/\r?\n/)) {
    const m = line.match(/^\s{4}[\w-]+\s+\|[^|]+\|\s*([A-Za-z0-9, ]+?)\s*\|/);
    if (!m) continue;
    const raw = m[1].trim();
    if (raw.startsWith("(")) continue;
    for (const id of raw.split(",").map((s) => s.trim()).filter(Boolean)) {
      const node = map.get(id);
      if (!node) issues.push(`${id}: 不存在于 desktop.pen`);
      else if (!node.reusable) issues.push(`${id}: 非 reusable 母版 (${node.name})`);
    }
  }
  assert.deepEqual(issues, []);
});

test("cst-desktop/src/theme/generated_tokens.rs 间距、圆角、固定盒高、图标与字号常量与 desktop.pen 对齐", () => {
  const penVars = JSON.parse(readText("design/cst-pilot-desktop.pen")).variables;
  const genRs = readText("crates/cst-desktop/src/theme/generated_tokens.rs");
  const expectedMap = [
    ["pub const SPACE_MICRO: Pixels = px(", "space-micro"],
    ["pub const SPACE_TIGHT: Pixels = px(", "space-tight"],
    ["pub const SPACE_DETAIL: Pixels = px(", "space-detail"],
    ["pub const SPACE_INLINE: Pixels = px(", "space-inline"],
    ["pub const SPACE_COMPONENT: Pixels = px(", "space-component"],
    ["pub const SPACE_SECTION: Pixels = px(", "space-section"],
    ["pub const SPACE_GROUP: Pixels = px(", "space-group"],
    ["pub const RADIUS_CONTROL: Pixels = px(", "radius-control"],
    ["pub const RADIUS_ROW: Pixels = px(", "radius-row"],
    ["pub const RADIUS_SPECIAL: Pixels = px(", "radius-special"],
    ["pub const RADIUS_FULL: Pixels = px(", "radius-full"],
    ["pub const H_INLINE: Pixels = px(", "h-inline"],
    ["pub const H_COMPACT: Pixels = px(", "h-compact"],
    ["pub const H_CONTROL: Pixels = px(", "h-control"],
    ["pub const H_FIELD: Pixels = px(", "h-field"],
    ["pub const H_HEADER: Pixels = px(", "h-header"],
    ["pub const ICON_XS: Pixels = px(", "icon-xs"],
    ["pub const ICON_SM: Pixels = px(", "icon-sm"],
    ["pub const ICON_MD: Pixels = px(", "icon-md"],
    ["pub const ICON_LG: Pixels = px(", "icon-lg"],
    ["pub const FONT_CAPTION: Pixels = px(", "font-caption"],
    ["pub const FONT_UI: Pixels = px(", "font-ui"],
    ["pub const FONT_BODY: Pixels = px(", "font-body"],
    ["pub const FONT_HEADING: Pixels = px(", "font-heading"],
    ["pub const FONT_TITLE: Pixels = px(", "font-title"],
    ["pub const FONT_DISPLAY: Pixels = px(", "font-display"],
    ["pub const FONT_KPI: Pixels = px(", "font-kpi"],
    ["pub const FONT_HERO: Pixels = px(", "font-hero"],
  ];
  for (const [prefix, penKey] of expectedMap) {
    const val = penVars[penKey]?.value;
    assert.ok(val !== undefined, `desktop.pen 缺少 ${penKey}`);
    const needle = `${prefix}${val}.0);`;
    assert.ok(genRs.includes(needle), `generated_tokens.rs 缺少与 ${penKey}=${val}px 匹配的常量：${needle}`);
  }
});

test("DESIGN.md WCAG AA：主要正文与交互控件色对在浅深双态下满足 >= 4.5:1", () => {
  const penVars = JSON.parse(readText("design/cst-pilot-desktop.pen")).variables;
  const requiredPairs = [
    ["text-primary", "bg-workspace"],
    ["text-primary", "bg-shell"],
    ["text-primary", "bg-surface"],
    ["text-secondary", "bg-workspace"],
    ["text-secondary", "bg-surface"],
    ["text-muted", "bg-workspace"],
    ["text-on-accent", "accent-solid"],
    ["text-on-accent", "status-danger-solid"],
    ["accent-ink", "bg-workspace"],
    ["status-success", "bg-workspace"],
    ["status-success", "bg-surface"],
  ];
  for (const mode of ["light", "dark"]) {
    const get = (k) => {
      const v = penVars[k].value;
      return Array.isArray(v) ? v.find((x) => x.theme.mode === mode).value : v;
    };
    for (const [fg, bg] of requiredPairs) {
      const r = contrastRatio(get(fg), get(bg));
      assert.ok(r >= 4.5, `${mode}: ${fg}(${get(fg)}) / ${bg}(${get(bg)}) 对比度 ${r.toFixed(2)} < 4.5`);
    }
  }
});

test("DESIGN.md 唯一术语表与文案语气：界面源码无禁用混称且无中文感叹号", () => {
  const forbiddenTerms = [
    "聊天室",
    "新提问",
    "推理深度",
    "思考预算",
    "历史图谱",
    "克隆对话",
    "解锁码",
    "BitLocker 密钥串",
    "供应商",
    "模型服务",
    "额度点",
  ];
  const uiFiles = [
    ...walkFiles("crates/cst-desktop/src", [".rs"]),
    ...walkFiles("crates/cst-tui/src", [".rs"]),
    ...walkFiles("crates/cst-client/src", [".rs"]),
    ...walkFiles("crates/cst-server/src", [".rs"]),
    ...walkFiles("src/web/frontend/app", [".ts", ".tsx"]),
    path.join(root, "design/cst-pilot-desktop.pen"),
    path.join(root, "design/cst-pilot-web.pen"),
  ];
  const termHits = [];
  const bangHits = [];
  for (const file of uiFiles) {
    const rel = path.relative(root, file).replaceAll("\\", "/");
    const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
    lines.forEach((line, idx) => {
      const trimmed = line.trim();
      if (trimmed.startsWith("//") || trimmed.startsWith("/*") || trimmed.startsWith("*")) return;
      for (const term of forbiddenTerms) {
        if (line.includes(term)) termHits.push(`${rel}:${idx + 1} [${term}]`);
      }
      if (/"[^"]*[\u4e00-\u9fff][^"]*！"/.test(line) && !/。，、：；！？/.test(line)) {
        bangHits.push(`${rel}:${idx + 1}: ${trimmed.slice(0, 80)}`);
      }
    });
  }
  assert.deepEqual(termHits, [], `发现 DESIGN.md 禁用术语混称: ${termHits.join(", ")}`);
  assert.deepEqual(bangHits, [], `发现界面文案中文感叹号: ${bangHits.join(", ")}`);
});

test("DESIGN.md 动效红线与双端设置页分类对齐", () => {
  const easeInHits = [];
  for (const file of walkFiles("src/web/frontend/app", [".css"])) {
    const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
    lines.forEach((line, idx) => {
      const t = line.trim();
      if (t.startsWith("/*") || t.startsWith("*")) return;
      if (/\bease-in\b(?!-out)/.test(line)) easeInHits.push(`${path.relative(root, file)}:${idx + 1}`);
    });
  }
  assert.deepEqual(easeInHits, [], `Web CSS 禁用裸 ease-in 缓动: ${easeInHits.join(", ")}`);

  const desktopSettings = readText("crates/cst-desktop/src/settings/mod.rs");
  const webRoutes = readText("src/web/frontend/app/routes.ts");
  for (const file of ["routes/settings-general.tsx", "routes/settings-services.tsx", "routes/settings-models.tsx", "routes/settings-tools.tsx", "routes/settings-capture.tsx", "routes/settings-voice.tsx", "routes/settings-shortcuts.tsx"]) {
    assert.ok(webRoutes.includes(file), `Web routes.ts 缺少 ${file}`);
  }
  for (const variant of ["General", "Providers", "Preferences", "Tools", "Capture", "Voice", "Shortcuts"]) {
    assert.ok(desktopSettings.includes(`SettingsCategory::${variant}`), `cst-desktop 缺少 SettingsCategory::${variant}`);
  }
});
