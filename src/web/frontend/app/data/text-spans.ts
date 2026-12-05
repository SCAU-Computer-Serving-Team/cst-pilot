export type MatchSpan = { start: number; end: number };

export function scalarOffsets(text: string): number[] {
	const offsets = [0];
	let offset = 0;
	for (const char of text) {
		offset += char.length;
		offsets.push(offset);
	}
	return offsets;
}

/** Search API spans count Unicode scalar values; DOM string slices count UTF-16 units. */
export function scalarSpansToUtf16(text: string, spans: readonly MatchSpan[]): MatchSpan[] {
	const offsets = scalarOffsets(text);
	return spans.flatMap((span) => {
		const start = offsets[span.start];
		const end = offsets[span.end];
		return start !== undefined && end !== undefined && start < end ? [{ start, end }] : [];
	});
}
