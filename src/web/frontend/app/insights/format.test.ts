import assert from "node:assert/strict";
import { test } from "node:test";
import {
	collectSearchSessionIds,
	computeCapacityRuler,
	computeDailyTrendLayout,
	fmtBytes,
	fmtCostInline,
	fmtCostParts,
	fmtDeltaTokens,
	fmtDurationMs,
	fmtRangeTriggerLabel,
	fmtTokens,
	normalizeYmd,
	shiftLocalYmd,
	todayLocalYmd,
} from "./format.ts";

test("formats tokens, deltas, bytes and durations", () => {
	assert.equal(fmtTokens(0), "0");
	assert.equal(fmtTokens(68_400), "68.4k");
	assert.equal(fmtTokens(256_000), "256k");
	assert.equal(fmtTokens(1_710_000), "1.71M");
	assert.equal(fmtDeltaTokens(0), "");
	assert.equal(fmtDeltaTokens(-148_000), "-148k");
	assert.equal(fmtDeltaTokens(4_200), "+4.2k");
	assert.equal(fmtBytes(512), "512 B");
	assert.equal(fmtBytes(591_200), "577.3 KB");
	assert.equal(fmtDurationMs(372_000), "6m 12s");
	assert.equal(fmtDurationMs(59_950), "1m 0s");
	assert.equal(fmtDurationMs(3_599_600), "1h 0m");
});

test("validates YYYY-MM-DD dates and formats range trigger labels", () => {
	assert.equal(normalizeYmd("2026-02-28"), "2026-02-28");
	assert.equal(normalizeYmd("2026-02-30"), null);
	assert.equal(normalizeYmd("not-a-date"), null);
	const today = todayLocalYmd();
	const yesterday = shiftLocalYmd(today, -1);
	assert.equal(fmtRangeTriggerLabel(today, today, null), "今天");
	assert.equal(fmtRangeTriggerLabel(yesterday, yesterday, null), "昨天");
	assert.equal(fmtRangeTriggerLabel(shiftLocalYmd(today, -6), today, null), "最近 7 天");
});

test("formats CNY and USD separately without cross-currency summing", () => {
	assert.deepEqual(fmtCostParts({ cny: 1.72, usd: 0.45, pricedModels: 2, totalModels: 2 }), {
		primary: "¥1.72",
		secondary: "$0.45",
	});
	assert.equal(fmtCostInline({ cny: 0, usd: 0.12, pricedModels: 1, totalModels: 1 }), "$0.12");
	assert.equal(fmtCostInline({ cny: 0, usd: 0, pricedModels: 0, totalModels: 1 }), "¥0.00");
});

test("M1-P1-05: capacity ruler derives occupied, free, and clamped reserves from currentTokens and window", () => {
	const baseBreakdown = {
		system: 10_000,
		toolDefinitions: 0,
		hooks: 0,
		skills: 0,
		toolResults: 20_000,
		toolCalls: 0,
		messages: 20_000,
		thinking: 0,
		compactionSummary: 0,
		branchSummary: 0,
		streamingDelta: 0,
	};
	const ruler = computeCapacityRuler({
		currentTokens: 80_000,
		contextWindow: 100_000,
		percent: 80,
		reserveCompactTokens: 10_000,
		reserveOutputTokens: 0,
		breakdown: baseBreakdown,
	});
	const usedWeightSum = ruler.usedSegments.reduce((s, seg) => s + seg.weight, 0);
	assert.equal(Math.round(usedWeightSum), 80_000);
	assert.equal(ruler.freeTokens, 10_000);
	assert.equal(ruler.reserveSegments.length, 1);
	assert.equal(ruler.reserveSegments[0]?.weight, 10_000);
	assert.equal(ruler.reservesClamped, false);

	// Reserves exceeding remaining window must clamp cleanly without expanding total ruler weight.
	const clamped = computeCapacityRuler({
		currentTokens: 90_000,
		contextWindow: 100_000,
		percent: 90,
		reserveCompactTokens: 16_000,
		reserveOutputTokens: 8_000,
		breakdown: baseBreakdown,
	});
	assert.equal(clamped.reservesClamped, true);
	assert.equal(clamped.freeTokens, 0);
	const clampedReserveSum = clamped.reserveSegments.reduce((s, seg) => s + seg.weight, 0);
	assert.equal(clampedReserveSum, 10_000);

	// Missing breakdown with positive currentTokens falls back to an occupied segment.
	const unsplit = computeCapacityRuler({
		currentTokens: 42_000,
		contextWindow: 100_000,
		percent: 42,
		reserveCompactTokens: 0,
		reserveOutputTokens: 0,
		breakdown: {
			system: 0,
			toolDefinitions: 0,
			hooks: 0,
			skills: 0,
			toolResults: 0,
			toolCalls: 0,
			messages: 0,
			thinking: 0,
			compactionSummary: 0,
			branchSummary: 0,
			streamingDelta: 0,
		},
	});
	assert.equal(unsplit.usedSegments.length, 1);
	assert.equal(unsplit.usedSegments[0]?.key, "occupied_unsplit");
	assert.equal(unsplit.usedSegments[0]?.weight, 42_000);
	assert.equal(unsplit.freeTokens, 58_000);
});

test("M4-P1-07: narrow viewport 30-day and 90-day daily trend layout preserves readable bar width", () => {
	const d7 = computeDailyTrendLayout(7);
	assert.equal(d7.gapPx, 12);
	assert.equal(d7.minWidthPx, undefined);

	const d30 = computeDailyTrendLayout(30);
	assert.equal(d30.gapPx, 4);
	assert.equal(d30.minWidthPx, 30 * 10 + 29 * 4 + 12);
	assert.ok((d30.minWidthPx ?? 0) > 300);

	const d90 = computeDailyTrendLayout(90);
	assert.equal(d90.gapPx, 2);
	assert.equal(d90.minWidthPx, 90 * 8 + 89 * 2 + 12);
});

test("M4-P1-05: search pagination restarts cleanly on snapshot rotation and reads beyond 1000 results", async () => {
	const calls: { titleOffset: number; contentOffset: number; token?: string }[] = [];
	let step = 0;
	const idsAfterRotate = await collectSearchSessionIds(async (req) => {
		calls.push({ titleOffset: req.titleOffset, contentOffset: req.contentOffset, token: req.snapshotToken });
		step += 1;
		if (step === 1) {
			return {
				snapshotToken: "snap-old",
				titleMatches: [{ sessionId: "stale-1" }, { sessionId: "stale-2" }],
				contentMatches: [],
				titleHasMore: true,
				contentHasMore: false,
			};
		}
		if (step === 2) {
			// Server rotated snapshot and returned page 0 of snap-new
			return {
				snapshotToken: "snap-new",
				titleMatches: [{ sessionId: "fresh-1" }, { sessionId: "fresh-2" }],
				contentMatches: [],
				titleHasMore: true,
				contentHasMore: false,
			};
		}
		return {
			snapshotToken: "snap-new",
			titleMatches: [{ sessionId: "fresh-3" }],
			contentMatches: [],
			titleHasMore: false,
			contentHasMore: false,
		};
	}, "needle");
	assert.deepEqual([...idsAfterRotate].sort(), ["fresh-1", "fresh-2", "fresh-3"]);
	assert.equal(calls[2]?.titleOffset, 2, "must reset offset to page-0 length of new snapshot, not old+new");

	// Beyond 20 pages (>1000 results) without silent truncation
	const totalItems = 1120;
	const bigIds = await collectSearchSessionIds(async (req) => {
		const start = req.contentOffset;
		const end = Math.min(totalItems, start + req.contentLimit);
		const slice = [];
		for (let i = start; i < end; i++) slice.push({ sessionId: `s-${i}` });
		return {
			snapshotToken: "snap-big",
			titleMatches: [],
			contentMatches: slice,
			titleHasMore: false,
			contentHasMore: end < totalItems,
		};
	}, "big");
	assert.equal(bigIds.size, totalItems);
	assert.ok(bigIds.has("s-1119"));
});
