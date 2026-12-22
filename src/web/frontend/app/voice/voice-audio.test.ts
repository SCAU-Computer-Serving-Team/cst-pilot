import assert from "node:assert/strict";
import { test } from "node:test";
import { polishVoiceText, startBrowserVoiceCapture, transcribeVoicePcm16 } from "./voice-audio.ts";

test("事件循环延迟时拒收在 4 秒截止后才处理的成功回包", async (t) => {
	let now = 0;
	t.mock.method(performance, "now", () => now);
	t.mock.method(globalThis, "fetch", async () => {
		now = 4000;
		return Response.json({ polished: true, text: "迟到结果" });
	});
	await assert.rejects(polishVoiceText({ rawText: "本地转写稿" }), { name: "TimeoutError" });
});

test("非流式录音超过三分钟时分批转写并保留尾音", async (t) => {
	const sizes: number[] = [];
	t.mock.method(globalThis, "fetch", async (_path: string, options: RequestInit) => {
		const bytes = atob(JSON.parse(String(options.body)).pcm16Base64).length;
		sizes.push(bytes);
		const text = sizes.length === 1 ? "开头" : "尾音";
		return Response.json({
			text,
			rawText: text,
			speechDetected: true,
			segments: [text],
			durationMs: bytes / 32,
			decodeMs: 1,
		});
	});
	const result = await transcribeVoicePcm16(new Uint8Array(181 * 32000));
	assert.deepEqual(sizes, [180 * 32000, 32000]);
	assert.equal(result.text, "开头 尾音");
	assert.deepEqual(result.segments, ["开头", "尾音"]);
	assert.equal(result.durationMs, 181000);
});

test("音频回调暂停时到达 600 秒仍结束一次，取消和监听不触发转写", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const stopped = t.mock.fn();
	const ended = t.mock.fn();
	const track = Object.assign(new EventTarget(), { stop: stopped });
	const node = { connect() {}, disconnect() {}, gain: { value: 1 } };
	class AudioContext {
		sampleRate = 48000;
		destination = node;
		createMediaStreamSource = () => node;
		createGain = () => node;
		createScriptProcessor = () => ({ ...node, onaudioprocess: null });
		close = async () => {};
	}
	Object.defineProperty(globalThis, "window", {
		configurable: true,
		value: { AudioContext, setTimeout, clearTimeout },
	});
	Object.defineProperty(navigator, "mediaDevices", {
		configurable: true,
		value: { getUserMedia: async () => ({ getAudioTracks: () => [track], getTracks: () => [track] }) },
	});
	try {
		const capture = () => startBrowserVoiceCapture({ recordAudio: true, onMaxDuration: ended });
		const first = await capture();
		first.cancel();
		const second = await capture();
		const meter = await startBrowserVoiceCapture({ recordAudio: false, onMaxDuration: ended });
		t.mock.timers.tick(599_999);
		assert.equal(ended.mock.callCount(), 0);
		t.mock.timers.tick(1);
		assert.equal(ended.mock.callCount(), 1);
		assert.equal((await second.stop()).durationMs, 0);
		assert.equal(stopped.mock.callCount(), 2);
		meter.cancel();
		assert.equal(stopped.mock.callCount(), 3);
	} finally {
		Reflect.deleteProperty(globalThis, "window");
		Reflect.deleteProperty(navigator, "mediaDevices");
	}
});

test("分片不足 100 毫秒时保留采样，停止后按原顺序取回尾音", async () => {
	const processor = {
		connect() {},
		disconnect() {},
		gain: { value: 1 },
		onaudioprocess: null as ((e: { inputBuffer: { getChannelData: () => Float32Array } }) => void) | null,
	};
	class AudioContext {
		sampleRate = 48000;
		destination = processor;
		createMediaStreamSource = () => processor;
		createGain = () => processor;
		createScriptProcessor = () => processor;
		close = async () => {};
	}
	const track = Object.assign(new EventTarget(), { stop() {} });
	Object.defineProperty(globalThis, "window", {
		configurable: true,
		value: { AudioContext, setTimeout, clearTimeout },
	});
	Object.defineProperty(navigator, "mediaDevices", {
		configurable: true,
		value: { getUserMedia: async () => ({ getAudioTracks: () => [track], getTracks: () => [track] }) },
	});
	try {
		const handle = await startBrowserVoiceCapture({ recordAudio: true });
		const add = (n: number, sample: number) =>
			processor.onaudioprocess?.({ inputBuffer: { getChannelData: () => new Float32Array(n).fill(sample) } });
		add(2400, 0.5);
		assert.equal(handle.takeLivePcm16(3200).length, 0);
		add(2400, -0.5);
		const chunk = handle.takeLivePcm16(3200);
		assert.equal(chunk.length, 3200);
		add(480, 0.25);
		const audio = await handle.stop();
		const tail = handle.takeLivePcm16();
		assert.equal(tail.length, 320);
		assert.deepEqual(new Uint8Array([...chunk, ...tail]), audio.pcm16Bytes);
		assert.equal(handle.takeLivePcm16().length, 0);
		const split = await startBrowserVoiceCapture({ recordAudio: true });
		add(2048, 0.5);
		const first = split.takeLivePcm16();
		add(2048, -0.5);
		const second = split.takeLivePcm16();
		add(2048, 0);
		const last = split.takeLivePcm16();
		assert.equal(first.length + second.length + last.length, 4096);
		assert.deepEqual(new Uint8Array([...first, ...second, ...last]), (await split.stop()).pcm16Bytes);
	} finally {
		Reflect.deleteProperty(globalThis, "window");
		Reflect.deleteProperty(navigator, "mediaDevices");
	}
});

test("取消等待授权的录音后，迟到的麦克风流立即释放", async (t) => {
	const stop = t.mock.fn();
	const controller = new AbortController();
	const stream = { getTracks: () => [{ stop }] };
	Object.defineProperty(navigator, "mediaDevices", {
		configurable: true,
		value: { getUserMedia: async () => stream },
	});
	try {
		const capture = startBrowserVoiceCapture({ recordAudio: true, signal: controller.signal });
		controller.abort();
		await assert.rejects(capture, /录音已取消/);
		assert.equal(stop.mock.callCount(), 1);
	} finally {
		Reflect.deleteProperty(navigator, "mediaDevices");
	}
});

test("连续静音满 60 秒触发自动停录，有声输入重置计时，流式激活后释放全量缓存", async (t) => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const silenceEnded = t.mock.fn();
	const processor = {
		connect() {},
		disconnect() {},
		gain: { value: 1 },
		onaudioprocess: null as ((e: { inputBuffer: { getChannelData: () => Float32Array } }) => void) | null,
	};
	class AudioContext {
		sampleRate = 48000;
		destination = processor;
		createMediaStreamSource = () => processor;
		createGain = () => processor;
		createScriptProcessor = () => processor;
		close = async () => {};
	}
	const track = Object.assign(new EventTarget(), { stop() {} });
	Object.defineProperty(globalThis, "window", {
		configurable: true,
		value: { AudioContext, setTimeout, clearTimeout },
	});
	Object.defineProperty(navigator, "mediaDevices", {
		configurable: true,
		value: { getUserMedia: async () => ({ getAudioTracks: () => [track], getTracks: () => [track] }) },
	});
	try {
		const handle = await startBrowserVoiceCapture({ recordAudio: true, onSilenceTimeout: silenceEnded });
		handle.markStreamingActive();
		const push = (n: number, amp: number) =>
			processor.onaudioprocess?.({ inputBuffer: { getChannelData: () => new Float32Array(n).fill(amp) } });

		// 50s elapsed with no sound -> still recording
		t.mock.timers.tick(50_000);
		assert.equal(silenceEnded.mock.callCount(), 0);

		// Speech burst resets the 60s silence timer
		push(4800, 0.25);
		assert.ok(handle.takeLivePcm16(3200).length > 0);
		t.mock.timers.tick(59_999);
		assert.equal(silenceEnded.mock.callCount(), 0);

		// 60s continuous silence after speech triggers once
		t.mock.timers.tick(1);
		assert.equal(silenceEnded.mock.callCount(), 1);

		const audio = await handle.stop();
		assert.equal(audio.pcm16Bytes.length, 0);
		assert.ok(audio.durationMs > 0);
	} finally {
		Reflect.deleteProperty(globalThis, "window");
		Reflect.deleteProperty(navigator, "mediaDevices");
	}
});
