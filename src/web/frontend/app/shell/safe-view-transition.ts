const WRAPPED_MARKER = Symbol("safeViewTransitionWrapped");

type WrappedStartViewTransition = Document["startViewTransition"] & {
	[WRAPPED_MARKER]?: boolean;
};

function isAbortError(error: unknown): boolean {
	if (error instanceof Error && error.name === "AbortError") return true;
	return typeof error === "object" && error !== null && (error as { name?: unknown }).name === "AbortError";
}

function swallowViewTransitionAbort(error: unknown): void {
	if (isAbortError(error)) return;
	throw error;
}

function wrapViewTransition(vt: ViewTransition): ViewTransition {
	const ready = vt.ready.catch(swallowViewTransitionAbort) as Promise<undefined>;
	const updateCallbackDone = vt.updateCallbackDone.catch(swallowViewTransitionAbort) as Promise<undefined>;
	const finished = vt.finished.catch(swallowViewTransitionAbort) as Promise<undefined>;
	return new Proxy(vt, {
		get(target, prop) {
			if (prop === "ready") return ready;
			if (prop === "updateCallbackDone") return updateCallbackDone;
			if (prop === "finished") return finished;
			const value = Reflect.get(target, prop, target);
			return typeof value === "function" ? value.bind(target) : value;
		},
	});
}

/**
 * Wraps `document.startViewTransition` so interrupted route transitions (`AbortError`)
 * settle cleanly without leaking unhandled promise rejections into `window`.
 */
export function installSafeViewTransition(doc: Pick<Document, "startViewTransition">): () => void {
	const current = doc.startViewTransition as WrappedStartViewTransition | undefined;
	if (typeof current !== "function" || current[WRAPPED_MARKER]) {
		return () => {};
	}
	const original = current;
	const wrapped: WrappedStartViewTransition = function startViewTransitionSafe(
		this: Document,
		callbackOptions?: ViewTransitionUpdateCallback | StartViewTransitionOptions,
	): ViewTransition {
		const raw = original.call(this, callbackOptions as ViewTransitionUpdateCallback);
		return wrapViewTransition(raw);
	};
	wrapped[WRAPPED_MARKER] = true;
	doc.startViewTransition = wrapped;
	return () => {
		if (doc.startViewTransition === wrapped) {
			doc.startViewTransition = original;
		}
	};
}
