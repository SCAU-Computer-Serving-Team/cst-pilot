import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const appDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(appDir, "../../../..");

interface PenVariable {
	type: string;
	value: string | number | Array<{ value: string; theme?: { mode?: string } }>;
}

function normalizeLf(text: string): string {
	return text.replace(/\r\n/g, "\n");
}

function parseCssBlock(css: string, anchor: string): Map<string, string> {
	const start = css.indexOf(anchor);
	assert.notEqual(start, -1, `tokens.css 缺少规则块：${anchor}`);
	const openBrace = css.indexOf("{", start);
	assert.notEqual(openBrace, -1, `规则块未闭合：${anchor}`);
	let depth = 0;
	let end = -1;
	for (let i = openBrace; i < css.length; i++) {
		if (css[i] === "{") depth++;
		else if (css[i] === "}") {
			depth--;
			if (depth === 0) {
				end = i;
				break;
			}
		}
	}
	assert.notEqual(end, -1, `规则块括号不匹配：${anchor}`);
	const body = css.slice(openBrace + 1, end);
	const map = new Map<string, string>();
	for (const match of body.matchAll(/--([a-z0-9-]+)\s*:\s*([^;]+);/gi)) {
		map.set(match[1], match[2].trim());
	}
	return map;
}

test("tokens.css 完整且精确同步 design/cst-pilot-web.pen 全部 50 项静态基础令牌", () => {
	const pen = JSON.parse(readFileSync(resolve(repoRoot, "design/cst-pilot-web.pen"), "utf8")) as {
		variables: Record<string, PenVariable>;
	};
	const css = normalizeLf(readFileSync(resolve(appDir, "tokens.css"), "utf8"));
	const rootVars = parseCssBlock(css, ":root {");
	const lightVars = parseCssBlock(css, ':root,\n:root[data-theme="light"]');
	const darkVars = parseCssBlock(css, ':root[data-theme="dark"]');
	const systemDarkBlockStart = css.indexOf("@media (prefers-color-scheme: dark)");
	assert.notEqual(systemDarkBlockStart, -1, "tokens.css 缺少 system 深色媒体查询");
	const systemDarkVars = parseCssBlock(css.slice(systemDarkBlockStart), ':root[data-theme="system"]');

	const entries = Object.entries(pen.variables);
	assert.equal(entries.length, 50, "cst-pilot-web.pen 静态变量数应为 50 项");

	for (const [name, spec] of entries) {
		if (spec.type === "number") {
			const expected = `${spec.value}px`;
			assert.equal(rootVars.get(name), expected, `数值令牌 --${name} 未对齐`);
		} else if (typeof spec.value === "string") {
			assert.equal(lightVars.get(name)?.toUpperCase(), spec.value.toUpperCase(), `固定色令牌 --${name} 浅色未对齐`);
			assert.equal(darkVars.get(name)?.toUpperCase(), spec.value.toUpperCase(), `固定色令牌 --${name} 深色未对齐`);
			assert.equal(
				systemDarkVars.get(name)?.toUpperCase(),
				spec.value.toUpperCase(),
				`固定色令牌 --${name} system 深色未对齐`,
			);
		} else if (Array.isArray(spec.value)) {
			const light = spec.value.find((item) => item.theme?.mode === "light")?.value;
			const dark = spec.value.find((item) => item.theme?.mode === "dark")?.value;
			assert.ok(light && dark, `双态色令牌 --${name} 缺少浅深定义`);
			assert.equal(lightVars.get(name)?.toUpperCase(), light.toUpperCase(), `色令牌 --${name} 浅色未对齐`);
			assert.equal(darkVars.get(name)?.toUpperCase(), dark.toUpperCase(), `色令牌 --${name} 深色未对齐`);
			assert.equal(
				systemDarkVars.get(name)?.toUpperCase(),
				dark.toUpperCase(),
				`色令牌 --${name} system 深色未对齐`,
			);
		}
	}

	assert.deepEqual([...darkVars.entries()], [...systemDarkVars.entries()], "dark 与 system 深色变量块必须逐项一致");
});

test("tokens.css 注册全部 calc() 时长 @property 并包含减少动态与减少透明度降级", () => {
	const css = normalizeLf(readFileSync(resolve(appDir, "tokens.css"), "utf8"));
	const rootVars = parseCssBlock(css, ":root {");
	for (const [name, value] of rootVars.entries()) {
		if (value.includes("var(--motion-scale)") || /^var\(--(fast|normal|slow)\)$/.test(value)) {
			assert.ok(
				new RegExp(`@property\\s+--${name}\\s*\\{\\s*syntax:\\s*"<time>"`).test(css),
				`动效时长令牌 --${name} 缺少 @property <time> 注册`,
			);
		}
	}
	assert.ok(css.includes("@media (prefers-reduced-transparency: reduce)"), "缺少减少透明度降级媒体查询");
	assert.ok(css.includes(":root[data-theme] {\n    --motion-scale: 0;"), "缺少高特异性减少动态 --motion-scale 归零");

	const darkVars = parseCssBlock(css, ':root[data-theme="dark"]');
	assert.equal(darkVars.get("overlay"), "var(--bg-glass)", "深色 --overlay 应使用 --bg-glass 避免与悬停底色冲突");
	assert.match(
		darkVars.get("glass-blur-2") ?? "",
		/brightness\(/,
		"深色 --glass-blur-2 需抑制高亮度底层透出，保持浮层深于分隔线与悬停底色",
	);
	const reducedTransparencyStart = css.indexOf("@media (prefers-reduced-transparency: reduce)");
	const reducedTransparencyVars = parseCssBlock(css.slice(reducedTransparencyStart), ":root,\n  :root[data-theme]");
	assert.equal(reducedTransparencyVars.get("glass-bg-2"), "var(--bg-glass)", "减少透明度降级应回退至 --bg-glass");
	assert.equal(reducedTransparencyVars.get("glass-bg-3"), "var(--bg-glass)", "减少透明度弹窗降级应回退至 --bg-glass");
});
