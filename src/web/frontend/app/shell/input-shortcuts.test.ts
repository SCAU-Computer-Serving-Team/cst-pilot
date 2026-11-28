import assert from "node:assert/strict";
import test from "node:test";
import {
	findPrimaryInput,
	hasActiveBlockingModal,
	hasActiveBlockingPopover,
	isFocusInputShortcut,
	isModelPickerShortcut,
	isPlainVerticalArrow,
	resolveGlobalShellShortcut,
} from "./input-shortcuts.ts";

test("Ctrl+J 快捷键匹配逻辑排除多余修饰键与输入法组合态", () => {
	assert.equal(
		isFocusInputShortcut({ ctrlKey: true, altKey: false, metaKey: false, shiftKey: false, key: "j" }),
		true,
	);
	assert.equal(
		isFocusInputShortcut({ ctrlKey: true, altKey: false, metaKey: false, shiftKey: false, key: "J", code: "KeyJ" }),
		true,
	);
	assert.equal(
		isFocusInputShortcut({ ctrlKey: true, altKey: false, metaKey: false, shiftKey: true, key: "J" }),
		false,
	);
	assert.equal(
		isFocusInputShortcut({
			ctrlKey: true,
			altKey: false,
			metaKey: false,
			shiftKey: false,
			key: "j",
			isComposing: true,
		}),
		false,
	);
	assert.equal(
		isFocusInputShortcut({ ctrlKey: false, altKey: false, metaKey: true, shiftKey: false, key: "j" }),
		false,
	);
});

test("纯上下方向键判定排除 Shift 选区与其他修饰键", () => {
	assert.equal(
		isPlainVerticalArrow({ key: "ArrowUp", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false }),
		"up",
	);
	assert.equal(
		isPlainVerticalArrow({ key: "ArrowDown", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false }),
		"down",
	);
	assert.equal(
		isPlainVerticalArrow({ key: "ArrowUp", shiftKey: true, ctrlKey: false, altKey: false, metaKey: false }),
		null,
	);
	assert.equal(
		isPlainVerticalArrow({
			key: "ArrowDown",
			shiftKey: false,
			ctrlKey: false,
			altKey: false,
			metaKey: false,
			isComposing: true,
		}),
		null,
	);
});

test("Alt+M 快捷键匹配逻辑排除多余修饰键与输入法组合态", () => {
	assert.equal(
		isModelPickerShortcut({ ctrlKey: false, altKey: true, metaKey: false, shiftKey: false, key: "m" }),
		true,
	);
	assert.equal(
		isModelPickerShortcut({ ctrlKey: false, altKey: true, metaKey: false, shiftKey: false, key: "M", code: "KeyM" }),
		true,
	);
	assert.equal(
		isModelPickerShortcut({ ctrlKey: true, altKey: true, metaKey: false, shiftKey: false, key: "m" }),
		false,
	);
	assert.equal(
		isModelPickerShortcut({
			ctrlKey: false,
			altKey: true,
			metaKey: false,
			shiftKey: false,
			key: "m",
			isComposing: true,
		}),
		false,
	);
});

test("全局外壳快捷键匹配支持物理键位回退、大小写与中文逗号，并排除组合态", () => {
	assert.equal(
		resolveGlobalShellShortcut({ ctrlKey: true, altKey: false, metaKey: false, shiftKey: false, key: "p" }),
		"palette_commands",
	);
	assert.equal(
		resolveGlobalShellShortcut({
			ctrlKey: true,
			altKey: false,
			metaKey: false,
			shiftKey: false,
			key: "Process",
			code: "KeyO",
		}),
		"palette_quick_open",
	);
	assert.equal(
		resolveGlobalShellShortcut({
			ctrlKey: true,
			altKey: false,
			metaKey: false,
			shiftKey: false,
			key: "B",
			code: "KeyB",
		}),
		"toggle_sidebar",
	);
	assert.equal(
		resolveGlobalShellShortcut({ ctrlKey: true, altKey: false, metaKey: false, shiftKey: false, key: "，" }),
		"open_settings",
	);
	assert.equal(
		resolveGlobalShellShortcut({
			ctrlKey: false,
			altKey: true,
			metaKey: false,
			shiftKey: false,
			key: "n",
			code: "KeyN",
		}),
		"new_session",
	);
	assert.equal(
		resolveGlobalShellShortcut({
			ctrlKey: true,
			altKey: false,
			metaKey: false,
			shiftKey: true,
			key: "P",
			code: "KeyP",
		}),
		null,
	);
	assert.equal(
		resolveGlobalShellShortcut({
			ctrlKey: true,
			altKey: false,
			metaKey: false,
			shiftKey: false,
			key: "p",
			isComposing: true,
		}),
		null,
	);
});

test("浮层与模态阻塞判定忽略退场中或 inert 节点", () => {
	const exitingOnlyDoc = {
		querySelectorAll: () => [{ closest: () => ({}) }],
	};
	assert.equal(hasActiveBlockingModal(exitingOnlyDoc), false);
	assert.equal(hasActiveBlockingPopover(exitingOnlyDoc), false);

	const activeDoc = {
		querySelectorAll: () => [{ closest: () => ({}) }, { closest: () => null }],
	};
	assert.equal(hasActiveBlockingModal(activeDoc), true);
	assert.equal(hasActiveBlockingPopover(activeDoc), true);
});

test("Ctrl+J 主输入框解析跳过设置页表单，仅匹配对话与登录主输入", () => {
	class FakeHTMLElement {
		tagName: string;
		isContentEditable = false;
		tabIndex = 0;
		disabled = false;
		constructor(tagName: string) {
			this.tagName = tagName;
		}
		getAttribute() {
			return null;
		}
		closest() {
			return null;
		}
	}
	const prevHTMLElement = globalThis.HTMLElement;
	(globalThis as unknown as { HTMLElement: unknown }).HTMLElement = FakeHTMLElement;
	try {
		const settingsInput = new FakeHTMLElement("INPUT");
		const composerInput = new FakeHTMLElement("DIV");
		composerInput.isContentEditable = true;

		const settingsDoc = {
			querySelector: (sel: string) => (sel === "main" ? settingsMain : null),
			querySelectorAll: () => [],
		};
		const settingsMain = {
			querySelectorAll: (sel: string) => (sel.includes("settings") ? [settingsInput] : []),
		};
		assert.equal(findPrimaryInput(settingsDoc as unknown as Document), null);

		const chatMain = {
			querySelectorAll: (sel: string) => (sel.includes("composer-input") ? [composerInput] : []),
		};
		const chatDoc = {
			querySelector: (sel: string) => (sel === "main" ? chatMain : null),
			querySelectorAll: () => [],
		};
		assert.equal(findPrimaryInput(chatDoc as unknown as Document), composerInput as unknown as HTMLElement);
	} finally {
		(globalThis as unknown as { HTMLElement: unknown }).HTMLElement = prevHTMLElement;
	}
});
