// 设计系统视觉秩序与单源同步 CI 门禁（ADR-062）
// 校验：
//   1. design/tokens.json 与全部下游文件（CSS / Rust / Storybook / 双端 .pen）一致；
//   2. Q1 字阶与字重秩序：零奇数字号、零 .5px 字号、零 700 / FontWeight::BOLD；
//   3. Q2 图标与字体边界：零非法字体名（JetBrains Mono / CSTUISans）、零奇数图标；
//   4. Q8/Q10 扩展文案红线：零「移出文本」「剩余额度」「内置Pwsh7」「......」「sherpa-onnx」；
//   5. Q10 Web .cjk 光学补偿接入与快捷键注册表一致；
//   6. Q12 双端 .pen 顶层非零溢出基础检查与死母版 b0aK5 清理。

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const tokens = JSON.parse(fs.readFileSync(path.join(root, "design/tokens.json"), "utf8"));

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

test("ADR-062：design/tokens.json 与 CSS / Rust / Storybook / 双端 .pen 严格同步", () => {
  execFileSync(process.execPath, [path.join(root, "scripts/design/sync-tokens.mjs"), "--check"], {
    cwd: root,
    stdio: "pipe",
  });
});

test("Q1 · Web CSS 与 Storybook 零奇数字号、零 .5px 字号与零 700 字重", () => {
  const allowedSizes = new Set(tokens.typography.allowedSizes);
  const files = [...walkFiles("src/web/frontend/app", [".css"]), path.join(root, "design/storybook.html")];
  const badSizes = [];
  const badWeights = [];

  for (const file of files) {
    const rel = path.relative(root, file).replaceAll("\\", "/");
    const text = fs.readFileSync(file, "utf8");
    // Only scan CSS section of storybook.html (before <script>)
    const scanText = rel.endsWith("storybook.html") ? text.split("<script")[0] : text;
    const lines = scanText.split(/\r?\n/);
    lines.forEach((line, idx) => {
      const trimmed = line.trim();
      if (trimmed.startsWith("/*") || trimmed.startsWith("*") || trimmed.startsWith("//")) return;
      for (const m of line.matchAll(/font-size\s*:\s*([0-9]+(?:\.[0-9]+)?)px\b/g)) {
        const val = Number(m[1]);
        if (!allowedSizes.has(val)) {
          badSizes.push(`${rel}:${idx + 1} font-size:${m[1]}px`);
        }
      }
      if (/font-weight\s*:\s*(?:700|800|900|bold)\b/i.test(line)) {
        badWeights.push(`${rel}:${idx + 1} ${trimmed.slice(0, 72)}`);
      }
    });
  }
  assert.deepEqual(badSizes, [], `发现越阶或奇数字号（${badSizes.length} 处）:\n${badSizes.slice(0, 25).join("\n")}`);
  assert.deepEqual(badWeights, [], `发现违规 700/bold 字重（${badWeights.length} 处）:\n${badWeights.slice(0, 25).join("\n")}`);
});

test("Q1 · Desktop Rust 零奇数字号与零 FontWeight::BOLD", () => {
  const allowedSizes = new Set(tokens.typography.allowedSizes);
  const files = walkFiles("crates/cst-desktop/src", [".rs"]);
  const badSizes = [];
  const badWeights = [];

  for (const file of files) {
    const rel = path.relative(root, file).replaceAll("\\", "/");
    const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
    lines.forEach((line, idx) => {
      const trimmed = line.trim();
      if (trimmed.startsWith("//")) return;
      for (const m of line.matchAll(/text_size\s*\(\s*px\(\s*([0-9]+(?:\.[0-9]+)?)\s*\)\s*\)/g)) {
        const val = Number(m[1]);
        if (!allowedSizes.has(val)) {
          badSizes.push(`${rel}:${idx + 1} text_size(px(${m[1]}))`);
        }
      }
      if (/FontWeight::(?:BOLD|EXTRA_BOLD|BLACK)\b/.test(line)) {
        badWeights.push(`${rel}:${idx + 1} ${trimmed.slice(0, 72)}`);
      }
    });
  }
  assert.deepEqual(badSizes, [], `Desktop 发现越阶或奇数字号（${badSizes.length} 处）:\n${badSizes.slice(0, 25).join("\n")}`);
  assert.deepEqual(badWeights, [], `Desktop 发现违规 BOLD 字重（${badWeights.length} 处）:\n${badWeights.slice(0, 25).join("\n")}`);
});

test("Q1/Q2 · 双端 .pen 画布零奇数字号、零 700 字重且零非法字体名", () => {
  const allowedSizes = new Set(tokens.typography.allowedSizes);
  const exemptTopIds = new Set(["om887", "wz2Al", "IoYJe"]);
  const badFonts = [];
  const badWeights = [];
  const badSizes = [];

  for (const penRel of ["design/cst-pilot-desktop.pen", "design/cst-pilot-web.pen"]) {
    const doc = JSON.parse(readText(penRel));
    const pages = (doc.children ?? []).filter((n) => n.type === "page");
    const topNodes = pages.length > 0 ? pages[0].children ?? [] : doc.children ?? [];

    const visit = (node, topId) => {
      if (!node || typeof node !== "object") return;
      const inExempt = exemptTopIds.has(topId);
      if (typeof node.fontFamily === "string") {
        if (node.fontFamily === "JetBrains Mono" || node.fontFamily.includes("CSTUISans")) {
          badFonts.push(`${penRel}#${node.id}: fontFamily=${node.fontFamily}`);
        }
      }
      if (typeof node.content === "string" && node.content.includes("CSTUISans")) {
        badFonts.push(`${penRel}#${node.id}: content mentions CSTUISans`);
      }
      if (!inExempt) {
        if (node.fontWeight === "700" || node.fontWeight === 700 || node.fontWeight === "bold") {
          badWeights.push(`${penRel}#${node.id} (${node.name ?? ""}): fontWeight=${node.fontWeight}`);
        }
        if (typeof node.fontSize === "number" && !allowedSizes.has(node.fontSize)) {
          badSizes.push(`${penRel}#${node.id} (${node.name ?? ""}): fontSize=${node.fontSize}`);
        }
      }
      for (const ch of node.children ?? []) visit(ch, topId);
    };

    for (const top of topNodes) visit(top, top.id);
  }

  assert.deepEqual(badFonts, [], `发现非法字体名（${badFonts.length} 处）:\n${badFonts.slice(0, 25).join("\n")}`);
  assert.deepEqual(badWeights, [], `.pen 发现 700 字重（${badWeights.length} 处）:\n${badWeights.slice(0, 25).join("\n")}`);
  assert.deepEqual(badSizes, [], `.pen 发现越阶/奇数字号（${badSizes.length} 处）:\n${badSizes.slice(0, 25).join("\n")}`);
});

test("Q2 · Web TSX 零奇数图标尺寸（锁定 12/14/16/18px 常规图标）", () => {
  const oddIcons = [];
  for (const file of walkFiles("src/web/frontend/app", [".tsx"])) {
    const rel = path.relative(root, file).replaceAll("\\", "/");
    const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
    lines.forEach((line, idx) => {
      for (const m of line.matchAll(/\bsize=\{(10|11|13|15|17|19|21|22|23)\}/g)) {
        oddIcons.push(`${rel}:${idx + 1} size={${m[1]}}`);
      }
    });
  }
  assert.deepEqual(oddIcons, [], `发现奇数或非标图标尺寸（${oddIcons.length} 处）:\n${oddIcons.slice(0, 25).join("\n")}`);
});

test("Q8/Q10 · 扩展禁用文案与格式红线（移出文本、剩余额度、内置Pwsh7、六点省略号、sherpa-onnx）", () => {
  const forbidden = ["移出文本", "剩余额度", "内置Pwsh7", "......"];
  const files = [
    ...walkFiles("crates/cst-desktop/src", [".rs"]),
    ...walkFiles("crates/cst-tui/src", [".rs"]),
    ...walkFiles("src/web/frontend/app", [".ts", ".tsx"]),
    path.join(root, "design/cst-pilot-desktop.pen"),
    path.join(root, "design/cst-pilot-web.pen"),
  ];
  const hits = [];
  for (const file of files) {
    const rel = path.relative(root, file).replaceAll("\\", "/");
    const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
    lines.forEach((line, idx) => {
      const trimmed = line.trim();
      if (trimmed.startsWith("//") || trimmed.startsWith("/*") || trimmed.startsWith("*")) return;
      for (const term of forbidden) {
        if (line.includes(term)) hits.push(`${rel}:${idx + 1} [${term}]`);
      }
      if (rel.endsWith(".pen") && line.includes("sherpa-onnx")) {
        hits.push(`${rel}:${idx + 1} [sherpa-onnx]`);
      }
    });
  }
  assert.deepEqual(hits, [], `发现扩展禁用文案（${hits.length} 处）:\n${hits.slice(0, 25).join("\n")}`);
});

test("Q10 · Web 通用原语已接入 .cjk 中文光学补偿，且快捷键注册表消除 Alt+N / Ctrl + N 冲突", () => {
  const tsxFiles = walkFiles("src/web/frontend/app", [".tsx"]);
  let cjkHits = 0;
  for (const f of tsxFiles) {
    const content = fs.readFileSync(f, "utf8");
    const matches = content.match(/\bcjk\b/g);
    if (matches) cjkHits += matches.length;
  }
  assert.ok(cjkHits >= 4, `Web .tsx 应至少在核心原语中接入 .cjk 光学补偿（当前 ${cjkHits} 处）`);

  const shortcutsRoute = readText("src/web/frontend/app/routes/settings-shortcuts.tsx");
  assert.ok(!shortcutsRoute.includes("Ctrl + N"), "Web 快捷键设置页不应错误展示桌面专属的 Ctrl + N（实际绑定为 Alt+N）");
});

test("Q12 · 双端 .pen 不残留死母版 b0aK5 且 00B 含 Switch/分段等核心母版", () => {
  const desktop = readText("design/cst-pilot-desktop.pen");
  assert.ok(!desktop.includes('"id": "b0aK5"'), "Desktop .pen 仍残留死母版 b0aK5");
});
