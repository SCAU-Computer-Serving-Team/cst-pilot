import type { ExportOptions } from "../data/types.ts";

export type ExportQualityPreset = NonNullable<ExportOptions["compressionPreset"]>;

export type GlobalCaptureExportDefaults = {
	settings?: {
		exportCompressEnabled?: boolean;
		compression?: {
			preset?: ExportQualityPreset;
		};
	};
};

export const CAPTURE_SETTINGS_PATH = "/api/settings/capture";

export function resolveGlobalExportDefaultPreset(
	payload: GlobalCaptureExportDefaults | undefined,
): ExportQualityPreset | undefined {
	if (!payload?.settings) return undefined;
	const enabled = payload.settings.exportCompressEnabled ?? true;
	return enabled ? (payload.settings.compression?.preset ?? "medium") : "lossless";
}

export function clampPresetForFormat(
	format: ExportOptions["format"],
	preset: ExportQualityPreset | undefined,
): ExportQualityPreset | undefined {
	if (!preset || format === "html") return undefined;
	return format === "jpeg" && preset === "lossless" ? "high" : preset;
}

export function buildExportRequestBody(
	options: ExportOptions,
	userOverridePreset: ExportQualityPreset | undefined,
	globalDefaultPreset?: ExportQualityPreset | undefined,
): ExportOptions {
	const base: ExportOptions = {
		format: options.format,
		theme: options.theme,
		includeThinking: options.includeThinking,
		includeTools: options.includeTools,
	};
	// 优先沿用用户手动覆盖档位，否则使用当前界面已同步并预览的全局默认档位；未加载到默认配置时省略交由服务端解析。
	const effective = clampPresetForFormat(options.format, userOverridePreset ?? globalDefaultPreset);
	return effective ? { ...base, compressionPreset: effective } : base;
}

export function shouldRefreshExportCaptureDefaults(
	eventName: string,
	rawData: string | undefined,
	sawStreamError: boolean,
): boolean {
	if (eventName === "reset") return true;
	if (eventName === "open") return sawStreamError;
	if (eventName !== "state") return false;
	try {
		const payload = JSON.parse(rawData ?? "null") as { type?: string } | null;
		return payload?.type === "settings_changed";
	} catch {
		return false;
	}
}
