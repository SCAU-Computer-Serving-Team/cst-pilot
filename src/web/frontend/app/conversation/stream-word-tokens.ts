// 逐词显现词切分（Kubai 030 Rise + 词）：拉丁字母与数字成词，中文单字连带闭合标点成词，
// 空白原样保留，并基于字素簇切分确保肤色表情、旗帜与重音组合字符不被拆分。
const STREAM_WORD_TOKEN =
	/[A-Za-z0-9]+(?:[.,:'’/+-][A-Za-z0-9]+)*[，。、；：！？”’）》）】]*|\s+|[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}][，。、；：！？”’）》）】]*|./gsu;
const ASCII_WORD_JOINER = /^[.,:'’/+-]$/;
const ASCII_WORD_CHAR = /^[A-Za-z0-9]$/;
const CJK_SINGLE_CHAR = /^[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]$/u;
const CLOSING_PUNCT = /^[，。、；：！？”’）》）】]$/;
const graphemeSegmenter =
	typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
		? new Intl.Segmenter(undefined, { granularity: "grapheme" })
		: null;

export function isStreamSpace(token: string): boolean {
	return /^\s+$/.test(token);
}

export function splitStreamTokens(text: string): string[] {
	if (!text) return [];
	if (!graphemeSegmenter) {
		return text.match(STREAM_WORD_TOKEN) ?? [];
	}
	const graphemes: string[] = [];
	for (const seg of graphemeSegmenter.segment(text)) {
		graphemes.push(seg.segment);
	}
	const tokens: string[] = [];
	let i = 0;
	while (i < graphemes.length) {
		const g = graphemes[i]!;
		if (isStreamSpace(g)) {
			let combined = g;
			i += 1;
			while (i < graphemes.length && isStreamSpace(graphemes[i]!)) {
				combined += graphemes[i]!;
				i += 1;
			}
			tokens.push(combined);
			continue;
		}
		if (ASCII_WORD_CHAR.test(g)) {
			let combined = g;
			i += 1;
			while (i < graphemes.length) {
				const next = graphemes[i]!;
				if (ASCII_WORD_CHAR.test(next)) {
					combined += next;
					i += 1;
				} else if (
					ASCII_WORD_JOINER.test(next) &&
					i + 1 < graphemes.length &&
					ASCII_WORD_CHAR.test(graphemes[i + 1]!)
				) {
					combined += next + graphemes[i + 1]!;
					i += 2;
				} else {
					break;
				}
			}
			while (i < graphemes.length && CLOSING_PUNCT.test(graphemes[i]!)) {
				combined += graphemes[i]!;
				i += 1;
			}
			tokens.push(combined);
			continue;
		}
		if (CJK_SINGLE_CHAR.test(g)) {
			let combined = g;
			i += 1;
			while (i < graphemes.length && CLOSING_PUNCT.test(graphemes[i]!)) {
				combined += graphemes[i]!;
				i += 1;
			}
			tokens.push(combined);
			continue;
		}
		tokens.push(g);
		i += 1;
	}
	return tokens;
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
