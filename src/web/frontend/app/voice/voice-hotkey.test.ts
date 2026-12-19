import assert from "node:assert/strict";
import { test } from "node:test";
import {
	formatVoiceHotkeyLabel,
	isStandaloneModifierVoiceHotkey,
	keyEventToVoiceHotkeySpec,
	matchesVoiceHotkeyDown,
	matchesVoiceHotkeyUp,
	standaloneModifierFromKeyEvent,
} from "./voice-hotkey.ts";

test("formatVoiceHotkeyLabel formats standalone modifiers and key combos", () => {
	assert.equal(formatVoiceHotkeyLabel("RAlt"), "右 Alt");
	assert.equal(formatVoiceHotkeyLabel("LAlt"), "左 Alt");
	assert.equal(formatVoiceHotkeyLabel("RCtrl"), "右 Ctrl");
	assert.equal(formatVoiceHotkeyLabel("LCtrl"), "左 Ctrl");
	assert.equal(formatVoiceHotkeyLabel("Ctrl+Shift+V"), "Ctrl + Shift + V");
	assert.equal(isStandaloneModifierVoiceHotkey("RAlt"), true);
	assert.equal(isStandaloneModifierVoiceHotkey("F2"), false);
});

test("RAlt matches clean Right Alt and rejects AltGr / Ctrl+Alt", () => {
	const raltDown = { key: "Alt", code: "AltRight", ctrlKey: false, altKey: true, shiftKey: false, metaKey: false };
	const laltDown = { key: "Alt", code: "AltLeft", ctrlKey: false, altKey: true, shiftKey: false, metaKey: false };
	const altGrDown = {
		key: "AltGraph",
		code: "AltRight",
		ctrlKey: true,
		altKey: true,
		shiftKey: false,
		metaKey: false,
	};
	const ctrlRaltDown = { key: "Alt", code: "AltRight", ctrlKey: true, altKey: true, shiftKey: false, metaKey: false };

	assert.equal(keyEventToVoiceHotkeySpec(raltDown), "RAlt");
	assert.equal(matchesVoiceHotkeyDown("RAlt", raltDown), true);
	assert.equal(matchesVoiceHotkeyDown("RAlt", laltDown), false);
	assert.equal(matchesVoiceHotkeyDown("RAlt", altGrDown), false);
	assert.equal(matchesVoiceHotkeyDown("RAlt", ctrlRaltDown), false);
	assert.equal(standaloneModifierFromKeyEvent(altGrDown), null);
	assert.equal(matchesVoiceHotkeyUp("RAlt", { key: "Alt", code: "AltRight" }), true);
	assert.equal(matchesVoiceHotkeyUp("RAlt", { key: "Alt", code: "AltLeft" }), false);
});

test("matchesVoiceHotkeyDown/Up handles PrintScreen -> PrtSc and physical code", () => {
	const prtDown = {
		key: "PrintScreen",
		code: "PrintScreen",
		ctrlKey: false,
		altKey: false,
		shiftKey: false,
		metaKey: false,
	};
	assert.equal(keyEventToVoiceHotkeySpec(prtDown), "PrtSc");
	assert.equal(matchesVoiceHotkeyDown("PrtSc", prtDown), true);
	assert.equal(matchesVoiceHotkeyUp("PrtSc", { key: "PrintScreen", code: "PrintScreen" }), true);
	assert.equal(matchesVoiceHotkeyUp("PrtSc", { key: "PrintScreen", code: "PrintScreen" }, "PrintScreen"), true);
});
