import assert from "node:assert/strict";
import test from "node:test";
import {
	captureFirstTurnHandoff,
	clearFirstTurnHandoff,
	consumeFirstTurnHandoff,
	subscribeFirstTurnExit,
} from "./first-turn-transition.ts";

function installMockDom({ reduced = false, hidden = false, top = 320, width = 600, height = 88 } = {}) {
	const prevWindow = globalThis.window;
	const prevDocument = globalThis.document;
	const mockEl = {
		getBoundingClientRect: () => ({ top, width, height, left: 0, right: width, bottom: top + height }),
	};
	(globalThis as unknown as { window: unknown }).window = {
		matchMedia: () => ({ matches: reduced }),
	};
	(globalThis as unknown as { document: unknown }).document = {
		hidden,
		querySelector: (selector: string) => (selector.includes("composer-shell--home") ? mockEl : null),
	};
	return () => {
		clearFirstTurnHandoff();
		(globalThis as unknown as { window: unknown }).window = prevWindow;
		(globalThis as unknown as { document: unknown }).document = prevDocument;
	};
}

test("first-turn handoff captures composer rect, notifies exit subscribers, and consumes once per session", () => {
	const restore = installMockDom({ top: 312, width: 600, height: 92 });
	try {
		const seenEvents: Array<{ sessionId: string; composerHeight: number }> = [];
		const unsub = subscribeFirstTurnExit((ev) => seenEvents.push(ev));
		const captured = captureFirstTurnHandoff("sess-1");
		unsub();

		assert.ok(captured);
		assert.equal(captured.composerTop, 312);
		assert.equal(captured.composerWidth, 600);
		assert.deepEqual(seenEvents, [{ sessionId: "sess-1", composerHeight: 92 }]);

		assert.equal(consumeFirstTurnHandoff("sess-other"), null);
		assert.equal(consumeFirstTurnHandoff("sess-1"), null);

		const second = captureFirstTurnHandoff("sess-2");
		assert.ok(second);
		const consumed = consumeFirstTurnHandoff("sess-2");
		assert.equal(consumed?.sessionId, "sess-2");
		assert.equal(consumeFirstTurnHandoff("sess-2"), null);
	} finally {
		restore();
	}
});

test("first-turn handoff skips capture under reduced-motion or hidden tab", () => {
	const restoreReduced = installMockDom({ reduced: true });
	try {
		assert.equal(captureFirstTurnHandoff("sess-reduced"), null);
	} finally {
		restoreReduced();
	}

	const restoreHidden = installMockDom({ hidden: true });
	try {
		assert.equal(captureFirstTurnHandoff("sess-hidden"), null);
	} finally {
		restoreHidden();
	}
});
