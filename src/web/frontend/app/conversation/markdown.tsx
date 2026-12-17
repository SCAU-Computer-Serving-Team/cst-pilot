import { memo, useEffect, useState } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import remarkGfm from "remark-gfm";
import { CodeBlock } from "../shell/code-block";
import { rehypeStreamWords } from "./stream-words";

const STREAM_SETTLE_MS = 560;
type StreamPhase = "idle" | "live" | "settling" | "done";

const markdownRemarkPlugins = [remarkGfm];
const markdownRehypePlugins = [rehypeHighlight];
// 已开始流式显示的文本在定稿后保留逐词结构与整篇单解析树，避免切块破坏列表/引用链接或卸载选区。
const markdownRehypeStreamPlugins = [rehypeHighlight, rehypeStreamWords];
const markdownRehypeLivePlugins = [rehypeStreamWords];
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

/** 同一解析树按块序号更新，追加段落和定稿不搬移已读内容、不替换容器，定稿后等待尾词 500ms 上浮自然收束。 */
export const Markdown = memo(function Markdown({ text, live = false }: { text: string; live?: boolean }) {
	const [phase, setPhase] = useState<StreamPhase>(live ? "live" : "idle");
	if (live && phase !== "live") setPhase("live");
	else if (!live && phase === "live") setPhase("settling");

	useEffect(() => {
		if (phase !== "settling") return;
		const timer = window.setTimeout(() => setPhase("done"), STREAM_SETTLE_MS);
		return () => window.clearTimeout(timer);
	}, [phase]);

	const streamed = phase !== "idle";
	const streaming = phase === "live" || phase === "settling";
	const plugins = live ? markdownRehypeLivePlugins : streamed ? markdownRehypeStreamPlugins : markdownRehypePlugins;
	return (
		<div className="markdown" data-streaming={streaming || undefined} data-streamed={streamed || undefined}>
			<ReactMarkdown remarkPlugins={markdownRemarkPlugins} rehypePlugins={plugins} components={markdownComponents}>
				{text}
			</ReactMarkdown>
		</div>
	);
});
