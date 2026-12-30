import { Monitor, Moon, Scan, Sun, Tally1 } from "lucide-react";
import { useMemo, useRef } from "react";
import { apiJson } from "../data/api";
import type { ModelChoice, ModelSelectionPayload } from "../data/model-selection";
import { updateCachedWebSettings } from "../data/web-settings-store";
import { focusSettingsStop, SettingsLoadState, useSettingsFeedback } from "../settings/settings-frame";
import { SettingsSegment } from "../settings/settings-segment";
import { useSettingsResource } from "../settings/use-settings-resource";
import { applyKeyboardFocusStyle, type KeyboardFocusStyle, normalizeKeyboardFocusStyle } from "../shell/kbd-focus";
import { ModelOptionSelect, type ModelSelectOption } from "../shell/model-option-select";
import { currentTheme, type Theme } from "../shell/theme";

const themes = [
	{ id: "system", label: "跟随系统", icon: Monitor },
	{ id: "light", label: "浅色", icon: Sun },
	{ id: "dark", label: "深色", icon: Moon },
];
const kbdFocusStyles = [
	{ id: "brackets", label: "四角", icon: Scan },
	{ id: "rail", label: "游标", icon: Tally1 },
];

type GeneralSettingsData = {
	theme: Theme;
	keyboardFocusStyle?: KeyboardFocusStyle;
};

type AutoNamingModelRef = {
	provider: string;
	modelId: string;
};

type AutoNamingSettingsData = {
	model: AutoNamingModelRef | null;
	followingDefault: boolean;
	effectiveModel: {
		provider: string;
		modelId: string;
		name: string;
		providerName: string;
		available: boolean;
	};
};

const FOLLOW_DEFAULT_KEY = "__follow_default__";
const modelKey = (provider: string, modelId: string) => `${provider}/${modelId}`;

export default function GeneralSettings() {
	const state = useSettingsResource<GeneralSettingsData>("/api/settings");
	const autoNamingState = useSettingsResource<AutoNamingSettingsData>("/api/settings/auto-naming");
	const modelsState = useSettingsResource<ModelSelectionPayload>("/api/models");
	const feedback = useSettingsFeedback();
	const currentKbdStyle = normalizeKeyboardFocusStyle(state.data?.keyboardFocusStyle);
	const listRef = useRef<HTMLElement>(null);

	const availableModels = useMemo<ModelChoice[]>(
		() => (modelsState.data?.catalog ?? []).filter((item) => item.credentialReady),
		[modelsState.data?.catalog],
	);

	function focusRow(rowIdx: number): boolean {
		if (rowIdx < 0) return false;
		const rows = listRef.current?.querySelectorAll<HTMLElement>(".settings-flat-row");
		const target = rows?.[rowIdx]?.querySelector<HTMLElement>(
			'.settings-chip[tabindex="0"], .settings-chip, .model-opt-trigger',
		);
		if (!target) return false;
		focusSettingsStop(target);
		return true;
	}

	async function updateTheme(value: string) {
		if (!state.data || !themes.some((item) => item.id === value)) return;
		const next = value as Theme;
		updateCachedWebSettings({ theme: next });
		const ok = await state.mutateLatest(
			(current) => ({
				theme: next,
				keyboardFocusStyle: normalizeKeyboardFocusStyle(current.keyboardFocusStyle),
			}),
			async (draft, confirmed) => {
				const saved = await apiJson<GeneralSettingsData>("/api/settings", {
					method: "PATCH",
					body: { theme: draft.theme },
				});
				const resolved = {
					theme: saved.theme,
					keyboardFocusStyle: normalizeKeyboardFocusStyle(
						saved.keyboardFocusStyle ?? confirmed.keyboardFocusStyle,
					),
				};
				updateCachedWebSettings(resolved);
				return resolved;
			},
			{
				coalesceKey: "theme",
				onRollback: (confirmed) => {
					updateCachedWebSettings({ theme: confirmed.theme || currentTheme() });
				},
			},
		);
		if (ok) feedback();
	}

	async function updateKbdStyle(value: string) {
		if (!state.data || !kbdFocusStyles.some((item) => item.id === value)) return;
		const next = normalizeKeyboardFocusStyle(value);
		applyKeyboardFocusStyle(next);
		const ok = await state.mutateLatest(
			(current) => ({ theme: current.theme, keyboardFocusStyle: next }),
			async (draft, confirmed) => {
				const target = normalizeKeyboardFocusStyle(draft.keyboardFocusStyle);
				const saved = await apiJson<GeneralSettingsData>("/api/settings", {
					method: "PATCH",
					body: { keyboardFocusStyle: target },
				});
				const resolved = normalizeKeyboardFocusStyle(saved.keyboardFocusStyle ?? target);
				return { theme: confirmed.theme, keyboardFocusStyle: resolved };
			},
			{
				coalesceKey: "kbd",
				onRollback: (confirmed) => {
					applyKeyboardFocusStyle(normalizeKeyboardFocusStyle(confirmed.keyboardFocusStyle));
				},
			},
		);
		if (ok) feedback();
	}

	async function updateAutoNamingModel(nextModel: AutoNamingModelRef | null, previewChoice?: ModelChoice) {
		if (!autoNamingState.data) return;
		const defaultModel = modelsState.data?.defaultModel;
		const ok = await autoNamingState.mutateLatest(
			(current) => {
				if (nextModel === null) {
					return {
						model: null,
						followingDefault: true,
						effectiveModel: defaultModel
							? {
									provider: defaultModel.provider,
									modelId: defaultModel.id,
									name: defaultModel.name,
									providerName: defaultModel.providerName ?? defaultModel.provider,
									available: defaultModel.credentialReady,
								}
							: current.effectiveModel,
					};
				}
				return {
					model: nextModel,
					followingDefault: false,
					effectiveModel: previewChoice
						? {
								provider: previewChoice.provider,
								modelId: previewChoice.id,
								name: previewChoice.name,
								providerName: previewChoice.providerName ?? previewChoice.provider,
								available: previewChoice.credentialReady,
							}
						: current.effectiveModel,
				};
			},
			async (draft) =>
				apiJson<AutoNamingSettingsData>("/api/settings/auto-naming", {
					method: "PATCH",
					body: { model: draft.model },
				}),
			{ coalesceKey: "auto-naming" },
		);
		if (ok) feedback();
		else feedback("保存自动命名模型失败，请重试。", "warning");
	}

	const autoNaming = autoNamingState.error ? null : autoNamingState.data;
	const followingDefault = autoNaming ? autoNaming.followingDefault || autoNaming.model === null : true;
	const selectedKey =
		!followingDefault && autoNaming?.model
			? modelKey(autoNaming.model.provider, autoNaming.model.modelId)
			: FOLLOW_DEFAULT_KEY;
	const defaultModelName =
		modelsState.data?.defaultModel?.name || (followingDefault ? autoNaming?.effectiveModel.name : undefined) || "";
	const effectiveName = autoNaming?.effectiveModel.name || autoNaming?.effectiveModel.modelId || "";
	const effectiveProvider = autoNaming?.effectiveModel.providerName || autoNaming?.effectiveModel.provider || "";
	const explicitMeta = autoNaming
		? autoNaming.effectiveModel.available
			? effectiveProvider
			: effectiveProvider
				? `${effectiveProvider} · 不可用`
				: "不可用"
		: "";
	const triggerAriaLabel = autoNaming
		? followingDefault
			? `自动命名模型：跟随默认 ${effectiveName}`
			: `自动命名模型：${effectiveName}${explicitMeta ? ` ${explicitMeta}` : ""}`
		: "自动命名模型";

	const modelOptions: ModelSelectOption[] = availableModels.map((item) => ({
		key: modelKey(item.provider, item.id),
		name: item.name,
		meta: item.providerName ?? item.provider,
	}));

	return (
		<>
			<SettingsLoadState {...state} onRetry={() => void state.refresh()} />
			{state.data && (
				<section ref={listRef} className="settings-flat-list" aria-label="常规设置">
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span className="cjk">界面主题</span>
						</div>
						<SettingsSegment
							label="界面主题"
							value={state.data.theme}
							items={themes}
							busy={false}
							onChange={(value) => void updateTheme(value)}
							onVerticalNav={(dir) => focusRow(dir < 0 ? -1 : 1)}
						/>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span className="cjk">方向键选中样式</span>
						</div>
						<SettingsSegment
							label="方向键选中样式"
							value={currentKbdStyle}
							items={kbdFocusStyles}
							busy={false}
							onChange={(value) => void updateKbdStyle(value)}
							onVerticalNav={(dir) => focusRow(dir < 0 ? 0 : 2)}
						/>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span className="cjk">自动命名模型</span>
						</div>
						<ModelOptionSelect
							selectedKey={selectedKey}
							topOption={{
								key: FOLLOW_DEFAULT_KEY,
								name: "跟随默认",
								meta: defaultModelName || undefined,
							}}
							options={modelOptions}
							triggerPrimary={
								!autoNaming
									? autoNamingState.error
										? "读取失败"
										: "加载中…"
									: followingDefault
										? "跟随默认"
										: effectiveName
							}
							triggerMeta={
								autoNaming
									? followingDefault
										? effectiveName
											? autoNaming.effectiveModel.available
												? effectiveName
												: `${effectiveName}（不可用）`
											: undefined
										: explicitMeta || undefined
									: undefined
							}
							ariaLabel={triggerAriaLabel}
							menuAriaLabel="选择自动命名模型"
							disabled={!autoNaming && !autoNamingState.error}
							loading={modelsState.loading && !modelsState.data}
							errorNode={
								modelsState.error && !modelsState.data ? (
									<div className="settings-autonaming-error" role="alert">
										<span>模型列表加载失败</span>
										<button
											type="button"
											className="btn-ghost settings-autonaming-retry"
											onClick={() => void modelsState.refresh()}
										>
											重试
										</button>
									</div>
								) : undefined
							}
							onSelect={(key) => {
								if (key === FOLLOW_DEFAULT_KEY) {
									if (!followingDefault) void updateAutoNamingModel(null);
									return;
								}
								const item = availableModels.find((m) => modelKey(m.provider, m.id) === key);
								if (item) {
									void updateAutoNamingModel({ provider: item.provider, modelId: item.id }, item);
								}
							}}
							onVerticalNav={(dir) => {
								if (dir < 0) focusRow(1);
							}}
						/>
					</div>
				</section>
			)}
		</>
	);
}
