const WRAPPED_MARKER = Symbol("safeViewTransitionWrapped");

type WrappedStartViewTransition = Document["startViewTransition"] & {
	[WRAPPED_MARKER]?: boolean;
};

function isAbortError(error: unknown): boolean {
	const name =
		error instanceof Error
			? error.name
			: typeof error === "object" && error !== null
				? (error as { name?: unknown }).name
				: undefined;
	return name === "AbortError" || name === "InvalidStateError";
}

function createSkippedViewTransition(
	callbackOptions?: ViewTransitionUpdateCallback | StartViewTransitionOptions,
): ViewTransition {
	const update = typeof callbackOptions === "function" ? callbackOptions : callbackOptions?.update;
	const updateCallbackDone = Promise.resolve()
		.then(() => update?.())
		.then(() => undefined);
	const settled = updateCallbackDone.catch(swallowViewTransitionAbort) as Promise<undefined>;
	return {
		ready: Promise.resolve(undefined),
		updateCallbackDone: settled,
		finished: settled,
		skipTransition() {},
		types: new Set<string>(),
	} as unknown as ViewTransition;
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
 * Wraps `document.startViewTransition` so interrupted or hidden-tab route transitions
 * (`AbortError` / `InvalidStateError`) settle cleanly without leaking unhandled rejections.
 */
export function installSafeViewTransition(
	doc: Pick<Document, "startViewTransition"> & { hidden?: boolean },
): () => void {
	const current = doc.startViewTransition as WrappedStartViewTransition | undefined;
	if (typeof current !== "function" || current[WRAPPED_MARKER]) {
		return () => {};
	}
	const original = current;
	const wrapped: WrappedStartViewTransition = function startViewTransitionSafe(
		this: Document,
		callbackOptions?: ViewTransitionUpdateCallback | StartViewTransitionOptions,
	): ViewTransition {
		if (this.hidden) {
			return createSkippedViewTransition(callbackOptions);
		}
		try {
			const raw = original.call(this, callbackOptions as ViewTransitionUpdateCallback);
			return wrapViewTransition(raw);
		} catch (error) {
			if (isAbortError(error)) {
				return createSkippedViewTransition(callbackOptions);
			}
			throw error;
		}
	};
	wrapped[WRAPPED_MARKER] = true;
	doc.startViewTransition = wrapped;
	return () => {
		if (doc.startViewTransition === wrapped) {
			doc.startViewTransition = original;
		}
	};
}
