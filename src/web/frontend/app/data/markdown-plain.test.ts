import assert from "node:assert/strict";
import { test } from "node:test";
import { stripMarkdownSummary } from "./markdown-plain.ts";

test("stripMarkdownSummary 剥离标题、粗斜体、反引号、链接与表格语法并保留普通方括号与下划线标识符", () => {
	assert.equal(
		stripMarkdownSummary(
			"## 排查结论\n\n- **C 盘缓存** 位于 `C:\\Temp\\cache_dir`，参考 [文档](https://example.com)",
		),
		"排查结论 C 盘缓存 位于 C:\\Temp\\cache_dir，参考 文档",
	);
	assert.equal(
		stripMarkdownSummary("> __重要__ [可直接修] 运行 `foo_bar_baz` 并跳过 ~~旧方案~~"),
		"重要 [可直接修] 运行 foo_bar_baz 并跳过 旧方案",
	);
	assert.equal(
		stripMarkdownSummary("```powershell\nGet-Disk\n```\n| 卷 | 状态 |\n| --- | --- |\n| C: | 正常 |"),
		"Get-Disk 卷 状态 C: 正常",
	);
});
