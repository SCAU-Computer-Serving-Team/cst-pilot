/** 剥离原始 Markdown 语法，输出供单行预览（搜索摘要、分支树、洞察步骤）展示的干净纯文本。 */
export function stripMarkdownSummary(raw: string): string {
	const lines = raw.replace(/\r\n?/g, "\n").split("\n");
	const cleanedLines: string[] = [];
	for (const rawLine of lines) {
		// 跳过代码围栏行、水平分隔线与表格对齐分隔行
		if (/^\s*(?:`{3,}|~{3,})/.test(rawLine)) continue;
		if (/^\s{0,3}(?:[-*_]\s*){3,}$/.test(rawLine)) continue;
		if (/^\s*\|?(?:\s*:?-{3,}:?\s*\|)+\s*:?-{3,}:?\s*\|?\s*$/.test(rawLine)) continue;
		let line = rawLine
			.replace(/^\s{0,3}(?:>\s*)+/, "")
			.replace(/^\s{0,3}#{1,6}\s+/, "")
			.replace(/\s+#+\s*$/, "")
			.replace(/^\s*[-*+]\s+(?:\[[ xX]\]\s+)?/, "");
		if (line.includes("|")) {
			line = line
				.replace(/^\s*\|/, "")
				.replace(/\|\s*$/, "")
				.replace(/\s*\|\s*/g, " ");
		}
		cleanedLines.push(line);
	}
	let text = cleanedLines.join(" ");
	// 图片与链接保留可读文本，保留非链接的普通方括号（如 [可直接修]）
	text = text
		.replace(/!\[([^\]]*)\]\((?:[^()\s]+|\([^)]*\))*(?:\s+"[^"]*")?\)/g, "$1")
		.replace(/\[([^\]]+)\]\((?:[^()\s]+|\([^)]*\))+(?:\s+"[^"]*")?\)/g, "$1")
		.replace(/\[([^\]]+)\]\[[^\]]*\]/g, "$1")
		.replace(/<(https?:\/\/[^>\s]+)>/g, "$1");
	// 行内反引号代码与强调标记（保留 snake_case 标识符内部下划线）
	text = text
		.replace(/`+([^`]+)`+/g, "$1")
		.replace(/\*\*\*([^*\n]+)\*\*\*/g, "$1")
		.replace(/\*\*([^*\n]+)\*\*/g, "$1")
		.replace(/(?<![\w])___([^_\n]+)___(?![\w])/g, "$1")
		.replace(/(?<![\w])__([^_\n]+)__(?![\w])/g, "$1")
		.replace(/(?<!\*)\*([^\s*](?:[^*\n]*?[^\s*])?)\*(?!\*)/g, "$1")
		.replace(/(?<![\w])_([^\s_\n](?:[^_\n]*?[^\s_\n])?)_(?![\w])/g, "$1")
		.replace(/~~([^~\n]+)~~/g, "$1")
		.replace(/\\([\\`*_{}[\]()#+\-.!|>~])/g, "$1");
	return text.replace(/\s+/g, " ").trim();
}
