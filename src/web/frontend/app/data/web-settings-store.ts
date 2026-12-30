import { useEffect, useState } from "react";
import { subscribeGlobalEvents } from "./event-stream.ts";
import { invalidateSetting, loadSetting } from "./settings-resource-cache.ts";
import { persistThemePreference, readClientTheme } from "./theme-preference.ts";
import {
	createWebSettingsStore,
	type KeyboardFocusStyle,
	normalizeKeyboardFocusStyle,
	type WebSettingsResponse,
	type WebSettingsSnapshot,
} from "./web-settings-core.ts";

export { type KeyboardFocusStyle, normalizeKeyboardFocusStyle };

function readDomSettings(): WebSettingsSnapshot {
	if (typeof document === "undefined") {
		return { theme: "system", keyboardFocusStyle: "brackets" };
	}
	const theme = readClientTheme();
	const keyboardFocusStyle = normalizeKeyboardFocusStyle(document.documentElement.dataset.kbdFocus);
	return { theme, keyboardFocusStyle };
}

function applyDomSettings(snapshot: WebSettingsSnapshot): void {
	if (typeof document === "undefined") return;
	if (document.documentElement.dataset.theme !== snapshot.theme) {
		document.documentElement.dataset.theme = snapshot.theme;
	}
	if (document.documentElement.dataset.kbdFocus !== snapshot.keyboardFocusStyle) {
		document.documentElement.dataset.kbdFocus = snapshot.keyboardFocusStyle;
	}
	persistThemePreference(snapshot.theme);
}

const defaultStore = createWebSettingsStore({
	fetchSettings: () => loadSetting<WebSettingsResponse>("/api/settings"),
	invalidateSettings: () => invalidateSetting("/api/settings"),
	subscribeEvents: subscribeGlobalEvents,
	readInitial: readDomSettings,
	applyToDom: applyDomSettings,
});

export function updateCachedWebSettings(partial: Partial<WebSettingsSnapshot>): void {
	defaultStore.update(partial);
}

export function useWebSettings(enabled = true): WebSettingsSnapshot {
	const [snapshot, setSnapshot] = useState<WebSettingsSnapshot>(() => defaultStore.getSnapshot());
	useEffect(() => {
		if (!enabled) return;
		setSnapshot(defaultStore.getSnapshot());
		return defaultStore.subscribe(setSnapshot);
	}, [enabled]);
	return snapshot;
}
