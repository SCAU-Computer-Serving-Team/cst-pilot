import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

test("多附件布局限制在一部分视口内，溢出单独滚动", () => {
	const styles = readFileSync(new URL("../styles.css", import.meta.url), "utf8");
	const rule = styles.match(/^\.composer-attachments\s*\{([^}]+)\}/m)?.[1] ?? "";
	assert.match(rule, /max-height:\s*min\(\d+px,\s*\d+dvh\)/);
	assert.match(rule, /overflow-y:\s*auto/);
});
