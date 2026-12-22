import assert from "node:assert/strict";
import { test } from "node:test";
import { chipCaretSpace } from "../composer/composer-editor.ts";
import { extractContextPrefixBefore, readPlainEditorSnapshot, replacePlainRange } from "./editor-span.ts";

test("语音落字保留光标前的文件引用，云端上下文不含标记和占位符", () => {
	class Element {
		nodeType = 1;
		tagName = "SPAN";
		classList = { contains: (name: string) => name === "composer-chip" };
		hasAttribute = () => false;
		contains = () => false;
		nextSibling: unknown;
	}
	const chip = new Element();
	const prefix = { nodeType: 3, textContent: "看😀" };
	const tail = { nodeType: 3, previousSibling: chip, textContent: chipCaretSpace };
	chip.nextSibling = tail;
	const root = {
		nodeType: 1,
		childNodes: [prefix, chip, tail],
		contains: () => true,
		querySelectorAll: () => [],
		normalize() {},
	} as unknown as HTMLElement;
	const range = { startContainer: tail, startOffset: 1, endContainer: tail, endOffset: 1 };
	const sel = { rangeCount: 1, getRangeAt: () => range };
	const points: unknown[] = [];
	const record = (node: Node, offset: number) => points.push([node, offset]);
	const doc = {
		createRange: () => ({ setStart: record, setEnd: record, deleteContents() {}, insertNode() {} }),
		createDocumentFragment: () => ({ appendChild() {} }),
		createTextNode: () => ({}),
	};
	Object.assign(globalThis, {
		Node: { TEXT_NODE: 3, ELEMENT_NODE: 1 },
		HTMLElement: Element,
		window: { getSelection: () => sel },
		document: doc,
	});
	try {
		const snap = readPlainEditorSnapshot(root);
		assert.equal(snap.selStart, 4);
		assert.equal(snap.selEnd, 4);
		assert.equal(extractContextPrefixBefore(root, snap.selStart), "看😀");
		sel.rangeCount = 0;
		replacePlainRange(root, snap.selStart, snap.selEnd, "文件", 6, 6, false);
		assert.deepEqual(points, [
			[tail, 1],
			[tail, 1],
		]);
	} finally {
		for (const key of ["Node", "HTMLElement", "window", "document"]) Reflect.deleteProperty(globalThis, key);
	}
});
