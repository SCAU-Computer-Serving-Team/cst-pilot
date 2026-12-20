import { apiJson } from "../data/api.ts";

type VoiceTriggerMode = "hold" | "toggle";
type VoicePackageState = "uninstalled" | "checking" | "downloading" | "verifying" | "ready" | "error";

type VoiceSettingsDto = {
	enabled: boolean;
	microphoneId: string;
	desktopMicrophoneId?: string;
	webMicrophoneId?: string;
	hotkey: string;
	triggerMode: VoiceTriggerMode;
};

export function effectiveWebMicrophoneId(
	settings: Pick<VoiceSettingsDto, "microphoneId" | "webMicrophoneId"> | undefined,
): string {
	if (!settings) return "";
	const webId = settings.webMicrophoneId?.trim();
	if (webId) return webId;
	return settings.microphoneId?.trim() ?? "";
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
	configError?: string;
};

export type VoiceTranscribeResult = {
	text: string;
	rawText: string;
	speechDetected: boolean;
	durationMs: number;
	decodeMs: number;
};

export type BrowserAudioInputDevice = {
	id: string;
	name: string;
	isDefault: boolean;
};

export type CapturedBrowserAudio = {
	pcm16Bytes: Uint8Array;
	sampleRate: number;
	durationMs: number;
};

export type BrowserVoiceCaptureHandle = {
	stop: () => Promise<CapturedBrowserAudio>;
	cancel: () => void;
};

const TARGET_SAMPLE_RATE = 16_000;
const MAX_CAPTURE_SECONDS = 180;
const MAX_CAPTURE_SAMPLES = TARGET_SAMPLE_RATE * MAX_CAPTURE_SECONDS;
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
	onMeter?: (level: number, bars: [number, number, number, number, number]) => void;
	onMaxDuration?: () => void;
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
	const onTrackEndedCallbacks: Array<{ track: MediaStreamTrack; fn: () => void }> = [];

	// Establish complete resource cleanup immediately upon acquiring `stream` so any exception
	// during AudioContext/node initialization or abort releases every microphone track.
	const cleanup = () => {
		if (closed) return;
		closed = true;
		if (deadline !== undefined) window.clearTimeout(deadline);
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

		const chunks: Float32Array[] = [];
		let totalSrcSamples = 0;
		const srcRate = ctx.sampleRate;
		const maxSrcSamples = Math.ceil((srcRate / TARGET_SAMPLE_RATE) * MAX_CAPTURE_SAMPLES);
		let smoothedLevel = 0;
		let tick = 0;
		const finishAtLimit = () => {
			if (closed) return;
			cleanup();
			options.onMaxDuration?.();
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
			tick++;

			let sumSq = 0;
			for (let i = 0; i < input.length; i++) {
				const s = input[i];
				sumSq += s * s;
			}
			const rms = Math.sqrt(sumSq / input.length);
			const norm = Math.min(1, Math.max(0, Math.sqrt(rms * 5.2)));
			smoothedLevel = norm > smoothedLevel ? smoothedLevel * 0.35 + norm * 0.65 : smoothedLevel * 0.72 + norm * 0.28;

			const weights = [0.65, 0.9, 1.0, 0.85, 0.6];
			const bars = weights.map((w, i) => {
				const phase = Math.sin(tick * 0.45 + i * 1.15) * 0.16 + 0.84;
				return Math.min(1, Math.max(0.12, 0.14 + smoothedLevel * 0.86 * w * phase));
			}) as [number, number, number, number, number];
			options.onMeter?.(smoothedLevel, bars);

			if (options.recordAudio && totalSrcSamples < maxSrcSamples) {
				const remain = maxSrcSamples - totalSrcSamples;
				const copyLen = Math.min(input.length, remain);
				const copy = new Float32Array(copyLen);
				copy.set(input.subarray(0, copyLen));
				chunks.push(copy);
				totalSrcSamples += copyLen;
				if (totalSrcSamples >= maxSrcSamples) finishAtLimit();
			}
		};

		source.connect(processor);
		processor.connect(silentGain);
		silentGain.connect(ctx.destination);
		if (options.recordAudio) deadline = window.setTimeout(finishAtLimit, MAX_CAPTURE_SECONDS * 1000);

		return {
			cancel: cleanup,
			stop: async () => {
				cleanup();
				const merged = new Float32Array(totalSrcSamples);
				let offset = 0;
				for (const c of chunks) {
					merged.set(c, offset);
					offset += c.length;
				}
				const resampled = resampleLinear(merged, srcRate, TARGET_SAMPLE_RATE);
				const pcm16Bytes = encodePcm16Le(resampled);
				const durationMs = Math.round((resampled.length / TARGET_SAMPLE_RATE) * 1000);
				return { pcm16Bytes, sampleRate: TARGET_SAMPLE_RATE, durationMs };
			},
		};
	} catch (cause) {
		cleanup();
		throw cause;
	}
}

function resampleLinear(input: Float32Array, fromRate: number, toRate: number): Float32Array {
	if (input.length === 0 || fromRate === toRate) return input;
	const ratio = fromRate / toRate;
	const outLen = Math.max(1, Math.floor(input.length / ratio));
	const out = new Float32Array(outLen);
	for (let i = 0; i < outLen; i++) {
		const pos = i * ratio;
		const idx = Math.floor(pos);
		const frac = pos - idx;
		const s0 = input[idx] ?? 0;
		const s1 = input[Math.min(idx + 1, input.length - 1)] ?? s0;
		out[i] = s0 + (s1 - s0) * frac;
	}
	return out;
}

function encodePcm16Le(samples: Float32Array): Uint8Array {
	const buf = new ArrayBuffer(samples.length * 2);
	const view = new DataView(buf);
	for (let i = 0; i < samples.length; i++) {
		const clamped = Math.max(-1, Math.min(1, samples[i]));
		view.setInt16(i * 2, Math.round(clamped * 32767), true);
	}
	return new Uint8Array(buf);
}

function bytesToBase64(bytes: Uint8Array): string {
	const chunkSize = 0x8000;
	const parts: string[] = [];
	for (let i = 0; i < bytes.length; i += chunkSize) {
		parts.push(String.fromCharCode(...bytes.subarray(i, i + chunkSize)));
	}
	return btoa(parts.join(""));
}

export function transcribeVoicePcm16(
	pcm16Bytes: Uint8Array,
	sampleRate = TARGET_SAMPLE_RATE,
	signal?: AbortSignal,
): Promise<VoiceTranscribeResult> {
	return apiJson<VoiceTranscribeResult>("/api/voice/transcribe", {
		method: "POST",
		signal,
		body: {
			pcm16Base64: bytesToBase64(pcm16Bytes),
			sampleRate,
		},
	});
}
