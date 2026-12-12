import assert from "node:assert/strict";
import { test } from "node:test";
import { classifyWheelInput, SmoothWheelPhysics } from "./smooth-wheel.ts";

test("SmoothWheelPhysics single notch settles cleanly with peak initial velocity and zero overshoot", () => {
	const p = new SmoothWheelPhysics();
	let now = 1000;
	const dt0 = 1 / 160;
	const first = p.onWheelDelta(now, -100, 1000, 4000, 1600, 0.25, dt0, false);
	assert.equal(p.active, true);
	assert.equal(p.target, 900);
	assert.ok(first < 1000 && first > 900, `frame 0 should move immediately, got ${first}`);

	let prev = first;
	let frames = 0;
	while (p.active && frames < 160) {
		now += 1000 / 160;
		const res = p.advanceFrame(now, 4000, 0.25, 18);
		assert.ok(res !== null);
		assert.ok(res.position <= prev + 1e-6, "monotonic upward without bounce");
		assert.ok(res.position >= 900 - 1e-6, "zero overshoot past 900");
		prev = res.position;
		frames += 1;
	}
	assert.equal(p.active, false);
	assert.ok(Math.abs(prev - 900) < 0.01);
	assert.ok(frames >= 8 && frames <= 80, `unexpected settle frame count at 160Hz: ${frames}`);
});

test("SmoothWheelPhysics accelerates rapid flicks and reverses direction immediately", () => {
	const p = new SmoothWheelPhysics();
	let now = 2000;
	let cur = 2000;
	cur = p.onWheelDelta(now, -100, cur, 5000, 2000, 0.25, 1 / 120, false);
	const singleDelta = 2000 - p.target;
	for (let i = 0; i < 4; i++) {
		now += 40;
		cur = p.onWheelDelta(now, -100, cur, 5000, 2000, 0.25, 1 / 120, false);
	}
	assert.ok(2000 - p.target > singleDelta * 5.2, "rapid same-direction streak should accelerate");

	now += 30;
	const beforeReverse = p.current;
	const afterReverse = p.onWheelDelta(now, 100, beforeReverse, 5000, 2000, 0.25, 1 / 120, false);
	assert.ok(afterReverse > beforeReverse, "reversing must immediately move opposite direction");
	assert.ok(p.target > beforeReverse);

	p.animateTo(now, 2720, 4000, 4000, 0.25, 1 / 120);
	const duringJump = p.advanceFrame(now + 50, 4000, 0.25, 1)?.position ?? 4000;
	assert.ok(p.onWheelDelta(now + 50, -100, duringJump, 4000, 1440, 0.25, 1 / 120, false) < duringJump);
});

test("SmoothWheelPhysics high-res wheel disables streak boost for 1:1 tracking", () => {
	const p = new SmoothWheelPhysics();
	let now = 3000;
	let cur = 1000;
	for (let i = 0; i < 6; i++) {
		cur = p.onWheelDelta(now, 60, cur, 5000, 2000, 0.25, 1 / 160, true);
		now += 15;
	}
	assert.ok(Math.abs(p.target - 1360) < 0.01, `expected exact 1:1 360px target, got ${p.target - 1000}`);
});

test("classifyWheelInput separates trackpad, stepped mouse wheel, and free-spin wheel", () => {
	assert.equal(classifyWheelInput(0, 0, 12, 8), "native");
	assert.equal(classifyWheelInput(0, 18, 24, 10), "native");
	assert.equal(classifyWheelInput(0, 0, 100, 120), "discrete");
	assert.equal(classifyWheelInput(0, 0, -120, 60), "discrete");
	assert.equal(classifyWheelInput(0, 0, 60, 16), "high-res-wheel");
	assert.equal(classifyWheelInput(1, 0, 3, 90), "discrete");
	assert.equal(classifyWheelInput(1, 0, 0.5, 16), "high-res-wheel");
});
