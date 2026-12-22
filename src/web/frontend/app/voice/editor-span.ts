import { chipCaretSpace } from "../composer/composer-editor.ts";

export type PlainEditorSnapshot = {
	text: string;
	selStart: number;
	selEnd: number;
};

type FlatSegment =
	| { kind: "text"; node: Text; stripLeading: number; start: number; end: number }
	| { kind: "br" | "chip"; node: HTMLElement; start: number; end: number }
	| { kind: "block-nl"; node: HTMLElement; start: number; end: number };

const CONTEXT_PREFIX_SEND_MAX_CHARS = 512;
// Each non-editable chip occupies one position but never enters the cloud context.
const CHIP_PLACEHOLDER = "\uFFFC";

function isBlockElement(el: HTMLElement): boolean {
	return el.tagName === "DIV" || el.tagName === "P";
}

function isIgnoredElement(el: HTMLElement): boolean {
	return el.hasAttribute("data-voice-preview");
}

function isSentinelBr(el: HTMLElement, root: HTMLElement): boolean {
	if (el.tagName !== "BR") return false;
	const parent = el.parentNode;
	if (!parent || el.nextSibling !== null) return false;
	// 1. Sole <br> inside an empty block (e.g. `<div><br></div>`).
	if (parent instanceof HTMLElement && parent !== root && isBlockElement(parent)) {
		let hasOtherMeaningful = false;
		for (const child of parent.childNodes) {
			if (child === el) continue;
			if (child.nodeType === Node.TEXT_NODE && !(child.textContent ?? "")) continue;
			if (child.nodeType === Node.ELEMENT_NODE && isIgnoredElement(child as HTMLElement)) continue;
			hasOtherMeaningful = true;
			break;
		}
		if (!hasOtherMeaningful) return true;
	}
	// 2. Trailing placeholder <br> directly under `root` immediately preceded by another <br>
	//    (Chrome/Edge Shift+Enter produces `hello<br><br>` where only the first is a user newline).
	if (parent === root) {
		let prev = el.previousSibling;
		while (
			prev &&
			((prev.nodeType === Node.TEXT_NODE && !(prev.textContent ?? "")) ||
				(prev.nodeType === Node.ELEMENT_NODE && isIgnoredElement(prev as HTMLElement)))
		) {
			prev = prev.previousSibling;
		}
		if (prev instanceof HTMLElement && prev.tagName === "BR") return true;
	}
	return false;
}

function textStripLeading(t: Text): number {
	const raw = t.textContent ?? "";
	const afterChip = t.previousSibling instanceof HTMLElement && t.previousSibling.classList.contains("composer-chip");
	return afterChip && raw.startsWith(chipCaretSpace) ? chipCaretSpace.length : 0;
}

function collectSegments(root: HTMLElement): { text: string; segments: FlatSegment[] } {
	let text = "";
	const segments: FlatSegment[] = [];
	let emittedAny = false;
	let endedWithBlockOrBr = false;

	const walk = (node: Node) => {
		if (node.nodeType === Node.TEXT_NODE) {
			const t = node as Text;
			const raw = t.textContent ?? "";
			const stripLeading = textStripLeading(t);
			const visible = stripLeading ? raw.slice(stripLeading) : raw;
			const start = text.length;
			text += visible;
			segments.push({ kind: "text", node: t, stripLeading, start, end: text.length });
			if (visible.length > 0) {
				emittedAny = true;
				endedWithBlockOrBr = false;
			}
			return;
		}
		if (node.nodeType !== Node.ELEMENT_NODE) return;
		const el = node as HTMLElement;
		if (isIgnoredElement(el)) return;
		if (el.classList.contains("composer-chip")) {
			const start = text.length;
			text += CHIP_PLACEHOLDER;
			segments.push({ kind: "chip", node: el, start, end: text.length });
			emittedAny = true;
			endedWithBlockOrBr = false;
			return;
		}
		if (el.tagName === "BR") {
			if (isSentinelBr(el, root)) return;
			const start = text.length;
			text += "\n";
			segments.push({ kind: "br", node: el, start, end: text.length });
			emittedAny = true;
			endedWithBlockOrBr = true;
			return;
		}
		const block = isBlockElement(el);
		if (block && emittedAny && !endedWithBlockOrBr) {
			const start = text.length;
			text += "\n";
			segments.push({ kind: "block-nl", node: el, start, end: text.length });
			endedWithBlockOrBr = true;
		}
		el.childNodes.forEach(walk);
		if (block) {
			emittedAny = true;
			endedWithBlockOrBr = false;
		}
	};

	root.childNodes.forEach(walk);
	return { text, segments };
}

/**
 * Single-pass DOM walk matching `collectSegments` identically so nested `<div>`/`<p>` and
 * trailing `<br>` never skew offsets (avoids `range.cloneContents()` block-closing bugs).
 */
function domPointToFlatOffset(root: HTMLElement, container: Node, offset: number, maxLen: number): number {
	if (!root.contains(container)) return maxLen;
	let pos = 0;
	let emittedAny = false;
	let endedWithBlockOrBr = false;
	let found = false;

	const walk = (node: Node) => {
		if (found) return;
		if (node === container && node.nodeType === Node.TEXT_NODE) {
			const t = node as Text;
			const stripLeading = textStripLeading(t);
			const rawLen = (t.textContent ?? "").length;
			const clamped = Math.max(0, Math.min(rawLen, offset));
			pos += Math.max(0, clamped - stripLeading);
			found = true;
			return;
		}
		if (node.nodeType === Node.TEXT_NODE) {
			const t = node as Text;
			const raw = t.textContent ?? "";
			const stripLeading = textStripLeading(t);
			const visibleLen = Math.max(0, raw.length - stripLeading);
			pos += visibleLen;
			if (visibleLen > 0) {
				emittedAny = true;
				endedWithBlockOrBr = false;
			}
			return;
		}
		if (node.nodeType !== Node.ELEMENT_NODE) return;
		const el = node as HTMLElement;
		if (el !== root && (isIgnoredElement(el) || el.classList.contains("composer-chip"))) {
			if (el === container || el.contains(container)) {
				found = true;
			} else if (!isIgnoredElement(el)) {
				pos += 1;
				emittedAny = true;
				endedWithBlockOrBr = false;
			}
			return;
		}
		if (el.tagName === "BR") {
			if (el === container) {
				found = true;
				return;
			}
			if (isSentinelBr(el, root)) return;
			pos += 1;
			emittedAny = true;
			endedWithBlockOrBr = true;
			return;
		}
		const block = el !== root && isBlockElement(el);
		if (block && emittedAny && !endedWithBlockOrBr) {
			pos += 1;
			endedWithBlockOrBr = true;
		}
		if (node === container) {
			const limit = Math.max(0, Math.min(el.childNodes.length, offset));
			for (let i = 0; i < limit; i++) {
				walk(el.childNodes[i]);
				if (found) return;
			}
			found = true;
			return;
		}
		for (const child of el.childNodes) {
			walk(child);
			if (found) return;
		}
		if (block) {
			emittedAny = true;
			endedWithBlockOrBr = false;
		}
	};

	walk(root);
	return Math.max(0, Math.min(maxLen, pos));
}

function escapePendingSpanBoundary(
	root: HTMLElement,
	pt: { node: Node; offset: number },
): { node: Node; offset: number } {
	let ancestor: Node | null = pt.node;
	let pendingSpan: HTMLSpanElement | null = null;
	while (ancestor && ancestor !== root) {
		if (ancestor instanceof HTMLSpanElement && ancestor.hasAttribute("data-voice-pending")) {
			pendingSpan = ancestor;
			break;
		}
		ancestor = ancestor.parentNode;
	}
	if (!pendingSpan || !pendingSpan.parentNode) return pt;
	const parent = pendingSpan.parentNode;
	const spanIdx = Array.prototype.indexOf.call(parent.childNodes, pendingSpan);
	if (spanIdx < 0) return pt;

	// Determine whether `pt` sits at the exact start or exact end of `pendingSpan`.
	const spanLen = (pendingSpan.textContent ?? "").length;
	let offsetInSpan = 0;
	let reached = false;
	const walkSpan = (node: Node) => {
		if (reached) return;
		if (node === pt.node && node.nodeType === Node.TEXT_NODE) {
			offsetInSpan += pt.offset;
			reached = true;
			return;
		}
		if (node.nodeType === Node.TEXT_NODE) {
			offsetInSpan += (node.textContent ?? "").length;
			return;
		}
		if (node === pt.node) {
			const limit = Math.max(0, Math.min(node.childNodes.length, pt.offset));
			for (let i = 0; i < limit; i++) {
				walkSpan(node.childNodes[i]);
				if (reached) return;
			}
			reached = true;
			return;
		}
		for (const child of node.childNodes) {
			walkSpan(child);
			if (reached) return;
		}
	};
	walkSpan(pendingSpan);

	if (offsetInSpan === 0) {
		return { node: parent, offset: spanIdx };
	}
	if (offsetInSpan >= spanLen) {
		return { node: parent, offset: spanIdx + 1 };
	}
	return pt;
}

function flatOffsetToDomPoint(
	root: HTMLElement,
	targetOffset: number,
	outsidePending = false,
): { node: Node; offset: number } {
	const { text, segments } = collectSegments(root);
	const clamped = Math.max(0, Math.min(text.length, targetOffset));
	let pt: { node: Node; offset: number } | null = null;

	for (const seg of segments) {
		if (clamped < seg.start) {
			if (seg.kind === "text") {
				pt = { node: seg.node, offset: seg.stripLeading };
			} else if (seg.kind === "block-nl") {
				pt = { node: seg.node, offset: 0 };
			} else {
				const parent = seg.node.parentNode ?? root;
				const idx = Array.prototype.indexOf.call(parent.childNodes, seg.node);
				pt = { node: parent, offset: Math.max(0, idx) };
			}
			break;
		}
		if (clamped <= seg.end) {
			const separator = seg.kind === "chip" && clamped === seg.end ? seg.node.nextSibling : null;
			if (separator?.nodeType === Node.TEXT_NODE && separator.textContent?.startsWith(chipCaretSpace)) {
				pt = { node: separator, offset: chipCaretSpace.length };
				break;
			}
			if (seg.kind === "text") {
				pt = { node: seg.node, offset: seg.stripLeading + (clamped - seg.start) };
			} else if (seg.kind === "block-nl") {
				if (clamped === seg.start) {
					const parent = seg.node.parentNode ?? root;
					const idx = Array.prototype.indexOf.call(parent.childNodes, seg.node);
					pt = { node: parent, offset: Math.max(0, idx) };
				} else {
					pt = { node: seg.node, offset: 0 };
				}
			} else {
				const parent = seg.node.parentNode ?? root;
				const idx = Array.prototype.indexOf.call(parent.childNodes, seg.node);
				pt = { node: parent, offset: clamped === seg.start ? Math.max(0, idx) : Math.max(0, idx + 1) };
			}
			break;
		}
	}

	if (!pt) {
		const lastChild = root.lastChild;
		if (lastChild instanceof HTMLElement && isSentinelBr(lastChild, root)) {
			pt = { node: root, offset: Math.max(0, root.childNodes.length - 1) };
		} else {
			pt = { node: root, offset: root.childNodes.length };
		}
	}
	return outsidePending ? escapePendingSpanBoundary(root, pt) : pt;
}

export function readPlainEditorSnapshot(root: HTMLElement): PlainEditorSnapshot {
	const { text } = collectSegments(root);
	const sel = window.getSelection();
	if (!sel || sel.rangeCount === 0) {
		return { text, selStart: text.length, selEnd: text.length };
	}
	const range = sel.getRangeAt(0);
	if (!root.contains(range.startContainer) || !root.contains(range.endContainer)) {
		return { text, selStart: text.length, selEnd: text.length };
	}
	const s = domPointToFlatOffset(root, range.startContainer, range.startOffset, text.length);
	const e = domPointToFlatOffset(root, range.endContainer, range.endOffset, text.length);
	return { text, selStart: Math.min(s, e), selEnd: Math.max(s, e) };
}

function setPlainEditorSelection(root: HTMLElement, selStart: number, selEnd: number, outsidePending = true): void {
	const sel = window.getSelection();
	if (!sel) return;
	const startPt = flatOffsetToDomPoint(root, selStart, outsidePending);
	const endPt = flatOffsetToDomPoint(root, selEnd, outsidePending);
	const range = document.createRange();
	try {
		range.setStart(startPt.node, startPt.offset);
		range.setEnd(endPt.node, endPt.offset);
		sel.removeAllRanges();
		sel.addRange(range);
	} catch {
		// Ignore detached range errors.
	}
}

export function extractContextPrefixBefore(root: HTMLElement, utf16Offset: number): string | undefined {
	const { text } = collectSegments(root);
	const prefix = text
		.slice(0, Math.max(0, Math.min(text.length, utf16Offset)))
		.replaceAll(CHIP_PLACEHOLDER, "")
		.trim();
	if (!prefix) return undefined;
	// Send up to 512 chars so `cst-server` redacts multi-char credentials/BitLocker keys
	// across boundaries before truncating to the 120-char LLM context window.
	const chars = Array.from(prefix);
	return chars.length > CONTEXT_PREFIX_SEND_MAX_CHARS
		? chars.slice(chars.length - CONTEXT_PREFIX_SEND_MAX_CHARS).join("")
		: prefix;
}

export function unwrapVoiceSpans(
	root: HTMLElement,
	attr: "data-voice-pending" | "data-voice-settling",
	preserveSelection = true,
): void {
	const spans = root.querySelectorAll<HTMLSpanElement>(`span[${attr}]`);
	if (!spans.length) return;
	const hasFocusSelection =
		preserveSelection &&
		(() => {
			const sel = window.getSelection();
			return Boolean(sel && sel.rangeCount > 0 && root.contains(sel.getRangeAt(0).startContainer));
		})();
	const snap = hasFocusSelection ? readPlainEditorSnapshot(root) : null;
	for (const span of spans) {
		const parent = span.parentNode;
		if (!parent) continue;
		while (span.firstChild) {
			parent.insertBefore(span.firstChild, span);
		}
		span.remove();
	}
	root.normalize();
	if (snap) {
		setPlainEditorSelection(root, snap.selStart, snap.selEnd, false);
	}
}

function appendMultilineText(container: Node, text: string): void {
	const lines = text.split("\n");
	for (let i = 0; i < lines.length; i++) {
		const line = lines[i] ?? "";
		if (line) container.appendChild(document.createTextNode(line));
		if (i < lines.length - 1) container.appendChild(document.createElement("br"));
	}
}

export function wrapPendingSpan(root: HTMLElement, start: number, end: number): void {
	if (end <= start) {
		unwrapVoiceSpans(root, "data-voice-pending");
		return;
	}
	const snap = readPlainEditorSnapshot(root);
	const hadSelection = (() => {
		const sel = window.getSelection();
		return Boolean(sel && sel.rangeCount > 0 && root.contains(sel.getRangeAt(0).startContainer));
	})();
	unwrapVoiceSpans(root, "data-voice-pending", false);
	const startPt = flatOffsetToDomPoint(root, start, false);
	const endPt = flatOffsetToDomPoint(root, end, false);
	const range = document.createRange();
	try {
		range.setStart(startPt.node, startPt.offset);
		range.setEnd(endPt.node, endPt.offset);
		const extracted = range.extractContents();
		const wrapper = document.createElement("span");
		wrapper.dataset.voicePending = "true";
		wrapper.appendChild(extracted);
		range.insertNode(wrapper);
	} catch {
		// Fall back silently if DOM range cannot be wrapped.
	}
	if (hadSelection) {
		setPlainEditorSelection(root, snap.selStart, snap.selEnd, true);
	}
}

export function replacePlainRange(
	root: HTMLElement,
	start: number,
	end: number,
	replacement: string,
	nextSelStart: number,
	nextSelEnd: number,
	fadeSettle: boolean,
): void {
	const sel = window.getSelection();
	const restoreSelection =
		document.activeElement === root ||
		Boolean(sel && sel.rangeCount > 0 && root.contains(sel.getRangeAt(0).startContainer));
	unwrapVoiceSpans(root, "data-voice-pending", false);
	unwrapVoiceSpans(root, "data-voice-settling", false);
	const startPt = flatOffsetToDomPoint(root, start, false);
	const endPt = flatOffsetToDomPoint(root, end, false);
	const range = document.createRange();
	range.setStart(startPt.node, startPt.offset);
	range.setEnd(endPt.node, endPt.offset);
	range.deleteContents();
	if (fadeSettle) {
		const wrapper = document.createElement("span");
		wrapper.dataset.voiceSettling = "true";
		appendMultilineText(wrapper, replacement);
		range.insertNode(wrapper);
	} else {
		const frag = document.createDocumentFragment();
		appendMultilineText(frag, replacement);
		range.insertNode(frag);
		root.normalize();
	}
	if (restoreSelection) {
		setPlainEditorSelection(root, nextSelStart, nextSelEnd, false);
	}
}

export function promotePendingToSettling(root: HTMLElement): boolean {
	const spans = root.querySelectorAll<HTMLSpanElement>("span[data-voice-pending]");
	if (!spans.length) return false;
	for (const span of spans) {
		delete span.dataset.voicePending;
		span.dataset.voiceSettling = "true";
	}
	return true;
}
