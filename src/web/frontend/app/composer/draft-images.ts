import { ApiFailure, apiJson } from "../data/api.ts";
import type { CapturedEnvContext } from "../data/types.ts";
import {
	formatStagedImageRef,
	type ImageReferences,
	isStagedImageRef,
	parseImageReferences,
	parseStagedImageRef,
	REFERENCE_PREFIX,
	readAllStagedCaptureIds,
	readDraftImageHashes,
	retainedImageHashes,
} from "./draft-image-references.ts";

export type DraftImageMeta = {
	envContext?: CapturedEnvContext;
	captureId?: string;
};

export type DraftImage = {
	instanceId: string;
	hash: string;
	mimeType: string;
	blob: Blob;
	url: string;
	envContext?: CapturedEnvContext;
	captureId?: string;
};

/**
 * Per-draft-key in-memory metadata (never keyed by sha256 and never persisted to sessionStorage),
 * preventing identical image bytes from inheriting another attachment's envContext (`P0-07`, `P1-20`).
 */
const draftKeyImageMeta = new Map<
	string,
	Array<{ hash: string; envContext?: CapturedEnvContext; captureId?: string }>
>();
export type OutboxImagePreview = {
	instanceId: string;
	hash: string;
	mimeType: string;
	url: string;
	envContext?: CapturedEnvContext;
};

const outboxImageMeta = new Map<string, Array<DraftImageMeta | undefined>>();
type OutboxPreviewEntry = {
	items: OutboxImagePreview[];
	readers: number;
	retired: boolean;
	expired?: boolean;
	idleTimer?: number;
};
const outboxImagePreviews = new Map<string, OutboxPreviewEntry>();

function disposePreviews(entry: OutboxPreviewEntry): void {
	if (entry.retired && entry.readers === 0) {
		for (const item of entry.items) URL.revokeObjectURL(item.url);
	}
}

export function setOutboxImagePreviews(messageId: string, images: readonly DraftImage[]): void {
	releaseOutboxImagePreviews(messageId);
	if (!images.length || typeof URL === "undefined" || typeof URL.createObjectURL !== "function") return;
	const items: OutboxImagePreview[] = images.map((image) => ({
		instanceId: image.instanceId,
		hash: image.hash,
		mimeType: image.mimeType,
		url: URL.createObjectURL(image.blob),
		envContext: image.envContext,
	}));
	outboxImagePreviews.set(messageId, { items, readers: 0, retired: false });
}

export function getOutboxImagePreviews(messageId: string): readonly OutboxImagePreview[] | undefined {
	return outboxImagePreviews.get(messageId)?.items;
}

/** 正式图片解码完成或气泡卸载前，已打开的灯箱与缩略图继续持有同一 URL。 */
export function holdOutboxImagePreviews(messageId: string, items: readonly OutboxImagePreview[]): () => void {
	const entry = outboxImagePreviews.get(messageId);
	if (!entry || entry.items !== items) return () => {};
	entry.readers++;
	let released = false;
	return () => {
		if (released) return;
		released = true;
		entry.readers--;
		if (entry.readers === 0 && entry.expired && outboxImagePreviews.get(messageId) === entry) {
			releaseOutboxImagePreviews(messageId);
		} else {
			disposePreviews(entry);
		}
	};
}

/** 已确认入箱但未打开的历史会话，最终释放无界面持有的预览。 */
export function sweepUnownedOutboxPreview(messageId: string): void {
	const entry = outboxImagePreviews.get(messageId);
	if (!entry || entry.idleTimer !== undefined || typeof window === "undefined") return;
	entry.idleTimer = window.setTimeout(() => {
		entry.idleTimer = undefined;
		entry.expired = true;
		if (entry.readers === 0 && outboxImagePreviews.get(messageId) === entry) releaseOutboxImagePreviews(messageId);
	}, 60_000);
}

export function releaseOutboxImagePreviews(messageId: string): void {
	const entry = outboxImagePreviews.get(messageId);
	if (!entry) return;
	outboxImagePreviews.delete(messageId);
	if (entry.idleTimer !== undefined) window.clearTimeout(entry.idleTimer);
	entry.retired = true;
	disposePreviews(entry);
}

export function setDraftKeyImageMeta(draftKey: string, images: readonly DraftImage[]): void {
	if (images.length === 0) {
		draftKeyImageMeta.delete(draftKey);
		return;
	}
	draftKeyImageMeta.set(
		draftKey,
		images.map((image) => ({
			hash: image.hash,
			envContext: image.envContext,
			captureId: image.captureId,
		})),
	);
}

export function readDraftKeyImageMeta(draftKey: string, hashes: readonly string[]): (DraftImageMeta | undefined)[] {
	const saved = draftKeyImageMeta.get(draftKey);
	if (!saved || saved.length !== hashes.length) return hashes.map(() => undefined);
	return hashes.map((hash, idx) => {
		const entry = saved[idx];
		if (!entry || entry.hash !== hash) return undefined;
		return entry.envContext || entry.captureId
			? { envContext: entry.envContext, captureId: entry.captureId }
			: undefined;
	});
}

export function clearDraftKeyImageMeta(draftKey: string): void {
	draftKeyImageMeta.delete(draftKey);
}

export function setOutboxImageMeta(messageId: string, metas: readonly (DraftImageMeta | undefined)[]): void {
	if (!metas.some((m) => m?.envContext || m?.captureId)) {
		outboxImageMeta.delete(messageId);
		return;
	}
	outboxImageMeta.set(
		messageId,
		metas.map((m) => (m ? { envContext: m.envContext, captureId: m.captureId } : undefined)),
	);
}

export function getOutboxImageMeta(messageId: string): readonly (DraftImageMeta | undefined)[] | undefined {
	return outboxImageMeta.get(messageId);
}

export function deleteOutboxImageMeta(messageId: string): void {
	outboxImageMeta.delete(messageId);
}

const CAPTURE_CLAIMANT_STORAGE_KEY = "cst-capture-claimant-id";
let fallbackClaimantId: string | undefined;

/** Returns a stable per-tab capture ownership ID persisted in `sessionStorage` across reloads (P1-03 / P1-06). */
export function getWebCaptureClaimantId(): string {
	if (typeof sessionStorage !== "undefined") {
		try {
			const existing = sessionStorage.getItem(CAPTURE_CLAIMANT_STORAGE_KEY);
			if (existing && /^[A-Za-z0-9_-]{8,96}$/.test(existing)) return existing;
			const created =
				typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
					? `web-${crypto.randomUUID()}`
					: `web-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
			sessionStorage.setItem(CAPTURE_CLAIMANT_STORAGE_KEY, created);
			return created;
		} catch {
			/* 隐私模式或 storage 禁用时退回页内内存标识 */
		}
	}
	fallbackClaimantId ??=
		typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
			? `web-${crypto.randomUUID()}`
			: `web-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
	return fallbackClaimantId;
}

export function deleteStagedCaptureBestEffort(captureId?: string): void {
	if (!captureId) return;
	const claimant = encodeURIComponent(getWebCaptureClaimantId());
	void apiJson(`/api/capture/${encodeURIComponent(captureId)}?claimant=${claimant}`, { method: "DELETE" }).catch(
		() => {},
	);
}

export function deleteStagedCaptureIfUnreferenced(captureId?: string, excludeOutboxId?: string): void {
	if (!captureId) return;
	if (typeof sessionStorage !== "undefined") {
		try {
			const stillUsed = readAllStagedCaptureIds(sessionStorage, excludeOutboxId);
			if (stillUsed.has(captureId)) return;
		} catch {
			// 存储记录损坏时不贸然删除，防止误删仍在引用的暂存截图
			return;
		}
	}
	deleteStagedCaptureBestEffort(captureId);
}

const supported = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
const budget = 12 * 1024 * 1024;
const lockName = "cst-draft-images:storage";
const ownerLockPrefix = "cst-draft-images:owner:";
const pending = new Map<string, number>();
let owner: string | undefined;
let ownerReady: Promise<void> | undefined;

function ensureOwner(): Promise<void> {
	if (ownerReady) return ownerReady;
	owner = crypto.randomUUID();
	window.addEventListener("pagehide", () => {
		try {
			publishReferences();
		} catch {
			/* 保留已有引用，下一次启动再尝试回收。 */
		}
	});
	ownerReady = navigator.locks
		? new Promise<void>((resolve, reject) => {
				void navigator.locks
					.request(`${ownerLockPrefix}${owner}`, () => {
						resolve();
						return new Promise<void>(() => {});
					})
					.catch(reject);
			})
		: Promise.resolve();
	return ownerReady;
}

async function withImageLock<T>(work: () => Promise<T>): Promise<T> {
	await ensureOwner();
	return navigator.locks ? navigator.locks.request(lockName, work) : work();
}

function publishReferences() {
	localStorage.setItem(
		`${REFERENCE_PREFIX}${owner}`,
		JSON.stringify({
			hashes: [...new Set([...readDraftImageHashes(sessionStorage), ...pending.keys()])],
			updatedAt: Date.now(),
		}),
	);
}

function openDb(): Promise<IDBDatabase> {
	return new Promise((resolve, reject) => {
		const request = indexedDB.open("cst-web-drafts", 1);
		request.onupgradeneeded = () => request.result.createObjectStore("images");
		request.onsuccess = () => resolve(request.result);
		request.onerror = () => reject(request.error);
	});
}

async function store(key: string, value?: Blob): Promise<Blob | undefined> {
	const db = await openDb();
	try {
		return await new Promise<Blob | undefined>((resolve, reject) => {
			const tx = db.transaction("images", value ? "readwrite" : "readonly");
			const request = value ? tx.objectStore("images").put(value, key) : tx.objectStore("images").get(key);
			let result: Blob | undefined;
			request.onsuccess = () => {
				result = value ?? request.result;
			};
			tx.oncomplete = () => resolve(result);
			tx.onerror = tx.onabort = () => reject(tx.error ?? new Error("图片存储失败"));
		});
	} finally {
		db.close();
	}
}

/** 调用者先同步 sessionStorage，再发布全部会话的引用；缺少跨页锁时只发布，不回收。 */
export async function collectDraftImages(): Promise<number> {
	return withImageLock(async () => {
		publishReferences();
		if (!navigator.locks) return 0;
		const live = await navigator.locks.query();
		const liveOwners = new Set(
			live.held?.flatMap((lock) =>
				lock.name?.startsWith(ownerLockPrefix) ? [lock.name.slice(ownerLockPrefix.length)] : [],
			),
		);
		const references: { owner: string; record: ImageReferences }[] = [];
		for (let index = 0; index < localStorage.length; index++) {
			const key = localStorage.key(index);
			if (!key?.startsWith(REFERENCE_PREFIX)) continue;
			const value = localStorage.getItem(key);
			if (value !== null)
				references.push({ owner: key.slice(REFERENCE_PREFIX.length), record: parseImageReferences(value) });
		}
		if ([...liveOwners].some((liveOwner) => !references.some((reference) => reference.owner === liveOwner))) return 0;
		const retained = retainedImageHashes(references, liveOwners, Date.now());
		const db = await openDb();
		let deleted = 0;
		try {
			await new Promise<void>((resolve, reject) => {
				const tx = db.transaction("images", "readwrite");
				const cursor = tx.objectStore("images").openCursor();
				cursor.onsuccess = () => {
					const row = cursor.result;
					if (!row) return;
					if (typeof row.key === "string" && !retained.hashes.has(row.key)) {
						row.delete();
						deleted++;
					}
					row.continue();
				};
				tx.oncomplete = () => resolve();
				tx.onerror = tx.onabort = () => reject(tx.error ?? new Error("图片回收失败"));
			});
			for (const stale of retained.staleOwners) localStorage.removeItem(`${REFERENCE_PREFIX}${stale}`);
			return deleted;
		} finally {
			db.close();
		}
	});
}

export async function releaseImageHolds(images: DraftImage[]): Promise<void> {
	const idbImages = images.filter((image) => !isStagedImageRef(image.hash));
	if (idbImages.length === 0) return;
	await withImageLock(async () => {
		for (const { hash } of idbImages) {
			const count = pending.get(hash) ?? 0;
			if (count <= 1) pending.delete(hash);
			else pending.set(hash, count - 1);
		}
		publishReferences();
	});
	await collectDraftImages();
}

export type StagedCaptureImage = {
	id: string;
	file: File;
	envContext?: CapturedEnvContext;
	stripEnv?: boolean;
};

export function stripCaptureEnv<T extends StagedCaptureImage>(
	capture: T,
): Omit<T, "envContext" | "stripEnv"> & { envContext?: undefined; stripEnv: true } {
	return { ...capture, envContext: undefined, stripEnv: true };
}

function hasValidImageSignature(bytes: Uint8Array, mimeType: string): boolean {
	if (bytes.length === 0) return false;
	switch (mimeType) {
		case "image/png":
			return (
				bytes.length >= 8 &&
				bytes[0] === 0x89 &&
				bytes[1] === 0x50 &&
				bytes[2] === 0x4e &&
				bytes[3] === 0x47 &&
				bytes[4] === 0x0d &&
				bytes[5] === 0x0a &&
				bytes[6] === 0x1a &&
				bytes[7] === 0x0a
			);
		case "image/jpeg":
			return bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff;
		case "image/gif":
			return (
				bytes.length >= 6 &&
				bytes[0] === 0x47 &&
				bytes[1] === 0x49 &&
				bytes[2] === 0x46 &&
				bytes[3] === 0x38 &&
				(bytes[4] === 0x37 || bytes[4] === 0x39) &&
				bytes[5] === 0x61
			);
		case "image/webp":
			return (
				bytes.length >= 12 &&
				bytes[0] === 0x52 &&
				bytes[1] === 0x49 &&
				bytes[2] === 0x46 &&
				bytes[3] === 0x46 &&
				bytes[8] === 0x57 &&
				bytes[9] === 0x45 &&
				bytes[10] === 0x42 &&
				bytes[11] === 0x50
			);
		default:
			return false;
	}
}

async function verifyImageBytes(bytes: ArrayBuffer, mimeType: string): Promise<void> {
	if (!hasValidImageSignature(new Uint8Array(bytes), mimeType)) {
		throw new Error("图片不完整或格式已损坏，无法添加");
	}
	if (typeof createImageBitmap === "function") {
		try {
			const bitmap = await createImageBitmap(new Blob([bytes], { type: mimeType }));
			bitmap.close();
		} catch {
			throw new Error("图片不完整或格式已损坏，无法添加");
		}
	}
}

function checkImageBudget(file: File, currentBytes: number): void {
	if (!supported.has(file.type)) throw new Error("仅支持 PNG、JPEG、GIF、WebP 图片");
	if (file.size + currentBytes > budget) throw new Error("图片总大小不能超过 12 MiB");
}

/** 已领取的截图保留服务端暂存引用，不写入 IndexedDB。 */
export function addStagedCaptureImage(capture: StagedCaptureImage, currentBytes: number): DraftImage {
	const { id, file, envContext, stripEnv } = capture;
	checkImageBudget(file, currentBytes);
	return {
		instanceId: crypto.randomUUID(),
		hash: formatStagedImageRef(id, stripEnv),
		blob: file,
		mimeType: file.type,
		url: URL.createObjectURL(file),
		envContext: stripEnv ? undefined : envContext,
		captureId: id,
	};
}

export async function addImage(file: File, currentBytes: number, envContext?: CapturedEnvContext): Promise<DraftImage> {
	checkImageBudget(file, currentBytes);
	const bytes = await file.arrayBuffer();
	await verifyImageBytes(bytes, file.type);
	const hash = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)), (value) =>
		value.toString(16).padStart(2, "0"),
	).join("");
	await withImageLock(async () => {
		pending.set(hash, (pending.get(hash) ?? 0) + 1);
		try {
			publishReferences();
			await store(hash, file);
		} catch (error) {
			const count = pending.get(hash) ?? 1;
			if (count === 1) pending.delete(hash);
			else pending.set(hash, count - 1);
			throw error;
		}
	});
	return {
		instanceId: crypto.randomUUID(),
		hash,
		blob: file,
		mimeType: file.type,
		url: URL.createObjectURL(file),
		envContext,
	};
}

export async function loadImages(
	hashes: string[],
	metas?: readonly (DraftImageMeta | undefined)[],
): Promise<DraftImage[]> {
	const images: DraftImage[] = [];
	let remaining = budget;
	try {
		for (let index = 0; index < hashes.length; index++) {
			const hash = hashes[index]!;
			const staged = parseStagedImageRef(hash);
			if (staged) {
				let cap: {
					id: string;
					mimeType: string;
					dataBase64: string;
					trigger?: string;
					envContext?: CapturedEnvContext;
				};
				try {
					const claimant = encodeURIComponent(getWebCaptureClaimantId());
					cap = await apiJson(`/api/capture/${encodeURIComponent(staged.captureId)}/staged?claimant=${claimant}`);
				} catch (cause) {
					if (
						cause instanceof ApiFailure &&
						(cause.status === 404 || cause.status === 409 || cause.status === 410)
					) {
						// 服务端已重启、租约不属本页或暂存项已过期/删除：显式丢弃该项，严禁静默降级为普通图
						continue;
					}
					throw cause;
				}
				const binary = atob(cap.dataBase64);
				const bytes = new Uint8Array(binary.length);
				for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
				const mimeType = cap.mimeType || "image/png";
				const blob = new Blob([bytes], { type: mimeType });
				if (!supported.has(blob.type) || blob.size > remaining) continue;
				remaining -= blob.size;
				const meta = metas?.[index];
				images.push({
					instanceId: crypto.randomUUID(),
					hash,
					blob,
					mimeType: blob.type,
					url: URL.createObjectURL(blob),
					envContext: staged.stripEnv ? undefined : (meta?.envContext ?? cap.envContext),
					captureId: staged.captureId,
				});
				continue;
			}
			const blob = await store(hash);
			if (!blob || !supported.has(blob.type) || blob.size > remaining) continue;
			remaining -= blob.size;
			const meta = metas?.[index];
			images.push({
				instanceId: crypto.randomUUID(),
				hash,
				blob,
				mimeType: blob.type,
				url: URL.createObjectURL(blob),
				envContext: meta?.envContext,
				captureId: meta?.captureId,
			});
		}
		return images;
	} catch (error) {
		images.forEach((image) => {
			URL.revokeObjectURL(image.url);
		});
		throw error;
	}
}

export async function encodeImages(images: DraftImage[]) {
	return Promise.all(
		images.map(async (image) => {
			const bytes = new Uint8Array(await image.blob.arrayBuffer());
			let data = "";
			for (let index = 0; index < bytes.length; index += 8192)
				data += String.fromCharCode(...bytes.subarray(index, index + 8192));
			return {
				mimeType: image.mimeType,
				data: btoa(data),
				...(image.envContext ? { envContext: image.envContext } : {}),
			};
		}),
	);
}
