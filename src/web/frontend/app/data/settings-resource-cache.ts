import { apiJson, runBackgroundRequest } from "./api.ts";

export const settingsPaths = [
	"/api/settings",
	"/api/auth",
	"/api/models",
	"/api/settings/auto-naming",
	"/api/settings/web-search",
	"/api/settings/capture",
	"/api/settings/voice",
] as const;

type Listener = (value: unknown | undefined, error?: Error) => void;
type Entry = {
	value?: unknown;
	fresh: boolean;
	generation: number;
	pending?: Promise<unknown>;
	listeners: Set<Listener>;
};
const entries = new Map<string, Entry>();
function entry(path: string): Entry {
	let current = entries.get(path);
	if (!current) {
		current = { fresh: false, generation: 0, listeners: new Set() };
		entries.set(path, current);
	}
	return current;
}

const voicePath = "/api/settings/voice";
let voicePackage: unknown;
let packageRevision = 0;

export function voicePackageRevision(): number {
	return packageRevision;
}

// 包进度独立于设置版本。仅合并已确认值，不能把待刷新的旧设置标为最新。
export function updateVoicePackage(pkg: object, expectedRevision = packageRevision): void {
	if (expectedRevision !== packageRevision) return;
	packageRevision++;
	voicePackage = pkg;
	const current = entry(voicePath);
	if (!settingReady(voicePath)) {
		void loadSetting(voicePath, { background: true }).catch(() => {});
		return;
	}
	current.value = { ...(current.value as object), package: pkg };
	for (const listener of current.listeners) listener(current.value);
}

function mergeVoiceProgress<T>(path: string, value: T, revision: number): T {
	return path === voicePath && revision !== packageRevision ? { ...value, package: voicePackage } : value;
}

export function cachedSetting<T>(path: string): T | undefined {
	return settingReady(path) ? (entry(path).value as T) : undefined;
}
export function settingReady(path: string): boolean {
	const current = entry(path);
	return current.fresh && current.value !== undefined;
}
export function subscribeSetting(path: string, listener: Listener): () => void {
	const current = entry(path);
	current.listeners.add(listener);
	return () => current.listeners.delete(listener);
}
export function invalidateSetting(path: string): void {
	const current = entry(path);
	current.generation++;
	current.fresh = false;
	current.pending = undefined;
}
export function settingGeneration(path: string): number {
	return entry(path).generation;
}
export function cacheSetting<T>(path: string, value: T, expectedGeneration?: number): boolean {
	const current = entry(path);
	if (expectedGeneration !== undefined && current.generation !== expectedGeneration) return false;
	current.generation++;
	current.pending = undefined;
	current.value = value;
	current.fresh = true;
	for (const listener of current.listeners) listener(value);
	return true;
}
export function loadSetting<T>(path: string, options?: { background?: boolean }): Promise<T> {
	const current = entry(path);
	if (settingReady(path)) return Promise.resolve(current.value as T);
	if (current.pending) return current.pending as Promise<T>;
	const generation = current.generation;
	const revision = packageRevision;
	const read = () => apiJson<T>(path, { background: options?.background, signal: AbortSignal.timeout(15_000) });
	const request = (options?.background ? runBackgroundRequest(read) : read())
		.then(
			(response) => {
				if (current.generation !== generation) return loadSetting<T>(path, options);
				const value = mergeVoiceProgress(path, response, revision);
				current.value = value;
				current.fresh = true;
				for (const listener of current.listeners) listener(value);
				return value;
			},
			(cause: unknown) => {
				if (current.generation !== generation) return loadSetting<T>(path, options);
				const error = cause instanceof Error ? cause : new Error("设置加载失败，请重试。");
				for (const listener of current.listeners) listener(undefined, error);
				throw error;
			},
		)
		.finally(() => {
			if (current.pending === request) current.pending = undefined;
		});
	current.pending = request;
	return request;
}
export async function patchSetting<T>(path: string, patch: Record<string, unknown>): Promise<void> {
	const generation = settingGeneration(path);
	const revision = packageRevision;
	const saved = await apiJson<T>(path, { method: "PATCH", body: patch });
	if (!cacheSetting(path, mergeVoiceProgress(path, saved, revision), generation)) {
		// 复用设置变更触发的读取；读取错误由订阅者展示。
		void loadSetting<T>(path).catch(() => {});
	}
}

export function preloadSettings(paths: readonly string[] = settingsPaths): Promise<PromiseSettledResult<unknown>[]> {
	return Promise.allSettled(paths.map((path) => loadSetting(path, { background: true })));
}
