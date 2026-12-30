import dos from "highlight.js/lib/languages/dos";
import powershell from "highlight.js/lib/languages/powershell";
import { common } from "lowlight";
import type { Options as RehypeHighlightOptions } from "rehype-highlight";

export const MARKDOWN_HIGHLIGHT_OPTIONS: RehypeHighlightOptions = {
	detect: false,
	plainText: ["text", "plain", "tree", "markdown"],
	languages: {
		...common,
		powershell,
		dos,
	},
	aliases: {
		powershell: ["ps1", "pwsh"],
		dos: ["bat", "cmd"],
	},
};
