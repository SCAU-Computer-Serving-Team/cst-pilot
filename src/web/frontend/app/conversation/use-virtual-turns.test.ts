import assert from "node:assert/strict";
import { test } from "node:test";
import { computeVirtualWindow } from "./use-virtual-turns.ts";

test("computeVirtualWindow mounts all turns for short conversations with zero spacers", () => {
	const keys = Array.from({ length: 12 }, (_, i) => `t-${i}`);
	const res = computeVirtualWindow({
		keys,
		heights: new Map(),
		gapPx: 24,
		scrollTop: 500,
		viewportHeight: 800,
	});
	assert.equal(res.startIndex, 0);
	assert.equal(res.endIndex, 11);
	assert.equal(res.topSpacerPx, 0);
	assert.equal(res.bottomSpacerPx, 0);
});

test("computeVirtualWindow keeps mounted DOM O(1) for 500-turn ultra-long conversations", () => {
	const keys = Array.from({ length: 500 }, (_, i) => `t-${i}`);
	const heights = new Map<string, number>();
	for (let i = 0; i < 500; i++) {
		heights.set(`t-${i}`, i % 3 === 0 ? 600 : 200);
	}
	const res = computeVirtualWindow({
		keys,
		heights,
		gapPx: 24,
		scrollTop: 50000,
		viewportHeight: 900,
		overscanPx: 1000,
	});
	const mountedCount = res.endIndex - res.startIndex + 1;
	assert.ok(mountedCount >= 4 && mountedCount <= 25, `expected bounded O(1) mounted turns, got ${mountedCount}`);
	assert.ok(res.topSpacerPx > 40000);
	assert.ok(res.bottomSpacerPx > 40000);
	assert.equal(res.topSpacerPx, res.offsets[res.startIndex]);
});

test("loading older turns keeps the reading anchor mounted without mounting the entire prefix", () => {
	const keys = Array.from({ length: 80 }, (_, i) => `t-${i}`);
	const res = computeVirtualWindow({
		keys,
		heights: new Map(),
		gapPx: 24,
		scrollTop: 0,
		viewportHeight: 800,
		overscanPx: 400,
		anchorKey: keys[40],
	});
	assert.ok(res.startIndex > 0 && res.startIndex <= 40);
	assert.ok(res.endIndex >= 40 && res.endIndex < keys.length - 1);
});
