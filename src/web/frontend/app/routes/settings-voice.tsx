import { Check, ChevronDown, TriangleAlert } from "lucide-react";
import {
	type FocusEvent as ReactFocusEvent,
	type MouseEvent as ReactMouseEvent,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { apiJson } from "../data/api";
import { cachedSetting, patchSetting, updateVoicePackage, voicePackageRevision } from "../data/settings-resource-cache";
import { focusSettingsStop, SettingsLoadState, SettingsSection, useSettingsFeedback } from "../settings/settings-frame";
import { SettingsSegment } from "../settings/settings-segment";
import { useSettingsResource } from "../settings/use-settings-resource";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { scrollRowIntoView } from "../shell/keyboard-navigation";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { usePresenceExit } from "../shell/use-presence-exit";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import {
	type BrowserAudioInputDevice,
	type BrowserVoiceCaptureHandle,
	effectiveWebMicrophoneId,
	listBrowserMicrophones,
	startBrowserVoiceCapture,
	type VoicePackageStatusDto,
	type VoicePolishModel,
	type VoicePolishTestResponse,
	type VoiceSettingsPayload,
} from "../voice/voice-audio";
import {
	formatVoiceHotkeyLabel,
	keyEventToVoiceHotkeySpec,
	standaloneModifierFromKeyEvent,
} from "../voice/voice-hotkey";

const TRIGGER_MODE_ITEMS = [
	{ id: "toggle", label: "点击切换" },
	{ id: "hold", label: "按住说话" },
] as const;

const METER_BARS = [
	{ id: "m0", height: 5 },
	{ id: "m1", height: 8 },
	{ id: "m2", height: 11 },
	{ id: "m3", height: 14 },
	{ id: "m4", height: 11 },
	{ id: "m5", height: 8 },
] as const;

function VoiceSwitch({
	label,
	checked,
	disabled,
	busy,
	buttonRef,
	onFocus,
	onBlur,
	onChange,
}: {
	label: string;
	checked: boolean;
	disabled?: boolean;
	busy?: boolean;
	buttonRef?: (node: HTMLButtonElement | null) => void;
	onFocus?: (event: ReactFocusEvent<HTMLButtonElement>) => void;
	onBlur?: (event: ReactFocusEvent<HTMLButtonElement>) => void;
	onChange: (next: boolean, event: ReactMouseEvent<HTMLButtonElement>) => void;
}) {
	return (
		<button
			ref={buttonRef}
			type="button"
			role="switch"
			aria-label={label}
			aria-checked={checked}
			aria-disabled={disabled || busy || undefined}
			disabled={disabled}
			className="settings-switch"
			onFocus={onFocus}
			onBlur={onBlur}
			onClick={(event) => {
				if (disabled || busy) return;
				onChange(!checked, event);
			}}
		>
			<span className="settings-switch-thumb" aria-hidden="true" />
		</button>
	);
}

export default function VoiceSettings() {
	const voiceState = useSettingsResource<VoiceSettingsPayload>("/api/settings/voice");
	const feedback = useSettingsFeedback();
	const kbdStyle = useKeyboardFocusStyle();
	const [busy, setBusy] = useState(false);
	const [pkgBusy, setPkgBusy] = useState(false);
	const [removeArmed, setRemoveArmed] = useState(false);
	const [recordingHotkey, setRecordingHotkey] = useState(false);
	const [devices, setDevices] = useState<BrowserAudioInputDevice[]>([]);
	const [micMenuOpen, setMicMenuOpen] = useState(false);
	const [polishMenuOpen, setPolishMenuOpen] = useState(false);
	const [polishTesting, setPolishTesting] = useState(false);
	const [polishTestError, setPolishTestError] = useState("");
	const polishTestRef = useRef<AbortController | null>(null);
	const [meterLevel, setMeterLevel] = useState(0);
	const [monitorError, setMonitorError] = useState("");
	const channelSuspended = useWorkspaceShell()?.appActive ?? false;
	const [hidden, setHidden] = useState(() => typeof document !== "undefined" && document.hidden);
	useEffect(() => {
		const onVisibility = () => setHidden(document.hidden);
		document.addEventListener("visibilitychange", onVisibility);
		onVisibility();
		return () => document.removeEventListener("visibilitychange", onVisibility);
	}, []);
	const micMenuPresence = usePresenceExit(micMenuOpen ? true : null, 150);
	const polishMenuPresence = usePresenceExit(polishMenuOpen ? true : null, 150);

	const stackRef = useRef<HTMLDivElement>(null);
	const controlRefs = useRef<Map<string, HTMLElement>>(new Map());
	const [focusedControlId, setFocusedControlId] = useState<string | null>(null);
	const [kbdActive, setKbdActive] = useState(false);
	const clearKbd = useCallback(() => setKbdActive(false), []);
	usePointerMutex(kbdActive, clearKbd);

	const hotkeyTriggerRef = useRef<HTMLButtonElement | null>(null);
	const micMenuRef = useRef<HTMLDivElement>(null);
	const micListRef = useRef<HTMLDivElement | null>(null);
	const micOptionRefs = useRef<Map<string, HTMLElement>>(new Map());
	const micTriggerRef = useRef<HTMLButtonElement | null>(null);
	const micOpenedFromKbdRef = useRef(false);
	const [micMenuKbdActive, setMicMenuKbdActive] = useState(false);
	const [micFocusedKey, setMicFocusedKey] = useState<string | null>(null);
	const clearMicMenuKbd = useCallback(() => setMicMenuKbdActive(false), []);
	usePointerMutex(micMenuKbdActive, clearMicMenuKbd);
	useSmoothWheel(micListRef);

	const polishMenuRef = useRef<HTMLDivElement>(null);
	const polishListRef = useRef<HTMLDivElement | null>(null);
	const polishOptionRefs = useRef<Map<string, HTMLElement>>(new Map());
	const polishTriggerRef = useRef<HTMLButtonElement | null>(null);
	const polishOpenedFromKbdRef = useRef(false);
	const [polishMenuKbdActive, setPolishMenuKbdActive] = useState(false);
	const [polishFocusedKey, setPolishFocusedKey] = useState<string | null>(null);
	const clearPolishMenuKbd = useCallback(() => setPolishMenuKbdActive(false), []);
	usePointerMutex(polishMenuKbdActive, clearPolishMenuKbd);
	useSmoothWheel(polishListRef);

	const monitorRef = useRef<BrowserVoiceCaptureHandle | null>(null);
	const lastMeterPaintRef = useRef(0);

	const deviceRequest = useRef(0);

	const registerControl = useCallback((id: string, extraRef?: (node: HTMLButtonElement | null) => void) => {
		return (node: HTMLButtonElement | null) => {
			if (node) controlRefs.current.set(id, node);
			else controlRefs.current.delete(id);
			extraRef?.(node);
		};
	}, []);

	const controlFocusProps = useCallback(
		(id: string) => ({
			onFocus: (event: ReactFocusEvent<HTMLButtonElement>) => {
				const fromKbdEntry = event.currentTarget.dataset.kbdFocusEntry === "true";
				delete event.currentTarget.dataset.kbdFocusEntry;
				setFocusedControlId(id);
				if (fromKbdEntry || event.currentTarget.matches(":focus-visible")) {
					setKbdActive(true);
				}
			},
			onBlur: (event: ReactFocusEvent<HTMLButtonElement>) => {
				setFocusedControlId((prev) => (prev === id ? null : prev));
				if (!stackRef.current?.contains(event.relatedTarget as Node | null)) {
					setKbdActive(false);
				}
			},
		}),
		[],
	);

	const syncClickPointerState = useCallback((detail: number) => {
		if (detail > 0) setKbdActive(false);
		else setKbdActive(true);
	}, []);

	const refreshDevices = useCallback(async () => {
		const id = ++deviceRequest.current;
		const list = await listBrowserMicrophones();
		if (id === deviceRequest.current) setDevices(list);
	}, []);

	useEffect(() => {
		void refreshDevices();
	}, [refreshDevices]);

	const packageState = voiceState.data?.package?.state;
	useEffect(() => {
		if (packageState !== "ready") setRemoveArmed(false);
	}, [packageState]);

	// Live 6-bar microphone level monitor while installed, enabled, valid, and Web channel active.
	const installed = Boolean(voiceState.data?.package?.installed);
	const voiceEnabled = Boolean(voiceState.data?.settings?.enabled);
	const hasConfigError = Boolean(voiceState.data?.configError);
	const microphoneId = effectiveWebMicrophoneId(voiceState.data?.settings);

	const controlsDisabled = !installed || busy || hasConfigError || channelSuspended;
	const aiPolishEnabled = voiceState.data?.settings?.aiPolish ?? true;
	useEffect(() => {
		if (controlsDisabled) {
			setMicMenuOpen(false);
			setPolishMenuOpen(false);
			setRecordingHotkey(false);
		}
	}, [controlsDisabled]);
	const resetPolishTest = useCallback(() => {
		polishTestRef.current?.abort();
		polishTestRef.current = null;
		setPolishTesting(false);
		setPolishTestError("");
	}, []);
	const testScope =
		installed && aiPolishEnabled && !hasConfigError && !channelSuspended
			? JSON.stringify(voiceState.data?.settings.polishModel ?? "auto")
			: null;
	useLayoutEffect(() => {
		if (!testScope) setPolishMenuOpen(false);
		resetPolishTest();
		return () => polishTestRef.current?.abort();
	}, [testScope, resetPolishTest]);

	useEffect(() => {
		const isStandby = () => channelSuspended || hidden || document.hidden;
		if (!installed || !voiceEnabled || hasConfigError || voiceState.error || isStandby()) {
			monitorRef.current?.cancel();
			monitorRef.current = null;
			setMeterLevel(0);
			setMonitorError("");
			return;
		}
		let cancelled = false;
		const abort = new AbortController();
		setMonitorError("");
		void startBrowserVoiceCapture({
			deviceId: microphoneId,
			recordAudio: false,
			signal: abort.signal,
			onMeter: (level) => {
				const now = performance.now();
				if (!cancelled && now - lastMeterPaintRef.current >= 64) {
					lastMeterPaintRef.current = now;
					setMeterLevel(level);
				}
			},
			onDeviceEnded: (msg) => {
				if (!cancelled) {
					monitorRef.current = null;
					setMeterLevel(0);
					setMonitorError(msg);
				}
			},
		})
			.then((handle) => {
				if (cancelled || isStandby()) {
					handle.cancel();
				} else {
					monitorRef.current = handle;
					setMonitorError("");
					void refreshDevices();
				}
			})
			.catch((cause) => {
				if (!cancelled && !abort.signal.aborted) {
					setMeterLevel(0);
					setMonitorError(cause instanceof Error ? cause.message : "麦克风监听不可用，请检查权限或设备连接。");
				}
			});

		return () => {
			cancelled = true;
			abort.abort();

			monitorRef.current?.cancel();
			monitorRef.current = null;
			setMeterLevel(0);
		};
	}, [
		installed,
		voiceEnabled,
		hasConfigError,
		voiceState.error,
		hidden,
		channelSuspended,
		microphoneId,
		refreshDevices,
	]);

	const patchVoice = useCallback(
		async (patch: Record<string, unknown>, customMessage?: string) => {
			if (busy) return;
			setBusy(true);
			try {
				await patchSetting<VoiceSettingsPayload>("/api/settings/voice", patch);
				feedback(customMessage);
			} catch (cause) {
				feedback(cause instanceof Error ? cause.message : "保存语音输入设置失败", "warning");
			} finally {
				setBusy(false);
			}
		},
		[busy, feedback],
	);

	// Hotkey recorder: stages standalone modifiers until clean keyup so combos like Ctrl+Shift+V
	// never prematurely commit LCtrl, cancels on Esc or window blur, and ignores AltGr.
	useEffect(() => {
		if (controlsDisabled || !recordingHotkey) return;
		let stagedModifier: { spec: string; code: string } | null = null;
		const restore = () => {
			if (hotkeyTriggerRef.current) {
				setKbdActive(true);
				focusSettingsStop(hotkeyTriggerRef.current);
			}
		};
		const commitSpec = (spec: string) => {
			stagedModifier = null;
			setRecordingHotkey(false);
			restore();
			void patchVoice({ hotkey: spec }, `语音快捷键已更新为 ${formatVoiceHotkeyLabel(spec)}`);
		};
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.isComposing || event.keyCode === 229) return;
			event.preventDefault();
			event.stopPropagation();
			if (event.repeat) return;
			if (event.key === "Escape") {
				stagedModifier = null;
				setRecordingHotkey(false);
				restore();
				return;
			}
			const standalone = standaloneModifierFromKeyEvent(event);
			if (standalone) {
				stagedModifier = { spec: standalone, code: event.code };
				return;
			}
			// Any other modifier combo or non-modifier key clears staged standalone modifier.
			stagedModifier = null;
			const spec = keyEventToVoiceHotkeySpec(event);
			if (!spec) return;
			commitSpec(spec);
		};
		const onKeyUp = (event: KeyboardEvent) => {
			if (!stagedModifier) return;
			if (event.code === stagedModifier.code) {
				const spec = stagedModifier.spec;
				commitSpec(spec);
			} else {
				stagedModifier = null;
			}
		};
		const onBlur = () => {
			stagedModifier = null;
			setRecordingHotkey(false);
		};
		window.addEventListener("keydown", onKeyDown, true);
		window.addEventListener("keyup", onKeyUp, true);
		window.addEventListener("blur", onBlur);
		return () => {
			window.removeEventListener("keydown", onKeyDown, true);
			window.removeEventListener("keyup", onKeyUp, true);
			window.removeEventListener("blur", onBlur);
		};
	}, [controlsDisabled, recordingHotkey, patchVoice]);

	useEffect(() => {
		if (!micMenuOpen) {
			micOpenedFromKbdRef.current = false;
			setMicMenuKbdActive(false);
			setMicFocusedKey(null);
			return;
		}
		const openedFromKbd = micOpenedFromKbdRef.current;
		const focusSelectedOption = () => {
			const menu = micListRef.current;
			if (!menu) return;
			const selected =
				menu.querySelector<HTMLButtonElement>('button[role="option"][aria-selected="true"]') ??
				menu.querySelector<HTMLButtonElement>('button[role="option"]');
			const key = selected?.dataset.optionKey ?? null;
			setMicFocusedKey(key);
			if (openedFromKbd) {
				setMicMenuKbdActive(true);
				if (selected) {
					scrollRowIntoView(menu, selected);
					selected.focus({ preventScroll: true });
				}
			}
		};
		const frame = window.requestAnimationFrame(focusSelectedOption);
		const onPointerDown = (event: PointerEvent) => {
			if (micMenuRef.current && !micMenuRef.current.contains(event.target as Node)) {
				setMicMenuOpen(false);
			}
		};
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.isComposing || event.keyCode === 229) return;
			const menu = micListRef.current;
			const options = menu ? [...menu.querySelectorAll<HTMLButtonElement>('button[role="option"]')] : [];
			if (event.key === "Escape") {
				event.preventDefault();
				event.stopPropagation();
				setMicMenuOpen(false);
				setKbdActive(true);
				focusSettingsStop(micTriggerRef.current);
				return;
			}
			if (event.key === "Tab") {
				setMicMenuOpen(false);
				return;
			}
			if (!options.length) return;
			const curIdx = options.indexOf(document.activeElement as HTMLButtonElement);
			if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Home" || event.key === "End") {
				event.preventDefault();
				event.stopPropagation();
				let next = curIdx;
				if (event.key === "Home") next = 0;
				else if (event.key === "End") next = options.length - 1;
				else if (event.key === "ArrowDown") next = curIdx < 0 ? 0 : (curIdx + 1) % options.length;
				else if (event.key === "ArrowUp") next = curIdx <= 0 ? options.length - 1 : curIdx - 1;
				const target = options[next];
				if (target && menu) {
					setMicMenuKbdActive(true);
					setMicFocusedKey(target.dataset.optionKey ?? null);
					scrollRowIntoView(menu, target);
					target.focus({ preventScroll: true });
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
	}, [micMenuOpen]);

	useEffect(() => {
		if (!polishMenuOpen) {
			polishOpenedFromKbdRef.current = false;
			setPolishMenuKbdActive(false);
			setPolishFocusedKey(null);
			return;
		}
		const openedFromKbd = polishOpenedFromKbdRef.current;
		const focusSelectedOption = () => {
			const menu = polishListRef.current;
			if (!menu) return;
			const selected =
				menu.querySelector<HTMLButtonElement>('button[role="option"][aria-selected="true"]') ??
				menu.querySelector<HTMLButtonElement>('button[role="option"]');
			const key = selected?.dataset.optionKey ?? null;
			setPolishFocusedKey(key);
			if (openedFromKbd) {
				setPolishMenuKbdActive(true);
				if (selected) {
					scrollRowIntoView(menu, selected);
					selected.focus({ preventScroll: true });
				}
			}
		};
		const frame = window.requestAnimationFrame(focusSelectedOption);
		const onPointerDown = (event: PointerEvent) => {
			if (polishMenuRef.current && !polishMenuRef.current.contains(event.target as Node)) {
				setPolishMenuOpen(false);
			}
		};
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.isComposing || event.keyCode === 229) return;
			const menu = polishListRef.current;
			const options = menu ? [...menu.querySelectorAll<HTMLButtonElement>('button[role="option"]')] : [];
			if (event.key === "Escape") {
				event.preventDefault();
				event.stopPropagation();
				setPolishMenuOpen(false);
				setKbdActive(true);
				focusSettingsStop(polishTriggerRef.current);
				return;
			}
			if (event.key === "Tab") {
				setPolishMenuOpen(false);
				return;
			}
			if (!options.length) return;
			const curIdx = options.indexOf(document.activeElement as HTMLButtonElement);
			if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Home" || event.key === "End") {
				event.preventDefault();
				event.stopPropagation();
				let next = curIdx;
				if (event.key === "Home") next = 0;
				else if (event.key === "End") next = options.length - 1;
				else if (event.key === "ArrowDown") next = curIdx < 0 ? 0 : (curIdx + 1) % options.length;
				else if (event.key === "ArrowUp") next = curIdx <= 0 ? options.length - 1 : curIdx - 1;
				const target = options[next];
				if (target && menu) {
					setPolishMenuKbdActive(true);
					setPolishFocusedKey(target.dataset.optionKey ?? null);
					scrollRowIntoView(menu, target);
					target.focus({ preventScroll: true });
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
	}, [polishMenuOpen]);

	const runPolishTest = useCallback(
		async (modelPref: VoicePolishModel) => {
			if (polishTestRef.current || controlsDisabled || !aiPolishEnabled) return;
			setPolishMenuOpen(false);
			setMicMenuOpen(false);
			setPolishTesting(true);
			setPolishTestError("");
			const probe = new AbortController();
			polishTestRef.current = probe;
			try {
				const res = await apiJson<VoicePolishTestResponse>("/api/voice/polish/test", {
					method: "POST",
					body: { polishModel: modelPref },
					signal: AbortSignal.any([probe.signal, AbortSignal.timeout(10_000)]),
				});
				if (probe.signal.aborted) return;
				if (res.ok) {
					setPolishTestError("");
					const targetLabel =
						res.providerName && res.modelName
							? `${res.providerName} · ${res.modelName}，`
							: res.modelName
								? `${res.modelName}，`
								: "";
					feedback(`连接成功（${targetLabel}${res.latencyMs} ms）`);
				} else {
					setPolishTestError(res.message || "整理模型连接测试失败，请检查模型提供商配置。");
					void voiceState.refresh();
				}
			} catch {
				if (!probe.signal.aborted) feedback("无法连接本机语音服务，请重试。", "warning");
			} finally {
				if (polishTestRef.current === probe) {
					polishTestRef.current = null;
					setPolishTesting(false);
				}
			}
		},
		[controlsDisabled, aiPolishEnabled, feedback, voiceState.refresh],
	);

	const runPackageAction = useCallback(
		async (path: string, method: "POST" | "DELETE", onDone?: (pkg: VoicePackageStatusDto) => void) => {
			if (pkgBusy) return;
			setPkgBusy(true);
			const genBefore = voicePackageRevision();
			try {
				const res = await apiJson<{ package?: VoicePackageStatusDto }>(path, { method });
				if (res.package) {
					updateVoicePackage(res.package, genBefore);
					onDone?.(res.package);
				}
			} catch (cause) {
				feedback(cause instanceof Error ? cause.message : "语音输入包操作失败", "warning");
			} finally {
				setPkgBusy(false);
			}
		},
		[pkgBusy, feedback],
	);

	if (!voiceState.data) {
		return <SettingsLoadState loading={voiceState.loading} error={voiceState.error} onRetry={voiceState.refresh} />;
	}

	const settings = voiceState.data.settings;
	const pkg = voiceState.data.package;
	const configError = voiceState.data.configError;
	const pkgState = pkg.state;
	const isCustomHotkey = settings.hotkey.trim().toLowerCase() !== "ralt";

	let statusDesc = "未安装 · 约 140 MB";
	let isErrorState = false;
	let progressRatio: number | null = null;
	if (pkgState === "checking") {
		statusDesc = "正在从官方发布源检查语音输入包…";
	} else if (pkgState === "downloading") {
		if (pkg.downloadedBytes && pkg.archiveBytes && pkg.archiveBytes > 0) {
			const ratio = Math.min(1, Math.max(0.02, pkg.downloadedBytes / pkg.archiveBytes));
			progressRatio = ratio;
			statusDesc = `正在下载语音输入包… ${Math.round(ratio * 100)}%（${(pkg.downloadedBytes / 1_048_576).toFixed(1)} / ${(pkg.archiveBytes / 1_048_576).toFixed(1)} MB）`;
		} else {
			progressRatio = 0.18;
			statusDesc = "正在下载语音输入包…";
		}
	} else if (pkgState === "verifying") {
		progressRatio = 1;
		statusDesc = "正在校验签名与文件完整性…";
	} else if (pkgState === "ready") {
		if (pkg.errorKind && pkg.message?.trim()) {
			isErrorState = true;
			statusDesc = pkg.message.trim();
		} else {
			const ver = pkg.installedVersion || "已安装";
			const sizePart = pkg.installedBytes ? ` · ${Math.round(pkg.installedBytes / 1_048_576)} MB` : "";
			const updPart = pkg.updateAvailable
				? pkg.availableVersion
					? ` · 发现新版本 ${pkg.availableVersion}`
					: " · 发现新版本"
				: "";
			statusDesc = `已安装 ${ver}${sizePart}${updPart}`;
		}
	} else if (pkgState === "error") {
		isErrorState = true;
		statusDesc = pkg.message?.trim() || "语音输入包操作失败，请稍后重试。";
	}

	const currentMicId = effectiveWebMicrophoneId(settings);
	const currentMicLabel = !currentMicId
		? "系统默认麦克风"
		: (devices.find((d) => d.id === currentMicId)?.name ?? "已保存的麦克风（未连接）");

	const activeBars = installed && settings.enabled ? Math.min(6, Math.round(meterLevel * 6.5)) : 0;
	const polishModels = voiceState.data.polishModels ?? [];
	const resolvedAutoPolish = voiceState.data.resolvedAutoPolishModel ?? null;
	const polishSetting = settings.polishModel ?? "auto";
	const aiPolish = settings.aiPolish ?? true;
	const autoPolishName = resolvedAutoPolish ? `自动（${resolvedAutoPolish.name}）` : "自动（暂无可用模型）";
	const autoPolishProvider = resolvedAutoPolish?.providerName ?? "";
	const currentPolishParts =
		polishSetting === "auto"
			? { name: autoPolishName, provider: autoPolishProvider }
			: (() => {
					const found = polishModels.find(
						(m) => m.provider === polishSetting.provider && m.modelId === polishSetting.modelId,
					);
					return found
						? { name: found.name, provider: found.providerName }
						: { name: `${polishSetting.modelId}（未配置）`, provider: polishSetting.provider };
				})();
	const currentPolishAria = currentPolishParts.provider
		? `${currentPolishParts.name} · ${currentPolishParts.provider}`
		: currentPolishParts.name;
	const polishModelDisabled = controlsDisabled || !aiPolish;

	return (
		<div
			ref={stackRef}
			className="settings-stack settings-capture settings-voice"
			data-kbd-active={kbdActive && focusedControlId !== null ? "true" : undefined}
		>
			{configError && (
				<div className="settings-capture-alert" role="alert">
					<div className="settings-capture-alert-copy">
						<TriangleAlert size={14} aria-hidden="true" />
						<span>{configError}</span>
					</div>
					<button
						ref={registerControl("voice-reset-corrupt")}
						disabled={busy}
						type="button"
						className="settings-btn-subtle"
						{...controlFocusProps("voice-reset-corrupt")}
						onClick={(event) => {
							syncClickPointerState(event.detail);
							void patchVoice({ reset: true }, "已恢复默认语音配置");
						}}
					>
						恢复默认
					</button>
				</div>
			)}

			<SettingsSection title="离线语音包">
				<div className="settings-flat-list">
					<div className="settings-flat-row settings-voice-pkg-row">
						<div className="settings-row-copy">
							<span className="settings-voice-pkg-title">
								<span className="settings-voice-dot" data-state={pkgState} aria-hidden="true" />
								<span>离线语音输入包</span>
							</span>
							<span className={`settings-description${isErrorState ? " settings-description--warn" : ""}`}>
								{statusDesc}
							</span>
							{progressRatio !== null && (
								<div className="settings-voice-progress" aria-hidden="true">
									<div
										className="settings-voice-progress-fill"
										style={{ width: `${Math.round(progressRatio * 100)}%` }}
									/>
								</div>
							)}
						</div>
						<div className="settings-hotkey-group">
							{(pkgState === "uninstalled" || pkgState === "error") && (
								<button
									ref={registerControl("voice-pkg-primary")}
									type="button"
									className="tier-1-btn-primary settings-voice-primary-btn"
									disabled={pkgBusy}
									{...controlFocusProps("voice-pkg-primary")}
									onClick={(event) => {
										syncClickPointerState(event.detail);
										void runPackageAction("/api/voice/package/install", "POST");
									}}
								>
									{pkgState === "error" ? "重试下载" : "下载语音包"}
								</button>
							)}
							{(pkgState === "checking" || pkgState === "verifying") && (
								<button type="button" className="settings-btn-subtle" disabled>
									{pkgState === "checking" ? "检查中…" : "校验中…"}
								</button>
							)}
							{pkgState === "downloading" && (
								<button
									ref={registerControl("voice-pkg-cancel")}
									type="button"
									className="settings-btn-subtle"
									disabled={pkgBusy}
									{...controlFocusProps("voice-pkg-cancel")}
									onClick={(event) => {
										syncClickPointerState(event.detail);
										void runPackageAction("/api/voice/package/cancel", "POST", (next) => {
											const latest = cachedSetting<VoiceSettingsPayload>("/api/settings/voice")?.package;
											if (
												next.state === "downloading" &&
												latest?.state === "downloading" &&
												latest.operationId === next.operationId
											) {
												feedback("正在取消语音包下载…");
											}
										});
									}}
								>
									取消
								</button>
							)}
							{pkgState === "ready" && (
								<>
									<button
										ref={registerControl("voice-pkg-primary")}
										type="button"
										className={
											pkg.updateAvailable
												? "tier-1-btn-primary settings-voice-primary-btn"
												: "settings-btn-subtle"
										}
										disabled={pkgBusy}
										{...controlFocusProps("voice-pkg-primary")}
										onClick={(event) => {
											syncClickPointerState(event.detail);
											if (pkg.updateAvailable) {
												void runPackageAction("/api/voice/package/install", "POST");
											} else {
												void runPackageAction("/api/voice/package/check", "POST", (next) => {
													if (next.state === "error" || next.errorKind) {
														feedback(next.message || "检查语音包更新失败", "warning");
													} else if (next.updateAvailable) {
														feedback("发现新版语音输入包。");
													} else {
														feedback("当前语音输入包已是最新版本。");
													}
												});
											}
										}}
									>
										{pkg.updateAvailable ? "更新语音包" : "检查更新"}
									</button>
									<button
										ref={registerControl("voice-pkg-remove")}
										type="button"
										className={`settings-btn-subtle${removeArmed ? " settings-voice-remove-armed" : ""}`}
										disabled={pkgBusy}
										{...controlFocusProps("voice-pkg-remove")}
										onClick={(event) => {
											syncClickPointerState(event.detail);
											if (!removeArmed) {
												setRemoveArmed(true);
												return;
											}
											setRemoveArmed(false);
											void runPackageAction("/api/voice/package", "DELETE", () => {
												feedback("已移除离线语音输入包。");
											});
										}}
									>
										{removeArmed ? "确认移除" : "移除"}
									</button>
								</>
							)}
						</div>
					</div>
				</div>
			</SettingsSection>

			<SettingsSection title="使用方式">
				{!installed && (
					<p className="settings-description settings-voice-hint">安装离线语音输入包后即可配置以下选项</p>
				)}
				<div className="settings-flat-list" data-disabled-section={!installed || undefined}>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>启用语音输入</span>
						</div>
						<VoiceSwitch
							label="启用语音输入"
							checked={settings.enabled}
							disabled={!installed || Boolean(configError)}
							busy={busy}
							buttonRef={registerControl("voice-enabled")}
							{...controlFocusProps("voice-enabled")}
							onChange={(next, event) => {
								syncClickPointerState(event.detail);
								void patchVoice({ enabled: next }, "已自动保存");
							}}
						/>
					</div>

					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>麦克风</span>
							{monitorError && (
								<span className="settings-description settings-description--warn">
									<TriangleAlert size={12} aria-hidden="true" />
									<span>{monitorError}</span>
									{currentMicId && (
										<button
											type="button"
											className="settings-inline-action"
											disabled={controlsDisabled}
											onClick={() => {
												void patchVoice({ webMicrophoneId: "" }, "已切换为系统默认麦克风");
											}}
										>
											切回默认
										</button>
									)}
								</span>
							)}
						</div>
						<div className="settings-voice-mic-control">
							<div className="settings-voice-meter" aria-hidden="true">
								{METER_BARS.map((bar, idx) => (
									<span
										key={bar.id}
										className="settings-voice-meter-bar"
										data-active={idx < activeBars || undefined}
										style={{ height: `${bar.height}px` }}
									/>
								))}
							</div>
							<div className="settings-format-dropdown" ref={micMenuRef}>
								<button
									ref={registerControl("voice-mic", (node) => {
										micTriggerRef.current = node;
									})}
									type="button"
									className="settings-format-trigger settings-voice-mic-trigger"
									aria-haspopup="listbox"
									aria-expanded={micMenuOpen}
									aria-label={`麦克风：${currentMicLabel}`}
									disabled={controlsDisabled}
									{...controlFocusProps("voice-mic")}
									onKeyDown={(event) => {
										if (event.altKey && event.key === "ArrowDown" && installed && !micMenuOpen) {
											event.preventDefault();
											micOpenedFromKbdRef.current = true;
											setMicMenuKbdActive(true);
											setMicFocusedKey(currentMicId || "__default__");
											void refreshDevices();
											setMicMenuOpen(true);
										}
									}}
									onClick={(event) => {
										syncClickPointerState(event.detail);
										if (!installed) return;
										setPolishMenuOpen(false);
										const opening = !micMenuOpen;
										if (opening) {
											const fromKbd = event.detail === 0;
											micOpenedFromKbdRef.current = fromKbd;
											setMicMenuKbdActive(fromKbd);
											setMicFocusedKey(fromKbd ? currentMicId || "__default__" : null);
											void refreshDevices();
										}
										setMicMenuOpen(opening);
									}}
								>
									<span className="settings-voice-mic-label">{currentMicLabel}</span>
									<ChevronDown size={12} aria-hidden="true" />
								</button>
								{micMenuPresence.mounted && (
									<div
										className="tier-2-glass settings-format-menu settings-voice-mic-menu"
										role="listbox"
										aria-label="选择麦克风"
										data-state={micMenuPresence.state}
										data-kbd-active={micMenuKbdActive && micFocusedKey !== null ? "true" : undefined}
										ref={(node) => {
											micMenuPresence.surfaceRef(node);
											micListRef.current = node;
										}}
									>
										<button
											ref={(node) => {
												if (node) micOptionRefs.current.set("__default__", node);
												else micOptionRefs.current.delete("__default__");
											}}
											type="button"
											role="option"
											data-option-key="__default__"
											disabled={controlsDisabled || !micMenuOpen}
											className="settings-format-option"
											aria-selected={!currentMicId}
											onFocus={() => setMicFocusedKey("__default__")}
											onClick={() => {
												setMicMenuOpen(false);
												focusSettingsStop(micTriggerRef.current);
												if (currentMicId) {
													void patchVoice({ webMicrophoneId: "" }, "已切换为系统默认麦克风");
												}
											}}
										>
											<span>系统默认麦克风</span>
											<span className="settings-voice-check-slot" aria-hidden="true">
												{!currentMicId && <Check size={13} />}
											</span>
										</button>
										{devices.map((dev) => {
											const selected = currentMicId === dev.id;
											return (
												<button
													key={dev.id}
													ref={(node) => {
														if (node) micOptionRefs.current.set(dev.id, node);
														else micOptionRefs.current.delete(dev.id);
													}}
													type="button"
													role="option"
													data-option-key={dev.id}
													disabled={controlsDisabled || !micMenuOpen}
													className="settings-format-option"
													aria-selected={selected}
													onFocus={() => setMicFocusedKey(dev.id)}
													onClick={() => {
														setMicMenuOpen(false);
														focusSettingsStop(micTriggerRef.current);
														if (!selected) {
															void patchVoice({ webMicrophoneId: dev.id }, `已切换麦克风：${dev.name}`);
														}
													}}
												>
													<span className="settings-voice-mic-label">{dev.name}</span>
													<span className="settings-voice-check-slot" aria-hidden="true">
														{selected && <Check size={13} />}
													</span>
												</button>
											);
										})}
										<KbdFocusOverlay
											containerRef={micListRef}
											itemRefs={micOptionRefs}
											targetId={micMenuOpen && micMenuKbdActive ? micFocusedKey : null}
											style={kbdStyle}
										/>
									</div>
								)}
							</div>
						</div>
					</div>

					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>触发快捷键</span>
						</div>
						<div className="settings-hotkey-control">
							<button
								ref={registerControl("voice-hotkey", (node) => {
									hotkeyTriggerRef.current = node;
								})}
								type="button"
								className={`settings-hotkey-trigger${recordingHotkey ? " is-recording" : ""}`}
								data-recording={recordingHotkey || undefined}
								disabled={controlsDisabled}
								aria-label={recordingHotkey ? "取消快捷键录制" : "设置语音输入快捷键"}
								{...controlFocusProps("voice-hotkey")}
								onClick={(event) => {
									syncClickPointerState(event.detail);
									if (!installed) return;
									setRecordingHotkey((prev) => !prev);
								}}
							>
								{recordingHotkey ? "按下快捷键…（Esc 取消）" : formatVoiceHotkeyLabel(settings.hotkey)}
							</button>
							{isCustomHotkey && (
								<button
									ref={registerControl("voice-hotkey-reset")}
									type="button"
									className="settings-link-btn"
									disabled={controlsDisabled}
									{...controlFocusProps("voice-hotkey-reset")}
									onClick={(event) => {
										syncClickPointerState(event.detail);
										setRecordingHotkey(false);
										void patchVoice({ hotkey: "RAlt" }, "语音快捷键已恢复为右 Alt");
									}}
								>
									恢复默认
								</button>
							)}
						</div>
					</div>

					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>触发方式</span>
						</div>
						<SettingsSegment
							label="语音输入触发方式"
							items={TRIGGER_MODE_ITEMS}
							value={settings.triggerMode}
							disabled={!installed || busy || Boolean(configError)}
							onChange={(next) => {
								void patchVoice({ triggerMode: next }, "已自动保存");
							}}
						/>
					</div>
				</div>
			</SettingsSection>

			<SettingsSection title="AI 文本整理">
				<div className="settings-flat-list" data-disabled-section={!installed || undefined}>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>AI 智能整理</span>
						</div>
						<VoiceSwitch
							label="AI 智能整理"
							checked={aiPolish}
							disabled={!installed || Boolean(configError)}
							busy={busy}
							buttonRef={registerControl("voice-ai-polish")}
							{...controlFocusProps("voice-ai-polish")}
							onChange={(next, event) => {
								syncClickPointerState(event.detail);
								if (!next) {
									setPolishMenuOpen(false);
									resetPolishTest();
								}
								void patchVoice({ aiPolish: next }, "已自动保存");
							}}
						/>
					</div>

					<div
						className="settings-voice-polish-group"
						data-disabled-section={(installed && !aiPolish) || undefined}
					>
						<div className="settings-flat-row">
							<div className="settings-row-copy">
								<span>整理模型</span>
							</div>
							<div className="settings-voice-polish-control">
								<div className="settings-format-dropdown" ref={polishMenuRef}>
									<button
										ref={registerControl("voice-polish-model", (node) => {
											polishTriggerRef.current = node;
										})}
										type="button"
										className="settings-format-trigger settings-voice-polish-trigger"
										aria-haspopup="listbox"
										aria-expanded={polishMenuOpen}
										aria-label={`整理模型：${currentPolishAria}`}
										disabled={polishModelDisabled}
										{...controlFocusProps("voice-polish-model")}
										onKeyDown={(event) => {
											if (
												event.altKey &&
												event.key === "ArrowDown" &&
												!polishModelDisabled &&
												!polishMenuOpen
											) {
												event.preventDefault();
												setMicMenuOpen(false);
												const selectedKey =
													polishSetting === "auto"
														? "auto"
														: `${polishSetting.provider}/${polishSetting.modelId}`;
												polishOpenedFromKbdRef.current = true;
												setPolishMenuKbdActive(true);
												setPolishFocusedKey(selectedKey);
												setPolishMenuOpen(true);
											}
										}}
										onClick={(event) => {
											syncClickPointerState(event.detail);
											if (polishModelDisabled) return;
											setMicMenuOpen(false);
											const opening = !polishMenuOpen;
											if (opening) {
												const fromKbd = event.detail === 0;
												const selectedKey =
													polishSetting === "auto"
														? "auto"
														: `${polishSetting.provider}/${polishSetting.modelId}`;
												polishOpenedFromKbdRef.current = fromKbd;
												setPolishMenuKbdActive(fromKbd);
												setPolishFocusedKey(fromKbd ? selectedKey : null);
											}
											setPolishMenuOpen(opening);
										}}
									>
										<span className="settings-voice-polish-name">{currentPolishParts.name}</span>
										<span className="settings-voice-polish-meta">
											{currentPolishParts.provider && (
												<span className="settings-voice-polish-provider">
													{currentPolishParts.provider}
												</span>
											)}
											<span className="settings-voice-check-slot" aria-hidden="true">
												<ChevronDown size={12} />
											</span>
										</span>
									</button>
									{polishMenuPresence.mounted && (
										<div
											className="tier-2-glass settings-format-menu settings-voice-polish-menu"
											role="listbox"
											aria-label="选择整理模型"
											data-state={polishMenuPresence.state}
											data-kbd-active={polishMenuKbdActive && polishFocusedKey !== null ? "true" : undefined}
											ref={(node) => {
												polishMenuPresence.surfaceRef(node);
												polishListRef.current = node;
											}}
										>
											<button
												ref={(node) => {
													if (node) polishOptionRefs.current.set("auto", node);
													else polishOptionRefs.current.delete("auto");
												}}
												type="button"
												role="option"
												data-option-key="auto"
												disabled={polishModelDisabled || !polishMenuOpen}
												className="settings-format-option settings-voice-polish-option"
												aria-selected={polishSetting === "auto"}
												onFocus={() => setPolishFocusedKey("auto")}
												onClick={() => {
													setPolishMenuOpen(false);
													focusSettingsStop(polishTriggerRef.current);
													if (polishSetting !== "auto") {
														resetPolishTest();
														void patchVoice({ polishModel: "auto" }, "已自动保存");
													}
												}}
											>
												<span className="settings-voice-polish-name">{autoPolishName}</span>
												<span className="settings-voice-polish-meta">
													{autoPolishProvider && (
														<span className="settings-voice-polish-provider">{autoPolishProvider}</span>
													)}
													<span className="settings-voice-check-slot" aria-hidden="true">
														{polishSetting === "auto" && <Check size={13} />}
													</span>
												</span>
											</button>
											{polishModels.length === 0 ? (
												<div className="settings-description" style={{ padding: "6px 7px" }}>
													暂未配置可用模型提供商
												</div>
											) : (
												<>
													<div className="settings-voice-menu-divider" aria-hidden="true" />
													{polishModels.map((opt) => {
														const optKey = `${opt.provider}/${opt.modelId}`;
														const selected =
															polishSetting !== "auto" &&
															polishSetting.provider === opt.provider &&
															polishSetting.modelId === opt.modelId;
														return (
															<button
																key={optKey}
																ref={(node) => {
																	if (node) polishOptionRefs.current.set(optKey, node);
																	else polishOptionRefs.current.delete(optKey);
																}}
																type="button"
																role="option"
																data-option-key={optKey}
																disabled={polishModelDisabled || !polishMenuOpen}
																className="settings-format-option settings-voice-polish-option"
																aria-selected={selected}
																onFocus={() => setPolishFocusedKey(optKey)}
																onClick={() => {
																	setPolishMenuOpen(false);
																	focusSettingsStop(polishTriggerRef.current);
																	if (!selected) {
																		resetPolishTest();
																		void patchVoice(
																			{
																				polishModel: {
																					provider: opt.provider,
																					modelId: opt.modelId,
																				},
																			},
																			"已自动保存",
																		);
																	}
																}}
															>
																<span className="settings-voice-polish-name">{opt.name}</span>
																<span className="settings-voice-polish-meta">
																	<span className="settings-voice-polish-provider">
																		{opt.providerName}
																	</span>
																	<span className="settings-voice-check-slot" aria-hidden="true">
																		{selected && <Check size={13} />}
																	</span>
																</span>
															</button>
														);
													})}
												</>
											)}
											<KbdFocusOverlay
												containerRef={polishListRef}
												itemRefs={polishOptionRefs}
												targetId={polishMenuOpen && polishMenuKbdActive ? polishFocusedKey : null}
												style={kbdStyle}
											/>
										</div>
									)}
								</div>
								<button
									ref={registerControl("voice-polish-test")}
									type="button"
									className="settings-btn-subtle settings-voice-test-btn"
									disabled={polishModelDisabled || polishTesting}
									{...controlFocusProps("voice-polish-test")}
									onClick={(event) => {
										syncClickPointerState(event.detail);
										void runPolishTest(polishSetting);
									}}
								>
									{polishTesting ? "测试中…" : "测试连接"}
								</button>
							</div>
						</div>
						{polishTestError && <output className="settings-voice-inline-error">{polishTestError}</output>}
					</div>
				</div>
			</SettingsSection>

			<KbdFocusOverlay
				containerRef={stackRef}
				itemRefs={controlRefs}
				targetId={kbdActive && !micMenuOpen && !polishMenuOpen ? focusedControlId : null}
				style={kbdStyle}
				railPlacement="outside"
			/>
		</div>
	);
}
