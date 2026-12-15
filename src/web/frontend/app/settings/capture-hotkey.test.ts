import assert from "node:assert/strict";
import { test } from "node:test";
import { formatCaptureHotkeyLabel, keyEventToCaptureHotkeySpec } from "./capture-hotkey.ts";

function keyEv(key: string, opts: { code?: string; ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean } = {}) {
	return {
		key,
		code: opts.code ?? "",
		ctrlKey: Boolean(opts.ctrlKey),
		altKey: Boolean(opts.altKey),
		shiftKey: Boolean(opts.shiftKey),
	};
}

test("支持与桌面端一致的七个组合扩展键并拒绝裸按", () => {
	for (const name of ["Insert", "Delete", "Home", "End", "PageUp", "PageDown"]) {
		assert.equal(keyEventToCaptureHotkeySpec(keyEv(name)), null);
		assert.equal(keyEventToCaptureHotkeySpec(keyEv(name, { altKey: true })), `Alt+${name}`);
	}
	assert.equal(keyEventToCaptureHotkeySpec(keyEv(" ", { code: "Space" })), null);
	assert.equal(
		keyEventToCaptureHotkeySpec(keyEv(" ", { code: "Space", ctrlKey: true, shiftKey: true })),
		"Ctrl+Shift+Space",
	);
});

test("功能键与特殊键支持裸按并正确格式化双 Ctrl 标签", () => {
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("F1")), "F1");
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("PrintScreen")), "PrtSc");
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("Pause")), "Pause");
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("ScrollLock")), "ScrollLock");
	assert.equal(formatCaptureHotkeyLabel("LCtrl+RCtrl"), "左 Ctrl + 右 Ctrl");
});

test("Shift 组合按键从主键盘 Digit0–Digit9 恢复数字", () => {
	for (const [digit, symbol] of [...")!@#$%^&*("].entries()) {
		const code = `Digit${digit}`;
		assert.equal(keyEventToCaptureHotkeySpec(keyEv(symbol, { code, shiftKey: true })), `Shift+${digit}`);
		assert.equal(
			keyEventToCaptureHotkeySpec(keyEv(symbol, { code, shiftKey: true, ctrlKey: true })),
			`Ctrl+Shift+${digit}`,
		);
	}
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("!", { code: "Digit1" })), null);
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("!", { code: "Numpad1", shiftKey: true })), null);
	assert.equal(keyEventToCaptureHotkeySpec(keyEv("1", { code: "Digit1", altKey: true })), "Alt+1");
});
