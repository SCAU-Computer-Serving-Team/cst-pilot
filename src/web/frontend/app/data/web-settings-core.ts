export type ThemePreference = "system" | "light" | "dark";
export type KeyboardFocusStyle = "brackets" | "rail";

export type WebSettingsSnapshot = {
	theme: ThemePreference;
	keyboardFocusStyle: KeyboardFocusStyle;
};

export type WebSettingsResponse = {
	theme?: string;
	keyboardFocusStyle?: string;
};

export type WebSettingsEventHandler = (
	name: "open" | "state" | "reset" | "error",
	event: MessageEvent | undefined,
) => void;

type StoreDeps = {
	fetchSettings: () => Promise<WebSettingsResponse>;
	invalidateSettings?: () => void;
	subscribeEvents: (handler: WebSettingsEventHandler) => () => void;
	readInitial?: () => WebSettingsSnapshot;
	applyToDom?: (snapshot: WebSettingsSnapshot) => void;
};

export function normalizeKeyboardFocusStyle(raw: unknown): KeyboardFocusStyle {
	return raw === "rail" ? "rail" : "brackets";
}

function normalizeTheme(raw: unknown, fallback: ThemePreference): ThemePreference {
	return raw === "light" || raw === "dark" || raw === "system" ? raw : fallback;
}

export function createWebSettingsStore(deps: StoreDeps) {
	let snapshot: WebSettingsSnapshot = deps.readInitial
		? deps.readInitial()
		: { theme: "light", keyboardFocusStyle: "brackets" };
	let loaded = false;
	let revision = 0;
	let pending: Promise<WebSettingsSnapshot> | null = null;
	let refreshAgain = false;
	let sawStreamError = false;
	let hasSubscribed = false;
	let unsubscribeEvents: (() => void) | null = null;
	const listeners = new Set<(next: WebSettingsSnapshot) => void>();

	const notify = () => {
		for (const listener of listeners) listener(snapshot);
	};

	const commit = (next: WebSettingsSnapshot) => {
		const changed = next.theme !== snapshot.theme || next.keyboardFocusStyle !== snapshot.keyboardFocusStyle;
		snapshot = next;
		deps.applyToDom?.(snapshot);
		if (changed) notify();
	};

	const refresh = (invalidate = false): Promise<WebSettingsSnapshot> => {
		if (invalidate) {
			revision++;
			refreshAgain = Boolean(pending);
			deps.invalidateSettings?.();
		}
		if (pending) return pending;
		// Defer until pending has been assigned, including synchronous dependency errors.
		pending = Promise.resolve().then(async () => {
			try {
				do {
					refreshAgain = false;
					const requestRevision = revision;
					try {
						const data = await deps.fetchSettings();
						if (revision === requestRevision) {
							loaded = true;
							commit({
								theme: normalizeTheme(data.theme, snapshot.theme),
								keyboardFocusStyle: normalizeKeyboardFocusStyle(data.keyboardFocusStyle),
							});
						}
					} catch {
						/* Keep the last snapshot; readiness and later events can retry. */
					}
				} while (refreshAgain);
				return snapshot;
			} finally {
				pending = null;
			}
		});
		return pending;
	};

	const ensureStream = () => {
		if (unsubscribeEvents || listeners.size === 0) return;
		unsubscribeEvents = deps.subscribeEvents((name, event) => {
			if (name === "error") {
				sawStreamError = true;
				return;
			}
			if (name === "open") {
				if (sawStreamError) {
					sawStreamError = false;
					void refresh(true);
				} else if (!loaded && !pending) {
					void refresh();
				} else if (!loaded && pending) {
					// A read begun before stream readiness may fail after the open event.
					void pending.then(() => {
						if (!loaded) void refresh();
					});
				}
				return;
			}
			if (name === "reset") {
				sawStreamError = false;
				void refresh(true);
				return;
			}
			if (name !== "state") return;
			try {
				const payload = JSON.parse(event?.data ?? "null") as { type?: string } | null;
				if (payload?.type === "settings_changed") void refresh(true);
			} catch {
				/* 忽略格式异常事件。 */
			}
		});
	};

	const releaseStream = () => {
		if (listeners.size > 0 || !unsubscribeEvents) return;
		unsubscribeEvents();
		unsubscribeEvents = null;
		sawStreamError = false;
	};

	return {
		getSnapshot: () => snapshot,
		update: (partial: Partial<WebSettingsSnapshot>) => {
			revision++;
			loaded = true;
			commit({
				theme: partial.theme !== undefined ? normalizeTheme(partial.theme, snapshot.theme) : snapshot.theme,
				keyboardFocusStyle:
					partial.keyboardFocusStyle !== undefined
						? normalizeKeyboardFocusStyle(partial.keyboardFocusStyle)
						: snapshot.keyboardFocusStyle,
			});
		},
		subscribe: (listener: (next: WebSettingsSnapshot) => void): (() => void) => {
			const resubscribing = listeners.size === 0 && hasSubscribed;
			listeners.add(listener);
			ensureStream();
			hasSubscribed = true;
			if (resubscribing) void refresh(true);
			else if (!loaded) void refresh();
			return () => {
				listeners.delete(listener);
				releaseStream();
			};
		},
		refresh,
	};
}
