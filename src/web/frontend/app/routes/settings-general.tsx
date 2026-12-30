import { Check, ChevronDown, Monitor, Moon, Scan, Sun, Tally1 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { apiJson } from "../data/api";
import type { ModelChoice, ModelSelectionPayload } from "../data/model-selection";
import { updateCachedWebSettings } from "../data/web-settings-store";
import { focusSettingsStop, SettingsLoadState, useSettingsFeedback } from "../settings/settings-frame";
import { SettingsSegment } from "../settings/settings-segment";
import { useSettingsResource } from "../settings/use-settings-resource";
import {
	applyKeyboardFocusStyle,
	KbdFocusOverlay,
	type KeyboardFocusStyle,
	normalizeKeyboardFocusStyle,
	useKeyboardFocusStyle,
	usePointerMutex,
} from "../shell/kbd-focus";
import { scrollRowIntoView } from "../shell/keyboard-navigation";
import { usePanelDismiss } from "../shell/panel-dismiss";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { currentTheme, type Theme } from "../shell/theme";
import { usePresenceExit } from "../shell/use-presence-exit";
import { useWorkspaceShell } from "../shell/workspace-shell-context";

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
	const shell = useWorkspaceShell();
	const kbdStyle = useKeyboardFocusStyle();
	const currentKbdStyle = normalizeKeyboardFocusStyle(state.data?.keyboardFocusStyle);
	const listRef = useRef<HTMLElement>(null);

	const [autoNamingOpen, setAutoNamingOpen] = useState(false);
	const autoNamingOpenedFromKbdRef = useRef(false);
	const autoNamingDropdownRef = useRef<HTMLDivElement>(null);
	const autoNamingTriggerRef = useRef<HTMLButtonElement>(null);
	const autoNamingListRef = useRef<HTMLDivElement | null>(null);
	const autoNamingItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const [menuFocusedId, setMenuFocusedId] = useState<string | null>(null);
	const [menuKbdActive, setMenuKbdActive] = useState(false);
	const clearMenuKbd = useCallback(() => setMenuKbdActive(false), []);
	const autoNamingPresence = usePresenceExit(autoNamingOpen ? true : null, 150);
	useSmoothWheel(autoNamingListRef, { attachKey: autoNamingPresence.mounted });
	usePointerMutex(autoNamingOpen && menuKbdActive, clearMenuKbd);

	const closeAutoNamingMenu = useCallback((restoreFocus = false) => {
		autoNamingOpenedFromKbdRef.current = false;
		setAutoNamingOpen(false);
		setMenuFocusedId(null);
		setMenuKbdActive(false);
		if (restoreFocus) {
			requestAnimationFrame(() => autoNamingTriggerRef.current?.focus({ preventScroll: true }));
		}
	}, []);

	usePanelDismiss(autoNamingOpen, () => closeAutoNamingMenu(true), autoNamingDropdownRef, autoNamingTriggerRef);

	useEffect(() => {
		if (shell?.appActive || autoNamingState.error) closeAutoNamingMenu(false);
	}, [shell?.appActive, autoNamingState.error, closeAutoNamingMenu]);

	useEffect(() => {
		if (!autoNamingOpen) return;
		const focusSelected = () => {
			const list = autoNamingListRef.current;
			if (!list) return;
			const target =
				list.querySelector<HTMLButtonElement>('button[role="option"][aria-selected="true"]') ??
				list.querySelector<HTMLButtonElement>('button[role="option"], button.settings-autonaming-retry');
			if (target) {
				const oid = target.dataset.optionId ?? null;
				if (autoNamingOpenedFromKbdRef.current && oid) {
					setMenuKbdActive(true);
					setMenuFocusedId(oid);
				}
				target.focus({ preventScroll: true });
				scrollRowIntoView(list, target);
			}
		};
		const frame = window.requestAnimationFrame(focusSelected);
		const onPointerDown = (event: PointerEvent) => {
			if (autoNamingDropdownRef.current && !autoNamingDropdownRef.current.contains(event.target as Node)) {
				closeAutoNamingMenu(false);
			}
		};
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.isComposing || event.keyCode === 229) return;
			const list = autoNamingListRef.current;
			const options = list
				? [...list.querySelectorAll<HTMLButtonElement>('button[role="option"], button.settings-autonaming-retry')]
				: [];
			if (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey) {
				closeAutoNamingMenu(false);
				return;
			}
			if (!options.length) return;
			const curIdx = options.indexOf(document.activeElement as HTMLButtonElement);
			if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
				event.preventDefault();
				event.stopPropagation();
				setMenuKbdActive(true);
				let next = curIdx;
				if (event.key === "Home") next = 0;
				else if (event.key === "End") next = options.length - 1;
				else if (event.key === "ArrowDown") next = curIdx < 0 ? 0 : (curIdx + 1) % options.length;
				else if (event.key === "ArrowUp") next = curIdx <= 0 ? options.length - 1 : curIdx - 1;
				const el = options[next];
				if (el) {
					const oid = el.dataset.optionId ?? null;
					setMenuFocusedId(oid);
					el.focus({ preventScroll: true });
					if (list) scrollRowIntoView(list, el);
				}
			}
		};
		window.addEventListener("pointerdown", onPointerDown, true);
		window.addEventListener("keydown", onKeyDown, true);
		return () => {
			window.cancelAnimationFrame(frame);
			window.removeEventListener("pointerdown", onPointerDown, true);
			window.removeEventListener("keydown", onKeyDown, true);
		};
	}, [autoNamingOpen, closeAutoNamingMenu]);

	const availableModels = useMemo<ModelChoice[]>(
		() => (modelsState.data?.catalog ?? []).filter((item) => item.credentialReady),
		[modelsState.data?.catalog],
	);

	function focusRow(rowIdx: number): boolean {
		if (rowIdx < 0) return false;
		const rows = listRef.current?.querySelectorAll<HTMLElement>(".settings-flat-row");
		const target = rows?.[rowIdx]?.querySelector<HTMLElement>(
			'.settings-chip[tabindex="0"], .settings-chip, .settings-autonaming-trigger',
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

	return (
		<>
			<SettingsLoadState {...state} onRetry={() => void state.refresh()} />
			{state.data && (
				<section ref={listRef} className="settings-flat-list" aria-label="常规设置">
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>界面主题</span>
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
							<span>方向键选中样式</span>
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
							<span>自动命名模型</span>
						</div>
						<div
							className="settings-autonaming-dropdown"
							ref={autoNamingDropdownRef}
							data-open={autoNamingOpen || autoNamingPresence.mounted ? "true" : undefined}
						>
							<button
								ref={autoNamingTriggerRef}
								type="button"
								className="settings-autonaming-trigger"
								aria-haspopup="listbox"
								aria-expanded={autoNamingOpen}
								aria-label={triggerAriaLabel}
								disabled={!autoNaming && !autoNamingState.error}
								onKeyDown={(event) => {
									if (autoNamingOpen || event.nativeEvent.isComposing || event.keyCode === 229) return;
									if (event.altKey && event.key === "ArrowDown" && autoNaming) {
										event.preventDefault();
										event.stopPropagation();
										autoNamingOpenedFromKbdRef.current = true;
										setMenuKbdActive(true);
										setMenuFocusedId(selectedKey);
										setAutoNamingOpen(true);
										return;
									}
									if (
										!event.altKey &&
										!event.ctrlKey &&
										!event.metaKey &&
										!event.shiftKey &&
										event.key === "ArrowUp"
									) {
										event.preventDefault();
										event.stopPropagation();
										focusRow(1);
									}
								}}
								onClick={(event) => {
									if (!autoNaming) {
										if (autoNamingState.error) void autoNamingState.refresh();
										return;
									}
									const fromKbd = event.detail === 0;
									if (!autoNamingOpen) {
										autoNamingOpenedFromKbdRef.current = fromKbd;
										if (fromKbd) {
											setMenuKbdActive(true);
											setMenuFocusedId(selectedKey);
										} else {
											setMenuKbdActive(false);
											setMenuFocusedId(null);
										}
										setAutoNamingOpen(true);
									} else {
										closeAutoNamingMenu(fromKbd);
									}
								}}
							>
								<span className="settings-autonaming-trigger-main">
									{!autoNaming ? (
										<span className="settings-autonaming-meta">
											{autoNamingState.error ? "读取失败 · 点击重试" : "加载中…"}
										</span>
									) : followingDefault ? (
										<>
											<strong className="settings-autonaming-primary">跟随默认</strong>
											{effectiveName && (
												<span className="settings-autonaming-meta">
													{autoNaming.effectiveModel.available
														? effectiveName
														: `${effectiveName}（不可用）`}
												</span>
											)}
										</>
									) : (
										<>
											<strong className="settings-autonaming-primary">{effectiveName}</strong>
											{explicitMeta && <span className="settings-autonaming-meta">{explicitMeta}</span>}
										</>
									)}
								</span>
								<ChevronDown size={14} aria-hidden="true" />
							</button>
							{autoNamingPresence.mounted && autoNaming && (
								<div
									ref={(node) => {
										autoNamingListRef.current = node;
										autoNamingPresence.surfaceRef(node);
									}}
									className="tier-2-glass tier-2-menu popover settings-autonaming-menu"
									role="listbox"
									aria-label="选择自动命名模型"
									data-state={autoNamingPresence.state}
									data-exiting={autoNamingPresence.exiting ? "true" : undefined}
									data-kbd-active={menuKbdActive && menuFocusedId ? "true" : undefined}
									inert={autoNamingPresence.exiting || undefined}
									aria-hidden={autoNamingPresence.exiting || undefined}
								>
									<div className="tier-2-menu-list settings-autonaming-list">
										<button
											type="button"
											role="option"
											className="menu-row settings-autonaming-option"
											aria-selected={selectedKey === FOLLOW_DEFAULT_KEY}
											data-option-id={FOLLOW_DEFAULT_KEY}
											ref={(node) => {
												if (node) autoNamingItemRefs.current.set(FOLLOW_DEFAULT_KEY, node);
												else autoNamingItemRefs.current.delete(FOLLOW_DEFAULT_KEY);
											}}
											onMouseMove={() => {
												if (menuKbdActive) setMenuKbdActive(false);
											}}
											onClick={() => {
												closeAutoNamingMenu(true);
												if (!followingDefault) {
													void updateAutoNamingModel(null);
												}
											}}
										>
											<span className="settings-autonaming-option-copy">
												<span className="settings-autonaming-option-name">跟随默认</span>
												{defaultModelName && (
													<span className="settings-autonaming-option-meta">{defaultModelName}</span>
												)}
											</span>
											{selectedKey === FOLLOW_DEFAULT_KEY && (
												<Check size={14} className="settings-select-check" aria-hidden="true" />
											)}
										</button>
										<hr className="menu-sep" />
										{modelsState.loading && !modelsState.data ? (
											<p className="settings-autonaming-empty">正在加载模型列表…</p>
										) : modelsState.error && !modelsState.data ? (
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
										) : availableModels.length === 0 ? (
											<p className="settings-autonaming-empty">暂未配置可用模型</p>
										) : (
											availableModels.map((item) => {
												const key = modelKey(item.provider, item.id);
												const isSelected = selectedKey === key;
												return (
													<button
														key={key}
														type="button"
														role="option"
														className="menu-row settings-autonaming-option"
														aria-selected={isSelected}
														data-option-id={key}
														ref={(node) => {
															if (node) autoNamingItemRefs.current.set(key, node);
															else autoNamingItemRefs.current.delete(key);
														}}
														onMouseMove={() => {
															if (menuKbdActive) setMenuKbdActive(false);
														}}
														onClick={() => {
															closeAutoNamingMenu(true);
															if (!isSelected) {
																void updateAutoNamingModel(
																	{ provider: item.provider, modelId: item.id },
																	item,
																);
															}
														}}
													>
														<span className="settings-autonaming-option-copy">
															<span className="settings-autonaming-option-name">{item.name}</span>
															<span className="settings-autonaming-option-meta">
																{item.providerName ?? item.provider}
															</span>
														</span>
														{isSelected && (
															<Check size={14} className="settings-select-check" aria-hidden="true" />
														)}
													</button>
												);
											})
										)}
									</div>
									<KbdFocusOverlay
										containerRef={autoNamingListRef}
										itemRefs={autoNamingItemRefs}
										targetId={menuKbdActive && menuFocusedId ? menuFocusedId : null}
										style={kbdStyle}
										railPlacement="inside"
										bracketOutset={2}
									/>
								</div>
							)}
						</div>
					</div>
				</section>
			)}
		</>
	);
}
