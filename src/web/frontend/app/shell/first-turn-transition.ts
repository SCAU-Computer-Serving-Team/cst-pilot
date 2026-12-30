export type FirstTurnHandoff = {
	sessionId: string;
	composerTop: number;
	composerWidth: number;
	composerHeight: number;
	capturedAt: number;
};

export type FirstTurnExitEvent = {
	sessionId: string;
	composerHeight: number;
};

const HANDOFF_TTL_MS = 1500;

let pendingHandoff: FirstTurnHandoff | null = null;
const exitListeners = new Set<(event: FirstTurnExitEvent) => void>();

function motionAllowed(): boolean {
	if (typeof window === "undefined" || typeof document === "undefined") return false;
	if (document.hidden) return false;
	return !window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
}

/**
 * Captures the Home composer's viewport geometry right before transitioning into a newly created
 * session so `Chat` can run a true 250ms FLIP dock from center (`600px`) to bottom (`816px`)
 * while the welcome sky and heading fade behind live chat turn animations.
 */
export function captureFirstTurnHandoff(sessionId: string | undefined): FirstTurnHandoff | null {
	if (!sessionId || !motionAllowed()) return null;
	const el =
		document.querySelector<HTMLElement>(".composer-shell--home .composer") ??
		document.querySelector<HTMLElement>(".composer-shell--home");
	if (!el) return null;
	const rect = el.getBoundingClientRect();
	if (rect.width <= 0 || rect.height <= 0) return null;
	const handoff: FirstTurnHandoff = {
		sessionId,
		composerTop: rect.top,
		composerWidth: rect.width,
		composerHeight: rect.height,
		capturedAt: performance.now(),
	};
	pendingHandoff = handoff;
	const exitEvent: FirstTurnExitEvent = { sessionId, composerHeight: rect.height };
	for (const listener of exitListeners) {
		listener(exitEvent);
	}
	return handoff;
}

/** Consumes a matching pending Home -> Chat first-turn handoff once. */
export function consumeFirstTurnHandoff(sessionId: string | undefined): FirstTurnHandoff | null {
	if (!sessionId || !pendingHandoff) return null;
	const current = pendingHandoff;
	pendingHandoff = null;
	if (current.sessionId !== sessionId) return null;
	if (performance.now() - current.capturedAt > HANDOFF_TTL_MS) return null;
	if (!motionAllowed()) return null;
	return current;
}

/** Subscribes `WorkspaceLayout` to mount the 240ms fading welcome backdrop behind the entering chat. */
export function subscribeFirstTurnExit(listener: (event: FirstTurnExitEvent) => void): () => void {
	exitListeners.add(listener);
	return () => {
		exitListeners.delete(listener);
	};
}

/** Clears any unconsumed handoff (for tests or navigation cancellation). */
export function clearFirstTurnHandoff(): void {
	pendingHandoff = null;
}
