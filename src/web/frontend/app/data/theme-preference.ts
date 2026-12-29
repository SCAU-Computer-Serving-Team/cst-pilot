export type Theme = "system" | "light" | "dark";

const THEME_STORAGE_KEY = "cst-theme";
const THEME_COOKIE_NAME = "cst-theme";

function parseThemePreference(raw: unknown): Theme | null {
	return raw === "dark" || raw === "light" || raw === "system" ? raw : null;
}

export function readCookieTheme(cookieHeader?: string): Theme | null {
	const raw = cookieHeader ?? (typeof document !== "undefined" ? document.cookie : "");
	const match = /(?:^|;\s*)cst-theme=(dark|light|system)(?:;|$)/.exec(raw);
	return parseThemePreference(match?.[1]);
}

export function resolveInitialTheme({
	cookie,
	stored,
	dom,
}: {
	cookie?: string | null;
	stored?: string | null;
	dom?: string | null;
}): Theme {
	const fromCookie = parseThemePreference(cookie);
	if (fromCookie) return fromCookie;
	const fromStored = parseThemePreference(stored);
	if (fromStored) return fromStored;
	if (dom === "dark" || dom === "system") return dom;
	return "system";
}

export function readClientTheme(): Theme {
	if (typeof document === "undefined") return "system";
	let stored: string | null = null;
	try {
		stored = window.localStorage.getItem(THEME_STORAGE_KEY);
	} catch {
		/* 隐私模式或存储受限时忽略本地缓存读取。 */
	}
	return resolveInitialTheme({
		cookie: readCookieTheme(document.cookie),
		stored,
		dom: document.documentElement.dataset.theme ?? null,
	});
}

export function persistThemePreference(theme: Theme): void {
	if (typeof window !== "undefined") {
		try {
			window.localStorage.setItem(THEME_STORAGE_KEY, theme);
		} catch {
			/* 隐私模式或存储受限时忽略本地缓存写入。 */
		}
	}
	if (typeof document !== "undefined") {
		try {
			// biome-ignore lint/suspicious/noDocumentCookie: 同步写入 cst-theme Cookie 供服务端首屏注入主题，避免刷新闪白。
			document.cookie = `${THEME_COOKIE_NAME}=${theme}; Path=/; SameSite=Strict`;
		} catch {
			/* 忽略 Cookie 写入受限。 */
		}
	}
}

/** 首屏渲染前同步写入 data-theme，避免直达或刷新 /login 时在深色/跟随系统下闪白。 */
export const THEME_BOOT_SCRIPT = `(function(){try{if(location.pathname==="/_export")return;var r=document.documentElement;var m=/(?:^|;\\s*)cst-theme=(dark|light|system)(?:;|$)/.exec(document.cookie);var s=null;try{s=localStorage.getItem("cst-theme");}catch(e){}var d=r.dataset.theme;var t=m?m[1]:(s==="dark"||s==="light"||s==="system"?s:(d==="dark"||d==="system"?d:"system"));r.dataset.theme=t;}catch(e){}})();`;
