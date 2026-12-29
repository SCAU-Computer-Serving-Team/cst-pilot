import assert from "node:assert/strict";
import { test } from "node:test";
import type { InsightsDnaItem, InsightsEvolutionStep } from "../data/insights-api.ts";
import {
	buildDeltaBarGradient,
	buildEvolutionTicks,
	parseSlashOrIsoDate,
	resolveDnaSourceStep,
} from "./evolution-helpers.ts";

function makeStep(
	overrides: Partial<InsightsEvolutionStep> & { stepIndex: number; entryId: string },
): InsightsEvolutionStep {
	return {
		kind: "assistant",
		turnNumber: 1,
		tokensAfter: 1000,
		deltaTokens: 500,
		isCompaction: false,
		timestamp: `2026-12-28T10:0${overrides.stepIndex}:00Z`,
		...overrides,
	};
}

test("buildEvolutionTicks deduplicates repeated turn labels across multi-step turns", () => {
	const steps: InsightsEvolutionStep[] = [
		makeStep({ stepIndex: 1, entryId: "e1", turnNumber: 1 }),
		makeStep({ stepIndex: 2, entryId: "e2", turnNumber: 1 }),
		makeStep({ stepIndex: 3, entryId: "e3", turnNumber: 2 }),
		makeStep({ stepIndex: 4, entryId: "e4", turnNumber: 2, isCompaction: true, deltaTokens: -400 }),
		makeStep({ stepIndex: 5, entryId: "e5", turnNumber: 3 }),
	];
	const ticks = buildEvolutionTicks(steps);
	assert.deepEqual(
		ticks.map((t) => t.label),
		["第 1 轮", "第 2 轮", "压缩", "第 3 轮"],
	);
});

test("buildDeltaBarGradient stacks multiple categories with linear-gradient", () => {
	const steps = [makeStep({ stepIndex: 1, entryId: "e1", turnNumber: 1, timestamp: "2026-12-28T10:01:00Z" })];
	const dna: InsightsDnaItem[] = [
		{
			index: 1,
			category: "tool_results",
			categoryLabel: "工具结果",
			label: "read",
			tokens: 600,
			estimated: false,
			preview: "a",
			timestamp: "2026-12-28T10:00:30Z",
		},
		{
			index: 2,
			category: "messages",
			categoryLabel: "对话消息",
			label: "user",
			tokens: 400,
			estimated: false,
			preview: "b",
			timestamp: "2026-12-28T10:00:50Z",
		},
	];
	const bg = buildDeltaBarGradient(0, 10.5, 60.5, steps, dna);
	assert.ok(bg.startsWith("linear-gradient(to bottom,"), "多类正向增量应生成堆叠渐变");
	assert.ok(bg.includes("var(--insight-cat-tool-result)"));
	assert.ok(bg.includes("var(--insight-cat-dialog)"));
});

test("resolveDnaSourceStep formats init prefix and turn/step labels", () => {
	const steps = [
		makeStep({ stepIndex: 1, entryId: "e1", turnNumber: 1, timestamp: "2026-12-28T10:01:00Z" }),
		makeStep({ stepIndex: 3, entryId: "e3", turnNumber: 2, timestamp: "2026-12-28T10:03:00Z" }),
	];
	const sysItem: InsightsDnaItem = {
		index: 1,
		category: "system",
		categoryLabel: "系统提示",
		label: "system",
		tokens: 1200,
		estimated: false,
		preview: "",
	};
	const toolItem: InsightsDnaItem = {
		index: 2,
		category: "tool_results",
		categoryLabel: "工具结果",
		label: "sys",
		tokens: 800,
		estimated: false,
		preview: "",
		timestamp: "2026-12-28T10:03:00Z",
	};
	assert.equal(resolveDnaSourceStep(sysItem, steps), "会话初始化");
	assert.equal(resolveDnaSourceStep(toolItem, steps), "第 2 轮 · 步 3");
});

test("parseSlashOrIsoDate accepts both YYYY/MM/DD and YYYY-MM-DD", () => {
	assert.equal(parseSlashOrIsoDate("2026/12/28"), "2026-12-28");
	assert.equal(parseSlashOrIsoDate("2026-12-28"), "2026-12-28");
	assert.equal(parseSlashOrIsoDate("2026/02/30"), null);
});
