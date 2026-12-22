import { apiJson } from "../data/api.ts";
import { VOICE_POLISH_HARD_TIMEOUT_MS } from "./voice-fsm.ts";

type VoiceTriggerMode = "hold" | "toggle";
type VoicePackageState = "uninstalled" | "checking" | "downloading" | "verifying" | "ready" | "error";

export type VoicePolishModel = "auto" | { provider: string; modelId: string };

type VoicePolishModelOption = {
	provider: string;
	modelId: string;
	name: string;
	providerName: string;
	supportsNonThinking: boolean;
	isCstoaDefault: boolean;
};

type VoiceSettingsDto = {
	enabled: boolean;
	desktopMicrophoneId?: string;
	webMicrophoneId?: string;
	hotkey: string;
	triggerMode: VoiceTriggerMode;
	aiPolish?: boolean;
	polishModel?: VoicePolishModel;
};

export function effectiveWebMicrophoneId(settings: Pick<VoiceSettingsDto, "webMicrophoneId"> | undefined): string {
	return settings?.webMicrophoneId?.trim() ?? "";
}

export type VoicePackageStatusDto = {
	state: VoicePackageState;
	installed: boolean;
	installedVersion?: string | null;
	availableVersion?: string | null;
	updateAvailable: boolean;
	modelName?: string | null;
	installedBytes?: number | null;
	archiveBytes?: number | null;
	downloadedBytes?: number | null;
	operationId?: string | null;
	message: string;
	errorKind?: string | null;
	workerRunning?: boolean;
};

export type VoiceSettingsPayload = {
	settings: VoiceSettingsDto;
	package: VoicePackageStatusDto;
	polishModels?: VoicePolishModelOption[];
	resolvedAutoPolishModel?: VoicePolishModelOption | null;
	configError?: string;
};

export type VoiceTranscribeResult = {
	text: string;
	rawText: string;
	speechDetected: boolean;
	durationMs: number;
	decodeMs: number;
	segments?: string[];
	speculativePolished?: string | null;
};

export type VoicePolishRequest = {
	rawText: string;
	segments?: string[];
	streamId?: string;
	contextPrefix?: string;
	opId?: number;
};

export type VoicePolishResponse = {
	polished: boolean;
	text: string;
	polishMs: number;
	provider?: string | null;
	modelId?: string | null;
	speculativeHit: boolean;
	fallbackReason?: string | null;
};

export type VoicePolishTestResponse = {
	ok: boolean;
	latencyMs: number;
	provider?: string | null;
	providerName?: string | null;
	modelId?: string | null;
	modelName?: string | null;
	message: string;
};

export type VoiceStreamStartResult = {
	streamId: string;
	streaming: boolean;
};

export type VoiceStreamChunkResult = {
	text: string;
	rawText: string;
	isFinal: boolean;
};

export type BrowserAudioInputDevice = {
	id: string;
	name: string;
	isDefault: boolean;
};

type CapturedBrowserAudio = {
	pcm16Bytes: Uint8Array;
	sampleRate: number;
	durationMs: number;
};

export type BrowserVoiceCaptureHandle = {
	markStreamingActive: () => void;
	takeLivePcm16: (minBytes?: number) => Uint8Array;
	stop: () => Promise<CapturedBrowserAudio>;
	cancel: () => void;
};

const TARGET_SAMPLE_RATE = 16_000;
const MAX_CAPTURE_SECONDS = 600;
const MAX_SILENCE_SECONDS = 60;
const MAX_CAPTURE_SAMPLES = TARGET_SAMPLE_RATE * MAX_CAPTURE_SECONDS;
const MAX_SILENCE_SAMPLES = TARGET_SAMPLE_RATE * MAX_SILENCE_SECONDS;

const SILENCE_RMS_THRESHOLD = 0.012;
const AUDIO_RESUME_TIMEOUT_MS = 2_000;

export async function listBrowserMicrophones(): Promise<BrowserAudioInputDevice[]> {
	if (typeof navigator === "undefined" || !navigator.mediaDevices?.enumerateDevices) {
		return [];
	}
	try {
		const devices = await navigator.mediaDevices.enumerateDevices();
		const out: BrowserAudioInputDevice[] = [];
		const seen = new Set<string>();
		for (const d of devices) {
			if (d.kind !== "audioinput") continue;
			if (!d.deviceId || d.deviceId === "default" || d.deviceId === "communications") continue;
			if (seen.has(d.deviceId)) continue;
			seen.add(d.deviceId);
			out.push({
				id: d.deviceId,
				name: d.label?.trim() || `麦克风 ${out.length + 1}`,
				isDefault: out.length === 0,
			});
		}
		return out;
	} catch {
		return [];
	}
}

async function resumeContextBounded(ctx: AudioContext, signal?: AbortSignal): Promise<void> {
	if (ctx.state === "running") return;
	await new Promise<void>((resolve, reject) => {
		if (signal?.aborted) {
			reject(new Error("录音已取消。"));
			return;
		}
		let settled = false;
		const finish = (fn: () => void) => {
			if (settled) return;
			settled = true;
			window.clearTimeout(timer);
			signal?.removeEventListener("abort", onAbort);
			fn();
		};
		const onAbort = () => finish(() => reject(new Error("录音已取消。")));
		const timer = window.setTimeout(() => {
			finish(() => reject(new Error("浏览器音频上下文启动超时，请点击页面后重试。")));
		}, AUDIO_RESUME_TIMEOUT_MS);
		signal?.addEventListener("abort", onAbort, { once: true });
		void ctx.resume().then(
			() => finish(resolve),
			() => finish(() => reject(new Error("无法启动浏览器音频上下文，请检查页面音频权限。"))),
		);
	});
	if ((ctx.state as AudioContextState) !== "running") {
		throw new Error("浏览器音频上下文未进入运行状态，请重试。");
	}
}

export async function startBrowserVoiceCapture(options: {
	deviceId?: string;
	recordAudio: boolean;
	signal?: AbortSignal;
	onMeter?: (level: number) => void;
	onMaxDuration?: () => void;
	onSilenceTimeout?: () => void;
	onDeviceEnded?: (message: string) => void;
}): Promise<BrowserVoiceCaptureHandle> {
	if (options.signal?.aborted) {
		throw new Error("录音已取消。");
	}
	if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
		throw new Error("当前浏览器环境不支持麦克风采集。");
	}
	const audioConstraints: MediaTrackConstraints = {
		channelCount: 1,
		echoCancellation: true,
		noiseSuppression: true,
		autoGainControl: true,
	};
	const cleanId = options.deviceId?.trim();
	if (cleanId) {
		audioConstraints.deviceId = { exact: cleanId };
	}

	let stream: MediaStream;
	try {
		stream = await navigator.mediaDevices.getUserMedia({ audio: audioConstraints });
	} catch (cause) {
		const name = cause instanceof DOMException ? cause.name : "";
		if (name === "NotAllowedError" || name === "PermissionDeniedError") {
			throw new Error("未获得浏览器麦克风权限，请在地址栏允许麦克风访问后重试。");
		}
		if (name === "OverconstrainedError" && cleanId) {
			throw new Error("指定的麦克风已断开或不可用，请在「设置 · 语音输入」重新选择。");
		}
		if (name === "NotFoundError" || name === "DevicesNotFoundError") {
			throw new Error("未检测到可用麦克风，请检查设备连接。");
		}
		throw new Error("无法打开麦克风，请检查音频设备与浏览器权限。");
	}

	let ctx: AudioContext | null = null;
	let source: MediaStreamAudioSourceNode | null = null;
	let processor: ScriptProcessorNode | null = null;
	let silentGain: GainNode | null = null;
	let closed = false;
	let deadline: number | undefined;
	let silenceDeadline: number | undefined;
	const onTrackEndedCallbacks: Array<{ track: MediaStreamTrack; fn: () => void }> = [];

	// Establish complete resource cleanup immediately upon acquiring `stream` so any exception
	// during AudioContext/node initialization or abort releases every microphone track.
	const cleanup = () => {
		if (closed) return;
		closed = true;
		if (deadline !== undefined) window.clearTimeout(deadline);
		if (silenceDeadline !== undefined) window.clearTimeout(silenceDeadline);
		for (const item of onTrackEndedCallbacks) {
			item.track.removeEventListener("ended", item.fn);
		}
		onTrackEndedCallbacks.length = 0;
		if (processor) {
			processor.onaudioprocess = null;
		}
		try {
			source?.disconnect();
			processor?.disconnect();
			silentGain?.disconnect();
		} catch {
			// Ignore disconnect races during teardown.
		}
		for (const track of stream.getTracks()) {
			try {
				track.stop();
			} catch {
				// Ignore track teardown errors.
			}
		}
		if (ctx) {
			const c = ctx;
			ctx = null;
			void c.close().catch(() => {});
		}
	};

	try {
		if (options.signal?.aborted) {
			throw new Error("录音已取消。");
		}
		if (cleanId) {
			const primaryTrack = stream.getAudioTracks()[0];
			const actualId = primaryTrack?.getSettings?.().deviceId;
			if (actualId && actualId !== cleanId) {
				throw new Error("浏览器未能打开指定的麦克风，请在「设置 · 语音输入」重新选择。");
			}
		}

		const AudioCtx =
			window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
		ctx = new AudioCtx();
		if (ctx.state === "suspended") {
			await resumeContextBounded(ctx, options.signal);
		}
		if (options.signal?.aborted) {
			throw new Error("录音已取消。");
		}

		source = ctx.createMediaStreamSource(stream);
		processor = ctx.createScriptProcessor(2048, 1, 1);
		silentGain = ctx.createGain();
		silentGain.gain.value = 0;

		// Resample once on a continuous time axis into lightweight dynamic chunks so long
		// streaming sessions keep O(1) memory instead of eagerly allocating 10 minutes of PCM.
		let streamingActive = false;
		let liveChunks: Uint8Array[] = [];
		let liveBytes = 0;
		let retainedChunks: Uint8Array[] = [];
		let retainedBytes = 0;

		let written = 0;
		let silentSamples = 0;
		let totalSrcSamples = 0;
		let previous = 0;
		const srcRate = ctx.sampleRate;
		let smoothedLevel = 0;

		const concatChunks = (chunks: Uint8Array[], totalBytes: number): Uint8Array => {
			if (totalBytes === 0 || chunks.length === 0) return new Uint8Array(0);
			if (chunks.length === 1) return chunks[0];
			const out = new Uint8Array(totalBytes);
			let offset = 0;
			for (const part of chunks) {
				out.set(part, offset);
				offset += part.byteLength;
			}
			return out;
		};

		const finishAtLimit = () => {
			if (closed) return;
			cleanup();
			options.onMaxDuration?.();
		};
		const finishAtSilence = () => {
			if (closed) return;
			cleanup();
			options.onSilenceTimeout?.();
		};
		const armSilenceTimer = () => {
			if (!options.recordAudio || !options.onSilenceTimeout || closed) return;
			if (silenceDeadline !== undefined) window.clearTimeout(silenceDeadline);
			silenceDeadline = window.setTimeout(finishAtSilence, MAX_SILENCE_SECONDS * 1000);
		};

		for (const track of stream.getAudioTracks()) {
			if (track.readyState === "ended") throw new Error("麦克风连接已中断或权限已撤销，录音已停止。");
			const onEnded = () => {
				if (closed) return;
				cleanup();
				options.onDeviceEnded?.("麦克风连接已中断或权限已撤销，录音已停止。");
			};
			track.addEventListener("ended", onEnded, { once: true });
			onTrackEndedCallbacks.push({ track, fn: onEnded });
		}

		processor.onaudioprocess = (event) => {
			if (closed) return;
			const input = event.inputBuffer.getChannelData(0);
			if (!input.length) return;

			let sumSq = 0;
			for (let i = 0; i < input.length; i++) {
				const s = input[i];
				sumSq += s * s;
			}
			const rms = Math.sqrt(sumSq / input.length);
			const norm = Math.min(1, Math.max(0, Math.sqrt(rms * 5.2)));
			smoothedLevel = norm > smoothedLevel ? smoothedLevel * 0.35 + norm * 0.65 : smoothedLevel * 0.72 + norm * 0.28;
			options.onMeter?.(smoothedLevel);

			if (options.recordAudio) {
				const packetSilent = rms < SILENCE_RMS_THRESHOLD;
				if (!packetSilent) {
					silentSamples = 0;
					armSilenceTimer();
				}

				const outSamples: number[] = [];
				let hitMaxDuration = false;
				for (const sample of input) {
					const time = totalSrcSamples * TARGET_SAMPLE_RATE;
					while (written < MAX_CAPTURE_SAMPLES && written * srcRate <= time) {
						const fraction = (time - written * srcRate) / TARGET_SAMPLE_RATE;
						const value = sample + (previous - sample) * fraction;
						outSamples.push(Math.round(Math.max(-1, Math.min(1, value)) * 32767));
						written++;
					}
					previous = sample;
					totalSrcSamples++;
					if (written === MAX_CAPTURE_SAMPLES) {
						hitMaxDuration = true;
						break;
					}
				}

				if (outSamples.length > 0) {
					const buf = new ArrayBuffer(outSamples.length * 2);
					const view = new DataView(buf);
					for (let i = 0; i < outSamples.length; i++) {
						view.setInt16(i * 2, outSamples[i], true);
					}
					const chunkBytes = new Uint8Array(buf);
					liveChunks.push(chunkBytes);
					liveBytes += chunkBytes.byteLength;
					if (!streamingActive) {
						retainedChunks.push(chunkBytes);
						retainedBytes += chunkBytes.byteLength;
					}
					if (packetSilent) {
						silentSamples += outSamples.length;
					}
				}

				if (hitMaxDuration) {
					finishAtLimit();
					return;
				}
				if (options.onSilenceTimeout && silentSamples >= MAX_SILENCE_SAMPLES) {
					finishAtSilence();
				}
			}
		};

		source.connect(processor);
		processor.connect(silentGain);
		silentGain.connect(ctx.destination);
		if (options.recordAudio) {
			deadline = window.setTimeout(finishAtLimit, MAX_CAPTURE_SECONDS * 1000);
			armSilenceTimer();
		}

		return {
			markStreamingActive: () => {
				streamingActive = true;
				retainedChunks = [];
				retainedBytes = 0;
			},
			takeLivePcm16: (minBytes = 0) => {
				if (liveBytes < minBytes) return new Uint8Array(0);
				const chunk = concatChunks(liveChunks, liveBytes);
				liveChunks = [];
				liveBytes = 0;
				return chunk;
			},
			cancel: () => {
				cleanup();
				liveChunks = [];
				liveBytes = 0;
				retainedChunks = [];
				retainedBytes = 0;
			},
			stop: async () => {
				cleanup();
				const pcm16Bytes = concatChunks(retainedChunks, retainedBytes);
				retainedChunks = [];
				retainedBytes = 0;
				const durationMs = Math.floor((written * 1000) / TARGET_SAMPLE_RATE);
				return { pcm16Bytes, sampleRate: TARGET_SAMPLE_RATE, durationMs };
			},
		};
	} catch (cause) {
		cleanup();
		throw cause;
	}
}

function bytesToBase64(bytes: Uint8Array): string {
	const chunkSize = 0x8000;
	const parts: string[] = [];
	for (let i = 0; i < bytes.length; i += chunkSize) {
		parts.push(String.fromCharCode(...bytes.subarray(i, i + chunkSize)));
	}
	return btoa(parts.join(""));
}

export async function transcribeVoicePcm16(
	pcm16Bytes: Uint8Array,
	sampleRate = TARGET_SAMPLE_RATE,
	signal?: AbortSignal,
): Promise<VoiceTranscribeResult> {
	// Non-streaming workers accept up to three minutes per request.
	const parts: VoiceTranscribeResult[] = [];
	const limit = TARGET_SAMPLE_RATE * 180 * 2;
	for (let offset = 0; offset < pcm16Bytes.length; offset += limit) {
		signal?.throwIfAborted();
		const result = await apiJson<VoiceTranscribeResult>("/api/voice/transcribe", {
			method: "POST",
			signal: voiceDeadline(60_000, signal),
			body: {
				pcm16Base64: bytesToBase64(pcm16Bytes.subarray(offset, offset + limit)),
				sampleRate,
			},
		});
		if (pcm16Bytes.length <= limit) return result;
		parts.push(result);
	}
	const speech = parts.filter((p) => p.speechDetected && p.text.trim());
	return {
		text: speech.map((p) => p.text).join(" "),
		rawText: speech.map((p) => p.rawText).join(" "),
		segments: speech.flatMap((p) => p.segments ?? []),
		speechDetected: speech.length > 0,
		durationMs: parts.reduce((total, p) => total + p.durationMs, 0),
		decodeMs: parts.reduce((total, p) => total + p.decodeMs, 0),
	};
}

function voiceDeadline(ms: number, signal?: AbortSignal) {
	const timeout = AbortSignal.timeout(ms);
	return signal ? AbortSignal.any([signal, timeout]) : timeout;
}

async function postVoiceStreamBinary<T>(
	path: string,
	pcm16Bytes: Uint8Array,
	sampleRate = TARGET_SAMPLE_RATE,
	signal?: AbortSignal,
): Promise<T> {
	const rawBuffer = pcm16Bytes.buffer.slice(
		pcm16Bytes.byteOffset,
		pcm16Bytes.byteOffset + pcm16Bytes.byteLength,
	) as ArrayBuffer;
	const response = await fetch(path, {
		method: "POST",
		cache: "no-store",
		credentials: "same-origin",
		signal: voiceDeadline(path.endsWith("/finish") ? 30_000 : 12_000, signal),
		headers: {
			"Content-Type": "application/octet-stream",
			"X-CST-Web-Request": "1",
			"X-CST-Sample-Rate": String(sampleRate),
		},
		body: rawBuffer,
	});
	const data = (await response.json().catch(() => null)) as { error?: { message?: string } } | null;
	if (!response.ok) {
		const msg =
			typeof data?.error?.message === "string" ? data.error.message : `请求未完成（${response.status}），请重试。`;
		throw new Error(msg);
	}
	return data as T;
}

export function startVoiceStream(signal?: AbortSignal): Promise<VoiceStreamStartResult> {
	return apiJson<VoiceStreamStartResult>("/api/voice/stream/start", {
		method: "POST",
		signal: voiceDeadline(35_000, signal),
		background: true,
	});
}

export function pushVoiceStreamChunk(
	streamId: string,
	pcm16Bytes: Uint8Array,
	sampleRate = TARGET_SAMPLE_RATE,
	signal?: AbortSignal,
): Promise<VoiceStreamChunkResult> {
	return postVoiceStreamBinary<VoiceStreamChunkResult>(
		`/api/voice/stream/${encodeURIComponent(streamId)}/chunk`,
		pcm16Bytes,
		sampleRate,
		signal,
	);
}

export function finishVoiceStream(
	streamId: string,
	tailPcm16Bytes: Uint8Array,
	sampleRate = TARGET_SAMPLE_RATE,
	signal?: AbortSignal,
): Promise<VoiceTranscribeResult> {
	return postVoiceStreamBinary<VoiceTranscribeResult>(
		`/api/voice/stream/${encodeURIComponent(streamId)}/finish`,
		tailPcm16Bytes,
		sampleRate,
		signal,
	);
}

export function cancelVoiceStream(streamId: string): void {
	void fetch(`/api/voice/stream/${encodeURIComponent(streamId)}/cancel`, {
		method: "POST",
		cache: "no-store",
		credentials: "same-origin",
		keepalive: true,
		signal: AbortSignal.timeout(3000),
		headers: { "X-CST-Web-Request": "1" },
	}).catch(() => {});
}

export async function polishVoiceText(
	request: VoicePolishRequest,
	signal?: AbortSignal,
	startedAt = performance.now(),
): Promise<VoicePolishResponse> {
	const deadline = startedAt + VOICE_POLISH_HARD_TIMEOUT_MS;
	const remaining = Math.ceil(deadline - performance.now());
	if (remaining <= 0) throw new DOMException("timeout_4s", "TimeoutError");
	const response = await apiJson<VoicePolishResponse>("/api/voice/polish", {
		method: "POST",
		background: true,
		signal: voiceDeadline(remaining, signal),
		body: request,
	});
	// A browser may resume a fetch microtask before delivering a throttled timer.
	if (performance.now() >= deadline) throw new DOMException("timeout_4s", "TimeoutError");
	return response;
}

export function recordVoicePolishEvent(
	kind: "invalidated" | "timeout" | "fallback",
	reason: string,
	opId?: number,
	durationMs = 0,
	rawChars = 0,
): void {
	void fetch("/api/voice/polish/event", {
		method: "POST",
		cache: "no-store",
		credentials: "same-origin",
		keepalive: true,
		signal: AbortSignal.timeout(2500),
		headers: {
			"Content-Type": "application/json",
			"X-CST-Web-Request": "1",
		},
		body: JSON.stringify({
			kind,
			reason,
			...(opId !== undefined ? { opId } : {}),
			durationMs,
			rawChars,
		}),
	}).catch(() => {});
}
