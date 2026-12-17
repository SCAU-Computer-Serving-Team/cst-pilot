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

test("SmoothWheelPhysics directionalBlurYPx enforces deadzone, 0.85px quadratic cap, and reduced motion", () => {
	const p = new SmoothWheelPhysics();
	assert.equal(p.directionalBlurYPx(false), 0);

	p.active = true;
	p.velocity = 1360;
	assert.equal(p.directionalBlurYPx(false), 0, "single-notch speed below deadzone must stay 0px");
	p.velocity = -1400;
	assert.equal(p.directionalBlurYPx(false), 0, "at deadzone boundary must stay 0px");

	p.velocity = 3100;
	const mid = p.directionalBlurYPx(false);
	assert.ok(Math.abs(mid - 0.2125) < 1e-6, `expected midpoint quadratic blur 0.2125px, got ${mid}`);

	p.velocity = -6000;
	assert.ok(Math.abs(p.directionalBlurYPx(false) - 0.85) < 1e-6, "fast scroll caps at 0.85px");
	assert.equal(p.directionalBlurYPx(true), 0, "reduced motion forces 0px blur");

	p.cancel();
	assert.equal(p.directionalBlurYPx(false), 0, "cancelled physics clears blur");
});

test("SmoothWheelPhysics caps rapid flick acceleration at 3.2x", () => {
	const p = new SmoothWheelPhysics();
	let now = 4000;
	let cur = 0;
	for (let i = 0; i < 12; i++) {
		cur = p.onWheelDelta(now, 100, cur, 20000, 5000, 0.25, 1 / 120, false);
		now += 30;
	}
	const prevTarget = p.target;
	p.onWheelDelta(now, 100, p.current, 20000, 5000, 0.25, 1 / 120, false);
	const step = p.target - prevTarget;
	assert.ok(Math.abs(step - 320) < 1e-3, `expected capped 3.2x (320px) increment, got ${step}`);
});
