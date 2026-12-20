import { OUTBOX_KEY, parseOutbox } from "../data/message-outbox.ts";
import { readSavedDrafts } from "./drafts.ts";

export const REFERENCE_PREFIX = "cst-draft-images:";
export const RELOAD_GRACE_MS = 60_000;
const STAGED_PREFIX = "staged:";
const STAGED_PLAIN_PREFIX = "staged-plain:";
export type ImageReferences = { hashes: string[]; updatedAt: number };

export function isStagedImageRef(ref: string): boolean {
	return ref.startsWith(STAGED_PREFIX) || ref.startsWith(STAGED_PLAIN_PREFIX);
}

export function parseStagedImageRef(ref: string): { captureId: string; stripEnv: boolean } | null {
	if (ref.startsWith(STAGED_PREFIX)) {
		const captureId = ref.slice(STAGED_PREFIX.length);
		return captureId ? { captureId, stripEnv: false } : null;
	}
	if (ref.startsWith(STAGED_PLAIN_PREFIX)) {
		const captureId = ref.slice(STAGED_PLAIN_PREFIX.length);
		return captureId ? { captureId, stripEnv: true } : null;
	}
	return null;
}

export function formatStagedImageRef(captureId: string, stripEnv = false): string {
	return `${stripEnv ? STAGED_PLAIN_PREFIX : STAGED_PREFIX}${captureId}`;
}

export function parseImageHashes(value: string | null): string[] {
	if (value === null) return [];
	const parsed: unknown = JSON.parse(value);
	if (!Array.isArray(parsed) || !parsed.every((hash) => typeof hash === "string")) throw new Error("图片草稿记录损坏");
	// 草稿按位置关联附图与环境信息，只有回收扫描需要去重。
	return parsed;
}

export function readDraftImageHashes(storage: Storage): string[] {
	const hashes = new Set(
		parseOutbox(storage.getItem(OUTBOX_KEY))
			.flatMap((item) => item.images)
			.filter((hash) => !isStagedImageRef(hash)),
	);
	for (let index = 0; index < storage.length; index++) {
		const key = storage.key(index);
		if (key?.startsWith("cst-draft:") && key.endsWith(":images"))
			for (const hash of parseImageHashes(storage.getItem(key))) {
				if (!isStagedImageRef(hash)) hashes.add(hash);
			}
		if (key?.startsWith("cst-draft:") && key.endsWith(":saved"))
			for (const draft of readSavedDrafts(storage, key.slice(0, -6)))
				for (const hash of draft.images) {
					if (!isStagedImageRef(hash)) hashes.add(hash);
				}
	}
	return [...hashes];
}

export function readAllStagedCaptureIds(storage: Storage, excludeOutboxId?: string): Set<string> {
	const ids = new Set<string>();
	const addRef = (ref: string) => {
		const parsed = parseStagedImageRef(ref);
		if (parsed) ids.add(parsed.captureId);
	};
	for (const item of parseOutbox(storage.getItem(OUTBOX_KEY))) {
		if (excludeOutboxId && item.id === excludeOutboxId) continue;
		for (const ref of item.images) addRef(ref);
	}
	for (let index = 0; index < storage.length; index++) {
		const key = storage.key(index);
		if (key?.startsWith("cst-draft:") && key.endsWith(":images")) {
			for (const ref of parseImageHashes(storage.getItem(key))) addRef(ref);
		}
		if (key?.startsWith("cst-draft:") && key.endsWith(":saved")) {
			for (const draft of readSavedDrafts(storage, key.slice(0, -6))) {
				for (const ref of draft.images) addRef(ref);
			}
		}
	}
	return ids;
}

export function retainedImageHashes(
	references: { owner: string; record: ImageReferences }[],
	liveOwners: Set<string>,
	now: number,
): { hashes: Set<string>; staleOwners: string[] } {
	const hashes = new Set<string>();
	const staleOwners: string[] = [];
	for (const { owner, record } of references) {
		if (liveOwners.has(owner) || now - record.updatedAt <= RELOAD_GRACE_MS) {
			for (const hash of record.hashes) hashes.add(hash);
		} else staleOwners.push(owner);
	}
	return { hashes, staleOwners };
}

export function parseImageReferences(value: string): ImageReferences {
	const parsed: unknown = JSON.parse(value);
	if (
		!parsed ||
		typeof parsed !== "object" ||
		!("hashes" in parsed) ||
		!("updatedAt" in parsed) ||
		typeof parsed.updatedAt !== "number" ||
		!Number.isFinite(parsed.updatedAt)
	)
		throw new Error("图片引用记录损坏");
	return { hashes: parseImageHashes(JSON.stringify(parsed.hashes)), updatedAt: parsed.updatedAt };
}
