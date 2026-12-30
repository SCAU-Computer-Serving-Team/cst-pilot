import { useEffect, useMemo, useRef, useState } from "react";
import { RunningLight } from "../conversation/running-light";
import { collectTitleWordEndIndices, computeTitleRevealStepMs } from "../conversation/stream-word-tokens";
import { StreamWords, splitStreamTokens } from "../conversation/stream-words";
import type { AiRenameReveal } from "./workspace-shell-context";

const TITLE_REVEAL_SETTLE_MS = 500;

function prefersReducedMotion(): boolean {
	return typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * 复用 RunningLight 与 StreamWords 的会话标题动效容器：
 * - renaming=true：显示单行流光扫描（prefers-reduced-motion 下由 CSS 静默展示次要色）；
 * - reveal 存在：按词逐帧显现并在末词 500ms Rise 收束后回调 onRevealDone 回归纯文本。
 */
export function SessionTitleMotion({
	title,
	renaming = false,
	reveal,
	onRevealDone,
}: {
	title: string;
	renaming?: boolean;
	reveal?: AiRenameReveal;
	onRevealDone?: () => void;
}) {
	const [reducedMotion, setReducedMotion] = useState(prefersReducedMotion);
	const onDoneRef = useRef(onRevealDone);
	onDoneRef.current = onRevealDone;

	useEffect(() => {
		if (typeof window === "undefined") return;
		const media = window.matchMedia("(prefers-reduced-motion: reduce)");
		const sync = () => setReducedMotion(media.matches);
		sync();
		media.addEventListener("change", sync);
		return () => media.removeEventListener("change", sync);
	}, []);

	const revealTitle = reveal?.title ?? "";
	const revealKey = reveal?.key ?? -1;
	const tokens = useMemo(() => (revealTitle ? splitStreamTokens(revealTitle) : []), [revealTitle]);
	const wordEndIndices = useMemo(() => collectTitleWordEndIndices(tokens), [tokens]);
	const wordCount = wordEndIndices.length;

	const [progress, setProgress] = useState<{ key: number; count: number }>({
		key: revealKey,
		count: 1,
	});

	useEffect(() => {
		if (renaming || !reveal) return;
		if (reducedMotion || wordCount === 0) {
			onDoneRef.current?.();
			return;
		}
		setProgress({ key: reveal.key, count: 1 });
		const stepMs = computeTitleRevealStepMs(wordCount);
		let rafId: number | null = null;
		let settleTimer: number | null = null;
		let settled = false;

		const scheduleSettle = () => {
			if (settled) return;
			settled = true;
			settleTimer = window.setTimeout(() => {
				onDoneRef.current?.();
			}, TITLE_REVEAL_SETTLE_MS);
		};

		if (wordCount <= 1) {
			scheduleSettle();
		} else {
			const startTime = performance.now();
			const tick = (now: number) => {
				const elapsed = Math.max(0, now - startTime);
				const nextCount = Math.min(wordCount, 1 + Math.floor(elapsed / stepMs));
				setProgress((prev) =>
					prev.key === reveal.key && prev.count >= nextCount ? prev : { key: reveal.key, count: nextCount },
				);
				if (nextCount >= wordCount) {
					rafId = null;
					scheduleSettle();
					return;
				}
				rafId = window.requestAnimationFrame(tick);
			};
			rafId = window.requestAnimationFrame(tick);
		}

		return () => {
			if (rafId !== null) window.cancelAnimationFrame(rafId);
			if (settleTimer !== null) window.clearTimeout(settleTimer);
		};
	}, [renaming, reveal, reducedMotion, wordCount]);

	if (renaming) {
		return <RunningLight active>{title}</RunningLight>;
	}

	if (reveal && !reducedMotion && wordCount > 0) {
		const count = progress.key === reveal.key ? Math.min(wordCount, Math.max(1, progress.count)) : 1;
		const endIndex = wordEndIndices[count - 1] ?? tokens.length;
		const visibleText = tokens.slice(0, endIndex).join("");
		return (
			<span className="title-stream-reveal" data-streaming="true">
				<StreamWords text={visibleText} />
			</span>
		);
	}

	return <>{title}</>;
}
