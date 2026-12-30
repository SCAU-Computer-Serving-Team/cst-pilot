import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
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

test("tokens.css 完整且精确同步 design/cst-pilot-web.pen 全部 51 项静态基础令牌", () => {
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
	assert.equal(entries.length, 51, "cst-pilot-web.pen 静态变量数应为 51 项");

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

	const lightVars = parseCssBlock(css, ':root,\n:root[data-theme="light"]');
	const darkVars = parseCssBlock(css, ':root[data-theme="dark"]');
	assert.equal(rootVars.get("radius-composer"), "var(--radius-row)", "--radius-composer 应与 ZWAs1 8px 圆角一致");
	assert.equal(lightVars.get("scrim-blur"), "blur(14px) saturate(1.05)", "--scrim-blur 应为 14px 对齐 storybook.html");
	assert.equal(darkVars.get("overlay"), "var(--bg-glass)", "深色 --overlay 应使用 --bg-glass 避免与悬停底色冲突");
	assert.equal(darkVars.get("glass-blur-2"), undefined, "深色 --glass-blur-2 不应叠加多余 brightness() 暗滤镜");
	assert.equal(darkVars.get("glass-blur-3"), undefined, "深色 --glass-blur-3 不应叠加多余 brightness() 暗滤镜");
	const reducedTransparencyStart = css.indexOf("@media (prefers-reduced-transparency: reduce)");
	const reducedTransparencyVars = parseCssBlock(css.slice(reducedTransparencyStart), ":root,\n  :root[data-theme]");
	assert.equal(reducedTransparencyVars.get("glass-bg-2"), "var(--bg-glass)", "减少透明度降级应回退至 --bg-glass");
	assert.equal(reducedTransparencyVars.get("glass-bg-3"), "var(--bg-glass)", "减少透明度弹窗降级应回退至 --bg-glass");
});

test("深色模式瞬态令牌与 storybook.html:237-264 精确对齐", () => {
	const css = normalizeLf(readFileSync(resolve(appDir, "tokens.css"), "utf8"));
	const darkVars = parseCssBlock(css, ':root[data-theme="dark"]');
	assert.equal(darkVars.get("accent-solid-hover"), "#4E7AF7");
	assert.equal(darkVars.get("border-focus"), "#505064");
	assert.equal(darkVars.get("bg-hover"), "rgba(242, 242, 246, 0.06)");
	assert.equal(darkVars.get("bg-active-press"), "rgba(242, 242, 246, 0.10)");
	assert.equal(darkVars.get("running-glyph-target"), "#0D0D14");

	const kbdCss = normalizeLf(readFileSync(resolve(appDir, "shell/kbd-focus.css"), "utf8"));
	const kbdDark = parseCssBlock(kbdCss, ':root[data-theme="dark"]');
	const kbdSystemStart = kbdCss.indexOf("@media (prefers-color-scheme: dark)");
	const kbdSystemDark = parseCssBlock(kbdCss.slice(kbdSystemStart), ':root[data-theme="system"]');
	assert.equal(kbdDark.get("kbd-bracket-color"), "rgba(242, 242, 246, 0.80)");
	assert.equal(kbdSystemDark.get("kbd-bracket-color"), "rgba(242, 242, 246, 0.80)");
});

function collectCssFiles(dir: string): string[] {
	const files: string[] = [];
	for (const entry of readdirSync(dir, { withFileTypes: true })) {
		const full = join(dir, entry.name);
		if (entry.isDirectory()) {
			files.push(...collectCssFiles(full));
		} else if (entry.isFile() && entry.name.endsWith(".css")) {
			files.push(full);
		}
	}
	return files;
}

test("W-39: 字体栈剔除冗余 Microsoft YaHei、清理无引用旧兼容别名并禁绝 transition: all", () => {
	const tokensCss = normalizeLf(readFileSync(resolve(appDir, "tokens.css"), "utf8"));
	const rootVars = parseCssBlock(tokensCss, ":root {");
	assert.equal(
		rootVars.get("font-sans")?.includes("Microsoft YaHei"),
		false,
		"--font-sans 不应包含冗余 Microsoft YaHei",
	);
	assert.equal(
		rootVars.get("font-mono")?.includes("Microsoft YaHei"),
		false,
		"--font-mono 不应包含冗余 Microsoft YaHei",
	);

	for (const removed of [
		"app-ink",
		"app-muted",
		"chat-bg",
		"chat-muted",
		"login-card",
		"settings-surface",
		"tabs-dur",
		"duration-slow",
		"control-inline",
		"bg-image-badge",
	]) {
		assert.equal(
			new RegExp(`--${removed}\\s*:`).test(tokensCss),
			false,
			`tokens.css 不应保留已清理的无引用别名 --${removed}`,
		);
	}

	for (const cssFile of collectCssFiles(appDir)) {
		const content = readFileSync(cssFile, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
		assert.equal(
			/\btransition(?:-property)?\s*:\s*all\b/i.test(content),
			false,
			`${cssFile} 存在禁止的 transition: all`,
		);
	}

	const stylesCss = readFileSync(resolve(appDir, "styles.css"), "utf8");
	for (const selector of [
		'[data-slot="list-box-item-indicator--checkmark"]',
		'[data-slot="menu-item-indicator--checkmark"]',
		'[data-slot="menu-item-indicator--dot"]',
		".slider .slider__thumb::after",
		'[data-slot="checkbox-default-indicator--checkmark"]',
	]) {
		assert.ok(stylesCss.includes(selector), `styles.css 应显式覆盖 HeroUI 过渡选择器：${selector}`);
	}
});
