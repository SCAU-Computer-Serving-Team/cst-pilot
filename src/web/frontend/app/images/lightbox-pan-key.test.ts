import assert from "node:assert/strict";
import { test } from "node:test";
import { handleLightboxPanKey } from "./lightbox-pan-key.ts";

test("空格只在灯箱画布和背景进入抓手状态，保留按钮和输入框的默认行为", () => {
	const dialog = new EventTarget();
	const canvas = new EventTarget();
	const scrim = new EventTarget();
	const button = new EventTarget();
	const input = new EventTarget();
	const outside = new EventTarget();
	let held = false;
	const dispatchSpace = (target: EventTarget, ctrlKey = false) => {
		held = false;
		const event = Object.assign(new Event("keydown", { cancelable: true }), {
			code: "Space",
			ctrlKey,
			metaKey: false,
			altKey: false,
		});
		target.addEventListener(
			"keydown",
			() => {
				held = handleLightboxPanKey(event, dialog, canvas, scrim);
			},
			{ once: true },
		);
		return target.dispatchEvent(event);
	};
	for (const target of [dialog, canvas, scrim]) {
		assert.equal(dispatchSpace(target), false);
		assert.equal(held, true);
	}
	for (const target of [button, input, outside]) {
		assert.equal(dispatchSpace(target), true);
		assert.equal(held, false);
	}
	assert.equal(dispatchSpace(canvas, true), true);
	assert.equal(held, false);
});
