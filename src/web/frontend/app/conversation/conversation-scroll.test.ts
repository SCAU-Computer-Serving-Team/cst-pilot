import assert from "node:assert/strict";
import { test } from "node:test";
import {
	BACK_TO_BOTTOM_THRESHOLD_PX,
	canUnfollowScroll,
	remainingScrollBelow,
	shouldShowBackToBottom,
} from "./conversation-scroll.ts";

test("短页面无纵向溢出时不允许脱离跟随，也不展示回到底部", () => {
	assert.equal(canUnfollowScroll(520, 720), false);
	assert.equal(canUnfollowScroll(720, 720), false);
	assert.equal(canUnfollowScroll(720.5, 720), false);
	assert.equal(remainingScrollBelow(520, 0, 720), 0);
	assert.equal(shouldShowBackToBottom(false, remainingScrollBelow(520, 0, 720)), false);
	assert.equal(shouldShowBackToBottom(true, remainingScrollBelow(520, 0, 720)), false);
});

test("长页面脱离跟随且下方剩余高度超过 36px 时才展示回到底部", () => {
	assert.equal(canUnfollowScroll(1600, 720), true);
	assert.equal(shouldShowBackToBottom(true, 400), false);
	assert.equal(shouldShowBackToBottom(false, BACK_TO_BOTTOM_THRESHOLD_PX), false);
	assert.equal(shouldShowBackToBottom(false, BACK_TO_BOTTOM_THRESHOLD_PX + 1), true);
	// 已经滚到底部时，即使 following 状态尚未同步也不展示按钮
	assert.equal(shouldShowBackToBottom(false, remainingScrollBelow(1600, 880, 720)), false);
	// 向上滚过 120px 后展示
	assert.equal(shouldShowBackToBottom(false, remainingScrollBelow(1600, 760, 720)), true);
});
