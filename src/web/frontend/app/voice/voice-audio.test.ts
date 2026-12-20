import assert from "node:assert/strict";
import { test } from "node:test";
import { startBrowserVoiceCapture } from "./voice-audio.ts";

test("音频回调暂停时到达 180 秒仍结束一次，取消和监听不触发转写", async (t) => {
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
		t.mock.timers.tick(179999);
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
