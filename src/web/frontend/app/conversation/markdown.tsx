import { memo, useEffect, useRef, useState } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import rehypeHighlight, { type Options as RehypeHighlightOptions } from "rehype-highlight";
import remarkGfm from "remark-gfm";
import { CodeBlock } from "../shell/code-block";
import { MARKDOWN_HIGHLIGHT_OPTIONS } from "./markdown-highlight";
import { rehypeStreamWords } from "./stream-words";

const STREAM_SETTLE_MS = 560;
type StreamPhase = "idle" | "live" | "settling" | "done";

const markdownRemarkPlugins = [remarkGfm];
const markdownRehypeHighlight: [typeof rehypeHighlight, RehypeHighlightOptions] = [
	rehypeHighlight,
	MARKDOWN_HIGHLIGHT_OPTIONS,
];
const markdownRehypePlugins = [markdownRehypeHighlight];
// 流式与收束期保留逐词显现并同步高亮代码块；定稿收束完成后切回纯文本解析树，清除残留 .t-stream-w 节点。
const markdownRehypeStreamPlugins = [markdownRehypeHighlight, rehypeStreamWords];
const markdownComponents: Components = {
	a: ({ children, ...props }) => (
		<a {...props} target="_blank" rel="noopener noreferrer">
			{children}
		</a>
	),
	img: () => null,
	pre: ({ children }) => <CodeBlock header>{children}</CodeBlock>,
	table: ({ children }) => (
		// biome-ignore lint/a11y/noNoninteractiveTabindex: 滚动区域支持键盘横向浏览宽表格。
		<section className="markdown-table" tabIndex={0} aria-label="表格">
			<table>{children}</table>
		</section>
	),
};

function hasSelectionInside(root: HTMLElement | null): boolean {
	if (!root || typeof window === "undefined") return false;
	const selection = window.getSelection();
	if (!selection || selection.isCollapsed) return false;
	const anchor = selection.anchorNode;
	const focus = selection.focusNode;
	return Boolean((anchor && root.contains(anchor)) || (focus && root.contains(focus)));
}

/** 同一解析树按块序号更新，定稿等待尾词 500ms 上浮收束后在无选区冲突时回落纯文本节点。 */
export const Markdown = memo(function Markdown({ text, live = false }: { text: string; live?: boolean }) {
	const rootRef = useRef<HTMLDivElement>(null);
	const [phase, setPhase] = useState<StreamPhase>(live ? "live" : "idle");
	if (live && phase !== "live") setPhase("live");
	else if (!live && phase === "live") setPhase("settling");

	useEffect(() => {
		if (phase !== "settling") return;
		let waitingSelection = false;
		const finish = () => {
			if (hasSelectionInside(rootRef.current)) {
				waitingSelection = true;
				return;
			}
			setPhase("done");
		};
		const onSelectionChange = () => {
			if (!waitingSelection) return;
			if (!hasSelectionInside(rootRef.current)) {
				waitingSelection = false;
				setPhase("done");
			}
		};
		const reducedMotion =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
		const timer = window.setTimeout(finish, reducedMotion ? 0 : STREAM_SETTLE_MS);
		document.addEventListener("selectionchange", onSelectionChange);
		return () => {
			window.clearTimeout(timer);
			document.removeEventListener("selectionchange", onSelectionChange);
		};
	}, [phase]);

	const streaming = phase === "live" || phase === "settling";
	const plugins = streaming ? markdownRehypeStreamPlugins : markdownRehypePlugins;
	return (
		<div ref={rootRef} className="markdown" data-streaming={streaming || undefined}>
			<ReactMarkdown remarkPlugins={markdownRemarkPlugins} rehypePlugins={plugins} components={markdownComponents}>
				{text}
			</ReactMarkdown>
		</div>
	);
});
