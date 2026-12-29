import assert from "node:assert/strict";
import { test } from "node:test";
import { createLowlight } from "lowlight";
import { MARKDOWN_HIGHLIGHT_OPTIONS } from "./markdown-highlight.ts";

function collectClasses(node: unknown, out = new Set<string>()): Set<string> {
	if (!node || typeof node !== "object") return out;
	const item = node as { properties?: { className?: unknown }; children?: unknown[] };
	if (Array.isArray(item.properties?.className)) {
		for (const cls of item.properties.className) {
			if (typeof cls === "string") out.add(cls);
		}
	}
	if (Array.isArray(item.children)) {
		for (const child of item.children) collectClasses(child, out);
	}
	return out;
}

test("registers powershell/ps1/pwsh and dos/bat/cmd grammars with multi-token highlighting", () => {
	const lowlight = createLowlight(MARKDOWN_HIGHLIGHT_OPTIONS.languages ?? {});
	if (MARKDOWN_HIGHLIGHT_OPTIONS.aliases) {
		lowlight.registerAlias(MARKDOWN_HIGHLIGHT_OPTIONS.aliases);
	}

	const psCode = '# 检查磁盘\n$disks = Get-PhysicalDisk | Where-Object { $_.HealthStatus -ne "Healthy" }';
	for (const lang of ["powershell", "ps1", "pwsh"]) {
		const classes = collectClasses(lowlight.highlight(lang, psCode));
		assert.ok(classes.has("hljs-comment"), `${lang} 应标出注释 token`);
		assert.ok(classes.has("hljs-variable"), `${lang} 应标出变量 token`);
		assert.ok(classes.has("hljs-built_in"), `${lang} 应标出 cmdlet token`);
		assert.ok(classes.has("hljs-string"), `${lang} 应标出字符串 token`);
	}

	const dosCode = '@echo off\nREM 检查网络\nset HOST="127.0.0.1"\necho %HOST%';
	for (const lang of ["dos", "bat", "cmd"]) {
		const classes = collectClasses(lowlight.highlight(lang, dosCode));
		assert.ok(classes.has("hljs-comment"), `${lang} 应标出注释 token`);
		assert.ok(classes.has("hljs-built_in") || classes.has("hljs-keyword"), `${lang} 应标出命令关键字 token`);
		assert.ok(classes.has("hljs-variable") || classes.has("hljs-string"), `${lang} 应标出变量或字符串 token`);
	}
});
