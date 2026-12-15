import assert from "node:assert/strict";
import { test } from "node:test";
import { collapseRetainsChildren } from "./collapse-presence.ts";

test("过程段结束折叠后保留子组件，首次展开前不创建子组件", () => {
	assert.equal(collapseRetainsChildren(true, false), false);
	assert.equal(collapseRetainsChildren(true, true), true);
	assert.equal(collapseRetainsChildren(false, true), false);
});
