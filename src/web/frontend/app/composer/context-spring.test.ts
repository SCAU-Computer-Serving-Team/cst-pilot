import assert from "node:assert/strict";
import { test } from "node:test";
import {
	buildContextBreakdownSegments,
	CONTEXT_SPRING_OMEGA,
	formatCompactTokens,
	formatContextCapacityText,
	stepCriticallyDampedSpring,
} from "./context-spring.ts";

test("临界阻尼弹簧单向递增与压缩回落均无过冲且平滑收敛", () => {
	let pos = 10_000;
	let vel = 0;
	const target = 28_000;
	for (let i = 0; i < 60; i++) {
		const step = stepCriticallyDampedSpring(pos, vel, target, 1 / 60, CONTEXT_SPRING_OMEGA, 0.45, 10.0);
		assert.ok(step.pos >= pos - 1e-6, "上升过程不能反向回退");
		assert.ok(step.pos <= target + 1e-6, "临界阻尼不允许超过目标值");
		pos = step.pos;
		vel = step.vel;
		if (step.settled) break;
	}
	assert.equal(pos, target);

	// 模拟 /compact 骤降：28,000 -> 2,400，不得跌破目标值
	const compactTarget = 2_400;
	for (let i = 0; i < 60; i++) {
		const step = stepCriticallyDampedSpring(pos, vel, compactTarget, 1 / 60, CONTEXT_SPRING_OMEGA, 0.45, 10.0);
		assert.ok(step.pos <= pos + 1e-6, "下降过程不能反弹");
		assert.ok(step.pos >= compactTarget - 1e-6, "临界阻尼不允许跌破目标值");
		pos = step.pos;
		vel = step.vel;
		if (step.settled) break;
	}
	assert.equal(pos, compactTarget);
});

test("流式连续推新目标时保持速度连续且在 350ms 节拍下平滑推进", () => {
	let pos = 20_000;
	let vel = 0;
	const targets = [20_400, 20_850, 21_300];
	for (const nextTarget of targets) {
		for (let f = 0; f < 21; f++) {
			const step = stepCriticallyDampedSpring(pos, vel, nextTarget, 1 / 60, CONTEXT_SPRING_OMEGA, 0.45, 10.0);
			assert.ok(step.pos <= nextTarget + 1e-6);
			pos = step.pos;
			vel = step.vel;
		}
		assert.ok(vel > 0, "连续流式更新衔接处保留正向速度以消除停顿感");
	}
	for (let f = 0; f < 60; f++) {
		const step = stepCriticallyDampedSpring(pos, vel, 21_300, 1 / 60, CONTEXT_SPRING_OMEGA, 0.45, 10.0);
		pos = step.pos;
		vel = step.vel;
		if (step.settled) break;
	}
	assert.equal(pos, 21_300);
});

test("上下文容量文案采用紧凑单位并在估算态附带 ~ 前缀与一位小数占比", () => {
	assert.equal(formatCompactTokens(0), "0");
	assert.equal(formatCompactTokens(840), "840");
	assert.equal(formatCompactTokens(68_400), "68.4k");
	assert.equal(formatCompactTokens(256_000), "256k");
	assert.equal(formatCompactTokens(1_048_576), "1.05M");

	assert.equal(formatContextCapacityText(null, 131_072, null, false), "用量未知");
	assert.equal(formatContextCapacityText(68_400, 256_000, 26.7, false), "68.4k / 256k（26.7%）");
	assert.equal(formatContextCapacityText(24_180, 131_072, 18.44, false), "24.2k / 131k（18.4%）");
	assert.equal(formatContextCapacityText(1_840, 131_072, 1.4, true), "~1.8k / 131k（~1.4%）");
});

test("上下文堆叠条按真实非零字段正序动态着色，不硬造零值字段", () => {
	const { segments, total } = buildContextBreakdownSegments({
		system: 4_000,
		toolDefinitions: 6_000,
		skills: 2_000,
		hooks: 0,
		compactionSummary: 0,
		branchSummary: 0,
		messages: 18_000,
		thinking: 0,
		toolCalls: 0,
		toolResults: 20_000,
		streamingDelta: 0,
	});
	assert.equal(total, 50_000);
	assert.deepEqual(
		segments.map((seg) => [seg.key, seg.label, seg.pctLabel, seg.color]),
		[
			["system", "系统提示词", "8%", "var(--context-cat-sys)"],
			["tool_definitions", "工具定义", "12%", "var(--context-cat-tool-def)"],
			["skills", "技能注入", "4%", "var(--context-cat-skill)"],
			["messages", "对话消息", "36%", "var(--context-cat-dialog)"],
			["tool_results", "工具结果", "40%", "var(--context-cat-tool-result)"],
		],
	);
	assert.deepEqual(buildContextBreakdownSegments(undefined), { segments: [], total: 0 });
});
