import { keyEventToCaptureHotkeySpec } from "../settings/capture-hotkey.ts";

export function formatVoiceHotkeyLabel(raw: string): string {
	switch (raw.trim().toLowerCase()) {
		case "":
		case "ralt":
		case "altright":
		case "rightalt":
			return "右 Alt";
		case "lalt":
		case "altleft":
		case "leftalt":
			return "左 Alt";
		case "rctrl":
		case "controlright":
		case "rightctrl":
			return "右 Ctrl";
		case "lctrl":
		case "controlleft":
		case "leftctrl":
			return "左 Ctrl";
		default:
			return raw
				.split("+")
				.map((s) => s.trim())
				.filter(Boolean)
				.join(" + ");
	}
}

export function isStandaloneModifierVoiceHotkey(spec: string): boolean {
	const norm = spec.trim().toLowerCase();
	return norm === "ralt" || norm === "lalt" || norm === "rctrl" || norm === "lctrl";
}

type VoiceKeyEventLike = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey"> & {
	getModifierState?: (key: string) => boolean;
};

function isAltGraphEvent(event: VoiceKeyEventLike): boolean {
	return event.key === "AltGraph" || Boolean(event.getModifierState?.("AltGraph"));
}

/**
 * Extracts a standalone modifier hotkey (`RAlt`, `LAlt`, `RCtrl`, `LCtrl`) only when no other
 * modifier (including `AltGraph` / `Ctrl+Alt`) is held. Used by the hotkey recorder to stage
 * a standalone modifier until clean `keyup` so combos like `Ctrl+Shift+V` never commit `LCtrl`.
 */
export function standaloneModifierFromKeyEvent(event: VoiceKeyEventLike): string | null {
	if (event.metaKey || event.shiftKey || isAltGraphEvent(event)) return null;
	if (event.code === "AltRight" && !event.ctrlKey) return "RAlt";
	if (event.code === "AltLeft" && !event.ctrlKey) return "LAlt";
	if (event.code === "ControlRight" && !event.altKey) return "RCtrl";
	if (event.code === "ControlLeft" && !event.altKey) return "LCtrl";
	return null;
}

export function keyEventToVoiceHotkeySpec(event: VoiceKeyEventLike): string | null {
	if (event.metaKey || event.key === "Meta" || event.key === "OS" || isAltGraphEvent(event)) return null;
	if (event.key === "Escape") return null;

	const standalone = standaloneModifierFromKeyEvent(event);
	if (standalone) return standalone;

	return keyEventToCaptureHotkeySpec(event);
}

export function matchesVoiceHotkeyDown(spec: string, event: VoiceKeyEventLike): boolean {
	if (event.metaKey || isAltGraphEvent(event)) return false;
	const norm = spec.trim().toLowerCase();
	if (norm === "ralt") return event.code === "AltRight" && !event.ctrlKey && !event.shiftKey;
	if (norm === "lalt") return event.code === "AltLeft" && !event.ctrlKey && !event.shiftKey;
	if (norm === "rctrl") return event.code === "ControlRight" && !event.altKey && !event.shiftKey;
	if (norm === "lctrl") return event.code === "ControlLeft" && !event.altKey && !event.shiftKey;
	const recorded = keyEventToCaptureHotkeySpec(event);
	return recorded !== null && recorded.toLowerCase() === norm;
}

function normalizeMainKeyUp(event: Pick<KeyboardEvent, "key" | "code">): string {
	if (event.key === "PrintScreen" || event.code === "PrintScreen") return "prtsc";
	if (event.key === " ") return "space";
	return event.key.toLowerCase();
}

export function matchesVoiceHotkeyUp(
	spec: string,
	event: Pick<KeyboardEvent, "key" | "code">,
	pressedCode?: string | null,
): boolean {
	if (pressedCode && event.code === pressedCode) return true;
	const norm = spec.trim().toLowerCase();
	if (norm === "ralt") return event.code === "AltRight";
	if (norm === "lalt") return event.code === "AltLeft";
	if (norm === "rctrl") return event.code === "ControlRight";
	if (norm === "lctrl") return event.code === "ControlLeft";
	const mainKey = spec.split("+").at(-1)?.trim().toLowerCase() ?? "";
	const keyNorm = normalizeMainKeyUp(event);
	if (keyNorm === mainKey || event.code.toLowerCase() === mainKey) return true;
	const modifier = keyNorm === "control" ? "ctrl" : keyNorm;
	return norm
		.split("+")
		.slice(0, -1)
		.some((part) => part.trim() === modifier);
}
