import type { Message } from "./web-state";

// Kubai 030 连续浮点速率缓冲（对齐桌面端 MarkdownStreamStore 与 storybook.html）：
// 基准 110 字符/秒，0.4s 积压追赶窗口，每帧按 dt*5 平滑调速并吸附到词边界（中文单字+闭合标点 / 拉丁整词）；
// 消息结束或恢复已生成前缀时立即放行剩余内容，避免重播。
const DEFAULT_CPS = 110;
const MIN_CPS = DEFAULT_CPS * 0.4;
const LAG_WINDOW_SECS = 0.4;
const RATE_SMOOTHING = 5.0;
const MAX_DT_SECS = 0.05;
const FALLBACK_FRAME_MS = 16;
const MAX_WORD_CHARS = 24;

const CJK_CHAR = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u;
const CJK_CLOSING_PUNCT = /[，。、；：！？”’）》）】]/;

function isWhitespace(ch: string): boolean {
	return /\s/.test(ch);
}

/** 参与播放的字符总量：text 与 thinking 按内容顺序计数；toolCall/图片整体出现不占预算。 */
export function playableText(message: Message): string {
	if (typeof message.content === "string") return message.content;
	let out = "";
	for (const part of message.content) {
		if (part.type === "text") out += part.text;
		else if (part.type === "thinking") out += part.thinking;
	}
	return out;
}

/** 按预算裁出消息前缀视图：预算用尽处丢弃其后全部内容（含 toolCall，按到达顺序播放）。 */
export function sliceMessage(message: Message, budget: number): Message {
	if (typeof message.content === "string") return { ...message, content: message.content.slice(0, budget) };
	if (budget <= 0) return { ...message, content: [] };
	const content = [];
	for (const part of message.content) {
		if (part.type === "text" || part.type === "thinking") {
			const text = part.type === "text" ? part.text : part.thinking;
			if (budget >= text.length) {
				content.push(part);
				budget -= text.length;
				continue;
			}
			if (budget > 0)
				content.push(
					part.type === "text"
						? { ...part, text: text.slice(0, budget) }
						: { ...part, thinking: text.slice(0, budget) },
				);
			return { ...message, content };
		}
		content.push(part);
	}
	return { ...message, content };
}

/** 返回不超过 target 的最大 Kubai 词边界位置：中文单字连带闭合标点，拉丁与数字保持整词（超长无空格串按 24 字符切分）。 */
export function wordBoundaryAtOrBefore(text: string, target: number): number {
	const total = text.length;
	if (target <= 0 || total === 0) return 0;
	if (target >= total) return total;

	let i = 0;
	let best = 0;
	while (i < total) {
		const ch = text[i]!;
		let next = i + 1;
		if (isWhitespace(ch)) {
			while (next < total && ch !== "\n" && text[next] !== "\n" && isWhitespace(text[next]!)) {
				next += 1;
			}
		} else if (CJK_CHAR.test(ch)) {
			while (next < total && CJK_CLOSING_PUNCT.test(text[next]!)) {
				next += 1;
			}
		} else {
			while (
				next < total &&
				next - i < MAX_WORD_CHARS &&
				!isWhitespace(text[next]!) &&
				!CJK_CHAR.test(text[next]!)
			) {
				next += 1;
			}
			while (next < total && CJK_CLOSING_PUNCT.test(text[next]!)) {
				next += 1;
			}
		}
		if (next <= target) {
			best = next;
			i = next;
		} else {
			break;
		}
	}
	return best;
}

function firstWordEnd(text: string): number {
	const total = text.length;
	if (total === 0) return 0;
	const ch = text[0]!;
	let next = 1;
	if (isWhitespace(ch)) {
		while (next < total && ch !== "\n" && text[next] !== "\n" && isWhitespace(text[next]!)) next += 1;
	} else if (CJK_CHAR.test(ch)) {
		while (next < total && CJK_CLOSING_PUNCT.test(text[next]!)) next += 1;
	} else {
		while (next < total && next < MAX_WORD_CHARS && !isWhitespace(text[next]!) && !CJK_CHAR.test(text[next]!)) {
			next += 1;
		}
		while (next < total && CJK_CLOSING_PUNCT.test(text[next]!)) next += 1;
	}
	return next;
}

/** 定时器注入，便于在 node:test 中驱动。 */
export interface PacerClock {
	setTimeout: (callback: () => void, ms: number) => unknown;
	clearTimeout: (handle: unknown) => void;
}

function prefersReducedMotion(): boolean {
	return (
		typeof window !== "undefined" &&
		typeof window.matchMedia === "function" &&
		window.matchMedia("(prefers-reduced-motion: reduce)").matches
	);
}

/** Kubai 030 连续速率缓冲播放器：按屏幕刷新率匀速推进并吸附词边界，积压时平滑提速追赶。 */
export class StreamPacer {
	private shown = 0;
	private shownFloat = 0;
	private rateCps = MIN_CPS;
	private lastTickMs: number | null = null;
	private message?: Message;
	private projected = "";
	private timer?: unknown;
	private timerKind: "raf" | "timeout" | null = null;

	private readonly publish: (message: Message) => void;
	private readonly customClock?: PacerClock;

	constructor(publish: (message: Message) => void, clock?: PacerClock) {
		this.publish = publish;
		this.customClock = clock;
	}

	/** 恢复已生成的前缀，避免刷新后从首字重播或覆盖请求期间收到的新帧。 */
	restore(message: Message): void {
		const text = playableText(message);
		if (
			this.message &&
			(this.message.timestamp > message.timestamp ||
				(this.message.timestamp === message.timestamp && this.projected.length >= text.length))
		)
			return;
		this.message = message;
		this.projected = text;
		this.flush();
	}

	/** 收到新的全量快照：有未播放内容时立即推进首步，随后按显示刷新率平滑追平。 */
	update(message: Message): void {
		if (this.message?.timestamp !== message.timestamp) {
			this.shown = 0;
			this.shownFloat = 0;
			this.rateCps = MIN_CPS;
			this.lastTickMs = null;
			this.projected = "";
		}
		this.message = message;
		this.projected = playableText(message);
		if (!this.customClock && prefersReducedMotion()) {
			this.flush();
			return;
		}
		if (this.projected.length > this.shown && this.timer === undefined) {
			this.tick(true);
		}
	}

	/** 放行剩余内容并保留最后一帧，直至结束事件或快照接替。 */
	flush(): void {
		this.stop();
		if (this.message) {
			this.shown = this.projected.length;
			this.shownFloat = this.shown;
			this.publish(this.message);
		}
	}

	reset(): void {
		this.stop();
		this.message = undefined;
		this.projected = "";
		this.shown = 0;
		this.shownFloat = 0;
		this.rateCps = MIN_CPS;
		this.lastTickMs = null;
	}

	private schedule(): void {
		if (this.customClock) {
			this.timerKind = "timeout";
			this.timer = this.customClock.setTimeout(() => {
				this.timer = undefined;
				this.timerKind = null;
				this.tick(false);
			}, FALLBACK_FRAME_MS);
			return;
		}
		const useRaf =
			typeof window !== "undefined" &&
			typeof window.requestAnimationFrame === "function" &&
			(typeof document === "undefined" || !document.hidden);
		if (useRaf) {
			this.timerKind = "raf";
			this.timer = window.requestAnimationFrame(() => {
				this.timer = undefined;
				this.timerKind = null;
				this.tick(false);
			});
			return;
		}
		this.timerKind = "timeout";
		this.timer = window.setTimeout(() => {
			this.timer = undefined;
			this.timerKind = null;
			this.tick(false);
		}, FALLBACK_FRAME_MS);
	}

	private stop(): void {
		if (this.timer === undefined) return;
		if (this.customClock) {
			this.customClock.clearTimeout(this.timer);
		} else if (this.timerKind === "raf" && typeof window !== "undefined") {
			window.cancelAnimationFrame(this.timer as number);
		} else if (typeof window !== "undefined") {
			window.clearTimeout(this.timer as number);
		}
		this.timer = undefined;
		this.timerKind = null;
	}

	private sampleDtSecs(): number {
		if (this.customClock) {
			return FALLBACK_FRAME_MS / 1000;
		}
		const now = typeof performance !== "undefined" ? performance.now() : Date.now();
		if (this.lastTickMs === null) {
			this.lastTickMs = now;
			return FALLBACK_FRAME_MS / 1000;
		}
		const dt = Math.min(Math.max((now - this.lastTickMs) / 1000, 0.001), MAX_DT_SECS);
		this.lastTickMs = now;
		return dt;
	}

	private tick(initial: boolean): void {
		if (!this.message || this.shown >= this.projected.length) return;
		const total = this.projected.length;
		const dt = this.sampleDtSecs();
		const remaining = Math.max(0, total - this.shownFloat);
		const targetRate = Math.max(MIN_CPS, remaining / LAG_WINDOW_SECS);
		this.rateCps += (targetRate - this.rateCps) * Math.min(1, dt * RATE_SMOOTHING);
		this.shownFloat = Math.min(total, this.shownFloat + this.rateCps * dt);
		if (total - this.shownFloat < 0.5) {
			this.shownFloat = total;
		}

		let next = wordBoundaryAtOrBefore(this.projected, Math.floor(this.shownFloat));
		if (initial && this.shown === 0 && next === 0) {
			next = firstWordEnd(this.projected);
			this.shownFloat = Math.max(this.shownFloat, next);
		}
		if (Math.floor(this.shownFloat) >= total) {
			next = total;
		}
		if (next > this.shown) {
			this.shown = next;
			this.publish(sliceMessage(this.message, next));
		}
		if (this.shown < total) {
			this.schedule();
		} else {
			this.lastTickMs = null;
		}
	}
}
