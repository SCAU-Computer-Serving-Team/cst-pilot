// 逐词显现词切分（Kubai 030 Rise + 词）：拉丁字母与数字成词，中文单字连带闭合标点成词，空白原样保留。
const STREAM_WORD_TOKEN =
	/[A-Za-z0-9]+(?:[.,:'’/+-][A-Za-z0-9]+)*[，。、；：！？”’）》）】]*|\s+|[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}][，。、；：！？”’）》）】]*|./gsu;

export function isStreamSpace(token: string): boolean {
	return /^\s+$/.test(token);
}

export function splitStreamTokens(text: string): string[] {
	return text.match(STREAM_WORD_TOKEN) ?? [];
}

/** 收集每个非空白词对应的 tokens 切片右边界，确保逐步揭示时每一帧都有可见新词落入。 */
export function collectTitleWordEndIndices(tokens: readonly string[]): number[] {
	const indices: number[] = [];
	for (let i = 0; i < tokens.length; i++) {
		if (!isStreamSpace(tokens[i]!)) indices.push(i + 1);
	}
	return indices;
}

/** 计算标题逐词揭示步长：总揭示窗口约 420ms，单步夹紧在 [26, 48] ms。 */
export function computeTitleRevealStepMs(wordCount: number): number {
	return Math.min(48, Math.max(26, Math.round(420 / Math.max(1, wordCount))));
}
