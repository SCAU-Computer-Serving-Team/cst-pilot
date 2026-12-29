import {
	readClientTheme,
	readCookieTheme,
	resolveInitialTheme,
	THEME_BOOT_SCRIPT,
	type Theme,
} from "../data/theme-preference.ts";

export { readClientTheme, readCookieTheme, resolveInitialTheme, THEME_BOOT_SCRIPT, type Theme };
export type ResolvedTheme = "light" | "dark";

export const themeLabels: Record<Theme, string> = { system: "跟随系统", light: "浅色", dark: "深色" };
export const nextTheme: Record<Theme, Theme> = { system: "light", light: "dark", dark: "system" };

export const currentTheme = (): Theme => {
	if (typeof document === "undefined") return "system";
	const value = document.documentElement.dataset.theme;
	return value === "dark" || value === "light" || value === "system" ? value : "system";
};
export const resolveTheme = (theme: Theme, systemPrefersDark: boolean): ResolvedTheme =>
	theme === "dark" || (theme === "system" && systemPrefersDark) ? "dark" : "light";
export const currentResolvedTheme = (): ResolvedTheme =>
	resolveTheme(currentTheme(), window.matchMedia("(prefers-color-scheme: dark)").matches);
