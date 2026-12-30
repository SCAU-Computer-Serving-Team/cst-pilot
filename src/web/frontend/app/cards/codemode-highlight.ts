/** 00H 四色克制 JS 词法切分：与桌面端 / TUI 共用同一视觉色阶，同步渲染无异步闪烁。 */
type JsTokenKind = "plain" | "comment" | "keyword" | "literal" | "operator";

type JsToken = {
	kind: JsTokenKind;
	text: string;
	offset: number;
};

export type JsHighlightedLine = {
	offset: number;
	tokens: JsToken[];
};

const JS_KEYWORDS = new Set([
	"async",
	"await",
	"break",
	"case",
	"catch",
	"class",
	"const",
	"continue",
	"default",
	"delete",
	"do",
	"else",
	"export",
	"extends",
	"finally",
	"for",
	"from",
	"function",
	"if",
	"import",
	"in",
	"instanceof",
	"let",
	"new",
	"of",
	"return",
	"static",
	"switch",
	"throw",
	"try",
	"typeof",
	"var",
	"void",
	"while",
	"yield",
]);

const JS_LITERALS = new Set(["true", "false", "null", "undefined", "NaN", "Infinity"]);

function isIdentStart(ch: string): boolean {
	const c = ch.charCodeAt(0);
	return (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95 || c === 36;
}

function isIdentPart(ch: string): boolean {
	const c = ch.charCodeAt(0);
	return isIdentStart(ch) || (c >= 48 && c <= 57);
}

function isDigit(ch: string): boolean {
	const c = ch.charCodeAt(0);
	return c >= 48 && c <= 57;
}

function pushToken(out: JsToken[], kind: JsTokenKind, text: string, offset: number): void {
	if (!text) return;
	const last = out.at(-1);
	if (last && last.kind === kind) last.text += text;
	else out.push({ kind, text, offset });
}

function tokenizeJs(source: string): JsToken[] {
	const out: JsToken[] = [];
	const len = source.length;
	let i = 0;

	while (i < len) {
		const ch = source[i]!;
		const next = i + 1 < len ? source[i + 1] : "";

		if (ch === "/" && next === "/") {
			const start = i;
			i += 2;
			while (i < len && source[i] !== "\n") i++;
			pushToken(out, "comment", source.slice(start, i), start);
			continue;
		}
		if (ch === "/" && next === "*") {
			const start = i;
			i += 2;
			while (i + 1 < len && !(source[i] === "*" && source[i + 1] === "/")) i++;
			i = i + 1 < len ? i + 2 : len;
			pushToken(out, "comment", source.slice(start, i), start);
			continue;
		}
		if (ch === "'" || ch === '"' || ch === "`") {
			const quote = ch;
			const start = i;
			i++;
			while (i < len) {
				if (source[i] === "\\") {
					i = Math.min(len, i + 2);
					continue;
				}
				if (source[i] === quote) {
					i++;
					break;
				}
				i++;
			}
			pushToken(out, "literal", source.slice(start, i), start);
			continue;
		}
		if (isDigit(ch)) {
			const start = i;
			i++;
			while (i < len && /[0-9a-fA-FxXoObB._eE]/.test(source[i]!)) i++;
			pushToken(out, "literal", source.slice(start, i), start);
			continue;
		}
		if (isIdentStart(ch)) {
			const start = i;
			i++;
			while (i < len && isIdentPart(source[i]!)) i++;
			const word = source.slice(start, i);
			if (JS_KEYWORDS.has(word)) pushToken(out, "keyword", word, start);
			else if (JS_LITERALS.has(word)) pushToken(out, "literal", word, start);
			else pushToken(out, "plain", word, start);
			continue;
		}
		if (ch === "|") {
			const step = next === "|" ? 2 : 1;
			pushToken(out, "operator", source.slice(i, i + step), i);
			i += step;
			continue;
		}
		if (ch === "&" && next === "&") {
			pushToken(out, "operator", "&&", i);
			i += 2;
			continue;
		}
		if (ch === ";") {
			pushToken(out, "operator", ";", i);
			i++;
			continue;
		}
		if ((ch === "-" || ch === "=") && next === ">") {
			pushToken(out, "operator", source.slice(i, i + 2), i);
			i += 2;
			continue;
		}
		pushToken(out, "plain", ch, i);
		i++;
	}

	return out;
}

/** 按换行切分高亮词元，保留跨行注释与模板字符串的准确配色，同时供流式逐行淡入复用。 */
export function tokenizeJsLines(source: string): JsHighlightedLine[] {
	const tokens = tokenizeJs(source);
	const lines: JsHighlightedLine[] = [{ offset: 0, tokens: [] }];
	for (const tok of tokens) {
		let pos = 0;
		while (pos < tok.text.length) {
			const nl = tok.text.indexOf("\n", pos);
			if (nl === -1) {
				const slice = tok.text.slice(pos).replace(/\r$/, "");
				if (slice) {
					lines[lines.length - 1]!.tokens.push({
						kind: tok.kind,
						text: slice,
						offset: tok.offset + pos,
					});
				}
				break;
			}
			const slice = tok.text.slice(pos, nl).replace(/\r$/, "");
			if (slice) {
				lines[lines.length - 1]!.tokens.push({
					kind: tok.kind,
					text: slice,
					offset: tok.offset + pos,
				});
			}
			lines.push({ offset: tok.offset + nl + 1, tokens: [] });
			pos = nl + 1;
		}
	}
	return lines;
}
