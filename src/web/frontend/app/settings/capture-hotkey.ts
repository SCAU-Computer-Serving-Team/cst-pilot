export type CaptureHotkeyEventLike = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "altKey" | "shiftKey">;

export function formatCaptureHotkeyLabel(spec: string): string {
	if (spec === "LCtrl+RCtrl") return "左 Ctrl + 右 Ctrl";
	return spec.replaceAll("+", " + ");
}

/** 将浏览器按键事件转为与服务端及桌面端一致的全局截图热键规范串。 */
export function keyEventToCaptureHotkeySpec(event: CaptureHotkeyEventLike): string | null {
	if (event.key === "Escape") return null;
	if (["Control", "Shift", "Alt", "Meta", "CapsLock"].includes(event.key)) return null;
	const parts: string[] = [];
	if (event.ctrlKey) parts.push("Ctrl");
	if (event.altKey) parts.push("Alt");
	if (event.shiftKey) parts.push("Shift");
	const raw = event.key.length === 1 ? event.key.toUpperCase() : event.key;
	if (/^F([1-9]|1[0-9]|2[0-4])$/i.test(raw)) {
		parts.push(raw.toUpperCase());
		return parts.join("+");
	}
	if (raw === "PrintScreen") {
		parts.push("PrtSc");
		return parts.join("+");
	}
	if (raw === "Pause" || raw === "ScrollLock") {
		parts.push(raw);
		return parts.join("+");
	}
	if (parts.length > 0) {
		if (event.key === " " || event.code === "Space") {
			parts.push("Space");
			return parts.join("+");
		}
		if (
			raw === "Insert" ||
			raw === "Delete" ||
			raw === "Home" ||
			raw === "End" ||
			raw === "PageUp" ||
			raw === "PageDown"
		) {
			parts.push(raw);
			return parts.join("+");
		}
		if (/^[A-Z0-9]$/.test(raw)) {
			parts.push(raw);
			return parts.join("+");
		}
		if (/^Digit[0-9]$/.test(event.code)) {
			parts.push(event.code.slice(-1));
			return parts.join("+");
		}
	}
	return null;
}
