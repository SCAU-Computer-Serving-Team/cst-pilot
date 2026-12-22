import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import {
	createPendingPolishSpan,
	IDLE_VOICE_STATE,
	shouldBypassPolish,
	trackSpanEdit,
	transitionVoiceFsm,
	type VoiceFsmEffect,
	type VoiceFsmEvent,
	type VoiceFsmState,
} from "./voice-fsm.ts";

type DifferentialStep = {
	event: VoiceFsmEvent;
	expectedState: VoiceFsmState;
	expectedEffects: VoiceFsmEffect[];
};

type DifferentialSuite = {
	cases: Array<{ name: string; steps: DifferentialStep[] }>;
};

test("TypeScript voice FSM matches shared Rust differential vectors bit-for-bit", () => {
	const fixturePath = path.resolve(
		path.dirname(fileURLToPath(import.meta.url)),
		"../../../../test/fixtures/voice-fsm-vectors.json",
	);
	const suite = JSON.parse(fs.readFileSync(fixturePath, "utf8")) as DifferentialSuite;
	assert.ok(suite.cases.length >= 10);
	for (const tc of suite.cases) {
		let state: VoiceFsmState = IDLE_VOICE_STATE;
		for (let i = 0; i < tc.steps.length; i++) {
			const step = tc.steps[i];
			const [nextState, effects] = transitionVoiceFsm(state, step.event);
			assert.deepEqual(nextState, step.expectedState, `${tc.name} step ${i}: state mismatch`);
			assert.deepEqual(effects, step.expectedEffects, `${tc.name} step ${i}: effects mismatch`);
			state = nextState;
		}
	}
});

test("repeated-char boundary Backspace vs Delete is distinguished accurately", () => {
	const span = createPendingPolishSpan(2, "AB");
	assert.ok(span);
	assert.deepEqual(trackSpanEdit(span, "AAABBB", "AABBB", 2, 2, 1, 1), {
		kind: "unchanged",
		span: { start: 1, end: 3, expectedText: "AB" },
	});
	assert.deepEqual(trackSpanEdit(span, "AAABBB", "AABBB", 2, 2, 2, 2), { kind: "invalidated" });
	assert.deepEqual(trackSpanEdit(span, "AAABBB", "AAABB", 4, 4, 4, 4), {
		kind: "unchanged",
		span,
	});
	assert.deepEqual(trackSpanEdit(span, "AAABBB", "AAABB", 4, 4, 3, 3), { kind: "invalidated" });
});

test("shouldBypassPolish matches server short-sentence and slash-command rules", () => {
	assert.equal(shouldBypassPolish(""), true);
	assert.equal(shouldBypassPolish("/compact"), true);
	assert.equal(shouldBypassPolish("/skill:disk"), true);
	assert.equal(shouldBypassPolish("排查蓝屏"), true);
	assert.equal(shouldBypassPolish("帮我看一下"), true);
	assert.equal(shouldBypassPolish("嗯查盘"), false);
	assert.equal(shouldBypassPolish("查C盘"), false);
	assert.equal(shouldBypassPolish("帮我排查一下蓝屏原因"), false);
});
