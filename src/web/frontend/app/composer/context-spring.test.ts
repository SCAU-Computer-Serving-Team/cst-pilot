import assert from "node:assert/strict";
import { test } from "node:test";
import { CONTEXT_SPRING_OMEGA, formatContextCapacityText, stepCriticallyDampedSpring } from "./context-spring.ts";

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

test("上下文容量文案在估算态附带 ~ 前缀并保留固定一位小数占比", () => {
	assert.equal(formatContextCapacityText(null, 131_072, null, false), "用量未知");
	assert.equal(formatContextCapacityText(24_180, 131_072, 18.44, false), "24,180 / 131,072 (18.4%)");
	assert.equal(formatContextCapacityText(1_840, 131_072, 1.4, true), "~1,840 / 131,072 (~1.4%)");
});
