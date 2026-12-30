import assert from "node:assert/strict";
import { test } from "node:test";
import { readCookieTheme, resolveInitialTheme, resolveTheme, THEME_BOOT_SCRIPT } from "./theme.ts";

test("resolveInitialTheme 优先使用已存 cookie/localStorage，无偏好时回落 system 以尊重系统深色", () => {
	assert.equal(resolveInitialTheme({ cookie: "dark", stored: "light", dom: "light" }), "dark");
	assert.equal(resolveInitialTheme({ cookie: "light", stored: "dark", dom: "dark" }), "light");
	assert.equal(resolveInitialTheme({ cookie: null, stored: "dark", dom: "light" }), "dark");
	assert.equal(resolveInitialTheme({ cookie: null, stored: "light", dom: "light" }), "light");
	assert.equal(resolveInitialTheme({ cookie: null, stored: null, dom: "light" }), "system");
	assert.equal(resolveInitialTheme({ cookie: null, stored: null, dom: "dark" }), "dark");
	assert.equal(resolveInitialTheme({ cookie: null, stored: null, dom: null }), "system");
});

test("readCookieTheme 正确解析 cst-theme Cookie 并忽略无关值", () => {
	assert.equal(readCookieTheme("foo=1; cst-theme=dark; bar=2"), "dark");
	assert.equal(readCookieTheme("cst-theme=system"), "system");
	assert.equal(readCookieTheme("cst-theme=light"), "light");
	assert.equal(readCookieTheme("cst-theme=invalid"), null);
	assert.equal(readCookieTheme(""), null);
});

test("resolveTheme 在浅色、深色与跟随系统三种模式下返回准确结果", () => {
	assert.equal(resolveTheme("light", true), "light");
	assert.equal(resolveTheme("dark", false), "dark");
	assert.equal(resolveTheme("system", true), "dark");
	assert.equal(resolveTheme("system", false), "light");
});

test("THEME_BOOT_SCRIPT 包含防闪白同步逻辑且跳过导出渲染页", () => {
	assert.match(THEME_BOOT_SCRIPT, /\/_export/);
	assert.match(THEME_BOOT_SCRIPT, /cst-theme/);
	assert.match(THEME_BOOT_SCRIPT, /dataset\.theme/);
});
