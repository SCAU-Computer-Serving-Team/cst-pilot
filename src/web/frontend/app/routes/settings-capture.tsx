import { Check, ChevronDown, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import { SettingsLoadState, useSettingsFeedback } from "../settings/settings-frame";
import { cacheSetting } from "../settings/settings-resource-cache";
import { SettingsSegment } from "../settings/settings-segment";
import { useSettingsResource } from "../settings/use-settings-resource";
import { usePresenceExit } from "../shell/use-presence-exit";

type CaptureCompressionPreset = "low" | "medium" | "high" | "lossless";
type CaptureImageFormat = "png" | "webp" | "jpeg";
type QuickCaptureScope = "cursorMonitor" | "foregroundWindow";

type CaptureSettingsPayload = {
	settings: {
		enabled: boolean;
		regionHotkey: string;
		quickHotkey: string;
		quickScope: QuickCaptureScope;
		includeCursor: boolean;
		quickNotify: boolean;
		hideWindowOnButton: boolean;
		compression: {
			preset: CaptureCompressionPreset;
			format: CaptureImageFormat;
			maxEdgePx: number;
		};
		exportCompressEnabled: boolean;
	};
	hotkeyStatus?: {
		enabled?: boolean;
		available?: boolean;
		elevated?: boolean;
		regionRegistered?: boolean;
		regionConflict?: string | null;
		quickRegistered?: boolean;
		quickConflict?: string | null;
		unavailableReason?: string | null;
	};
	configError?: string;
};

const QUICK_SCOPE_ITEMS = [
	{ id: "cursorMonitor", label: "光标所在屏" },
	{ id: "foregroundWindow", label: "前台窗口" },
] as const;

const IMAGE_QUALITY_ITEMS = [
	{ id: "low", label: "低" },
	{ id: "medium", label: "中" },
	{ id: "high", label: "高" },
	{ id: "lossless", label: "无损" },
] as const;

const MAX_EDGE_ITEMS = [
	{ id: "2560", label: "2K (2560)" },
	{ id: "1920", label: "1920 px" },
	{ id: "1280", label: "1280 px" },
] as const;

const FORMAT_OPTIONS: readonly CaptureImageFormat[] = ["png", "webp", "jpeg"];
const FORMAT_LABELS: Record<CaptureImageFormat, string> = {
	png: "PNG",
	webp: "WebP",
	jpeg: "JPEG",
};

function formatHotkeyLabel(spec: string): string {
	if (spec === "LCtrl+RCtrl") return "左 Ctrl + 右 Ctrl";
	return spec.replaceAll("+", " + ");
}

function keyEventToCaptureHotkeySpec(event: KeyboardEvent): string | null {
	if (event.key === "Escape") return null;
	if (["Control", "Shift", "Alt", "Meta", "CapsLock"].includes(event.key)) return null;
	const parts: string[] = [];
	if (event.ctrlKey) parts.push("Ctrl");
	if (event.altKey) parts.push("Alt");
	if (event.shiftKey) parts.push("Shift");
	const raw = event.key.length === 1 ? event.key.toUpperCase() : event.key;
	if (/^F([1-9]|1[0-9]|2[0-4])$/i.test(raw)) {
		parts.push(raw.toUpperCase());
		return parts.join("+");
	}
	if (raw === "PrintScreen") {
		parts.push("PrtSc");
		return parts.join("+");
	}
	if (raw === "Pause" || raw === "ScrollLock") {
		parts.push(raw);
		return parts.join("+");
	}
	if (/^[A-Z0-9]$/.test(raw) && parts.length > 0) {
		parts.push(raw);
		return parts.join("+");
	}
	return null;
}

function SettingsSwitch({
	label,
	checked,
	disabled,
	onChange,
}: {
	label: string;
	checked: boolean;
	disabled?: boolean;
	onChange: (next: boolean) => void;
}) {
	return (
		<button
			type="button"
			role="switch"
			aria-label={label}
			aria-checked={checked}
			disabled={disabled}
			className="settings-switch"
			onClick={() => onChange(!checked)}
		>
			<span className="settings-switch-thumb" aria-hidden="true" />
		</button>
	);
}

export default function CaptureSettings() {
	const captureState = useSettingsResource<CaptureSettingsPayload>("/api/settings/capture");
	const feedback = useSettingsFeedback();
	const [busy, setBusy] = useState(false);
	const [recordingHotkey, setRecordingHotkey] = useState<"regionHotkey" | "quickHotkey" | null>(null);
	const [formatMenuOpen, setFormatMenuOpen] = useState(false);
	const formatMenuPresence = usePresenceExit(formatMenuOpen ? true : null, 150);
	const formatMenuRef = useRef<HTMLDivElement>(null);
	const formatTriggerRef = useRef<HTMLButtonElement>(null);
	const formatOptionRefs = useRef<Array<HTMLButtonElement | null>>([]);

	const currentPreset: CaptureCompressionPreset = captureState.data?.settings?.compression?.preset ?? "medium";
	const showLossyOptions = currentPreset !== "lossless";
	const [lossyAnimating, setLossyAnimating] = useState(false);
	const prevShowLossyRef = useRef(showLossyOptions);
	useEffect(() => {
		if (prevShowLossyRef.current !== showLossyOptions) {
			prevShowLossyRef.current = showLossyOptions;
			setLossyAnimating(true);
			if (!showLossyOptions) setFormatMenuOpen(false);
		}
	}, [showLossyOptions]);

	const patchCapture = useCallback(
		async (patch: Record<string, unknown>, customMessage?: string) => {
			if (busy) return;
			setBusy(true);
			try {
				const saved = await apiJson<CaptureSettingsPayload>("/api/settings/capture", {
					method: "PATCH",
					body: patch,
				});
				cacheSetting("/api/settings/capture", saved);
				feedback(customMessage);
			} catch (cause) {
				feedback(cause instanceof Error ? cause.message : "保存截图与图像压缩设置失败", "warning");
			} finally {
				setBusy(false);
			}
		},
		[busy, feedback],
	);

	useEffect(() => {
		if (!recordingHotkey) return;
		const onKeyDown = (event: KeyboardEvent) => {
			event.preventDefault();
			event.stopPropagation();
			if (event.key === "Escape") {
				setRecordingHotkey(null);
				return;
			}
			const spec = keyEventToCaptureHotkeySpec(event);
			if (!spec) return;
			const targetField = recordingHotkey;
			setRecordingHotkey(null);
			void patchCapture({ [targetField]: spec }, `快捷键已更新为 ${formatHotkeyLabel(spec)}`);
		};
		window.addEventListener("keydown", onKeyDown, true);
		return () => window.removeEventListener("keydown", onKeyDown, true);
	}, [recordingHotkey, patchCapture]);

	useEffect(() => {
		if (!formatMenuOpen) return;
		const activeFormat: CaptureImageFormat = captureState.data?.settings?.compression?.format ?? "png";
		const selectedIdx = Math.max(0, FORMAT_OPTIONS.indexOf(activeFormat));
		const frame = requestAnimationFrame(() => {
			formatOptionRefs.current[selectedIdx]?.focus();
		});
		const onPointerDown = (event: PointerEvent) => {
			if (formatMenuRef.current && !formatMenuRef.current.contains(event.target as Node)) {
				setFormatMenuOpen(false);
			}
		};
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.key === "Escape") {
				event.preventDefault();
				event.stopPropagation();
				setFormatMenuOpen(false);
				formatTriggerRef.current?.focus();
			}
		};
		window.addEventListener("pointerdown", onPointerDown, true);
		window.addEventListener("keydown", onKeyDown, true);
		return () => {
			cancelAnimationFrame(frame);
			window.removeEventListener("pointerdown", onPointerDown, true);
			window.removeEventListener("keydown", onKeyDown, true);
		};
	}, [formatMenuOpen, captureState.data?.settings?.compression?.format]);

	if (!captureState.data) {
		return (
			<SettingsLoadState loading={captureState.loading} error={captureState.error} onRetry={captureState.refresh} />
		);
	}

	const cap = captureState.data.settings;
	const hotkeyStatus = captureState.data.hotkeyStatus;
	const configError = captureState.data.configError;
	const comp = cap.compression;
	const preset = currentPreset;
	const format: CaptureImageFormat = comp?.format ?? "png";
	const captureDisabled = Boolean(configError);
	const regionConflict = hotkeyStatus?.regionConflict;
	const quickConflict = hotkeyStatus?.quickConflict;
	const unelevated = hotkeyStatus?.elevated === false;

	return (
		<div className="settings-stack">
			{configError && (
				<div className="settings-capture-alert" role="alert">
					<div className="settings-capture-alert-copy">
						<TriangleAlert size={14} aria-hidden="true" />
						<span>{configError}</span>
					</div>
					<button
						type="button"
						className="settings-btn-subtle"
						disabled={busy}
						onClick={() => void patchCapture({ reset: true }, "已恢复默认截图与图像压缩配置")}
					>
						恢复默认配置
					</button>
				</div>
			)}

			{unelevated && (
				<output className="settings-capture-alert settings-capture-alert--info">
					<div className="settings-capture-alert-copy">
						<TriangleAlert size={14} aria-hidden="true" />
						<span>当前处于普通权限模式，无法直接捕获管理员权限窗口（如任务管理器、设备管理器）。</span>
					</div>
				</output>
			)}

			<section className="settings-section" aria-label="截图与热键">
				<header>
					<div className="settings-section-title-row">
						<h3>截图与热键</h3>
					</div>
				</header>
				<div className="settings-flat-list">
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>全局截图热键</span>
							<span className="settings-description">软件启动时注册全局热键，随时呼出截图</span>
						</div>
						<SettingsSwitch
							label="全局截图热键"
							checked={cap.enabled}
							disabled={captureDisabled || busy || captureState.loading}
							onChange={(next) => void patchCapture({ enabled: next })}
						/>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>框选截图</span>
							{regionConflict ? (
								<span className="settings-description settings-description--warn">
									<TriangleAlert size={12} aria-hidden="true" />
									{regionConflict}
								</span>
							) : null}
						</div>
						<div className="settings-hotkey-control">
							<button
								type="button"
								className={`settings-hotkey-trigger${recordingHotkey === "regionHotkey" ? " is-recording" : ""}`}
								disabled={captureDisabled || busy || captureState.loading}
								onClick={() => setRecordingHotkey((cur) => (cur === "regionHotkey" ? null : "regionHotkey"))}
							>
								{recordingHotkey === "regionHotkey"
									? "按下组合键…（Esc 取消）"
									: formatHotkeyLabel(cap.regionHotkey || "F1")}
							</button>
							{cap.regionHotkey && cap.regionHotkey !== "F1" && (
								<button
									type="button"
									className="settings-link-btn"
									disabled={captureDisabled || busy}
									onClick={() => void patchCapture({ regionHotkey: "F1" }, "已恢复默认热键 F1")}
								>
									恢复默认
								</button>
							)}
						</div>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>快速截屏并采集环境</span>
							{quickConflict ? (
								<span className="settings-description settings-description--warn">
									<TriangleAlert size={12} aria-hidden="true" />
									{quickConflict}
								</span>
							) : (
								<span className="settings-description">
									静默截取当前屏幕并采集窗口与无障碍文本，自动粘贴到当前会话
								</span>
							)}
						</div>
						<div className="settings-hotkey-control">
							<button
								type="button"
								className={`settings-hotkey-trigger${recordingHotkey === "quickHotkey" ? " is-recording" : ""}`}
								disabled={captureDisabled || busy || captureState.loading}
								onClick={() => setRecordingHotkey((cur) => (cur === "quickHotkey" ? null : "quickHotkey"))}
							>
								{recordingHotkey === "quickHotkey"
									? "按下组合键…（Esc 取消）"
									: formatHotkeyLabel(cap.quickHotkey || "LCtrl+RCtrl")}
							</button>
							{cap.quickHotkey && cap.quickHotkey !== "LCtrl+RCtrl" && (
								<button
									type="button"
									className="settings-link-btn"
									disabled={captureDisabled || busy}
									onClick={() => void patchCapture({ quickHotkey: "LCtrl+RCtrl" }, "已恢复默认快截热键")}
								>
									恢复默认
								</button>
							)}
						</div>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>快速截图范围</span>
						</div>
						<SettingsSegment
							label="快速截图范围"
							value={cap.quickScope ?? "cursorMonitor"}
							items={QUICK_SCOPE_ITEMS}
							recessed
							busy={busy || captureState.loading}
							disabled={captureDisabled}
							onChange={(val) => void patchCapture({ quickScope: val })}
						/>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>快速截图系统通知</span>
							<span className="settings-description">双 Ctrl 截图成功后弹出 Windows 通知，点击可切回应用</span>
						</div>
						<SettingsSwitch
							label="快速截图系统通知"
							checked={cap.quickNotify ?? true}
							disabled={captureDisabled || busy || captureState.loading}
							onChange={(next) => void patchCapture({ quickNotify: next })}
						/>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>截图包含鼠标指针</span>
						</div>
						<SettingsSwitch
							label="截图包含鼠标指针"
							checked={cap.includeCursor ?? false}
							disabled={captureDisabled || busy || captureState.loading}
							onChange={(next) => void patchCapture({ includeCursor: next })}
						/>
					</div>
					{captureState.error && (
						<p className="settings-load-error" role="alert">
							{captureState.error}
						</p>
					)}
				</div>
			</section>

			<section className="settings-section" aria-label="图像压缩">
				<header>
					<div className="settings-section-title-row">
						<h3>图像压缩</h3>
					</div>
				</header>
				<div className="settings-flat-list">
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>图像质量</span>
						</div>
						<SettingsSegment
							label="图像质量"
							value={preset}
							items={IMAGE_QUALITY_ITEMS}
							recessed
							busy={busy || captureState.loading}
							disabled={captureDisabled}
							onChange={(val) => {
								const nextPreset = val as CaptureCompressionPreset;
								if (nextPreset === "lossless") setFormatMenuOpen(false);
								void patchCapture({ compression: { preset: nextPreset } });
							}}
						/>
					</div>
					<div
						className="settings-capture-lossy-collapse"
						data-open={showLossyOptions ? "true" : "false"}
						data-animating={lossyAnimating ? "true" : undefined}
						inert={!showLossyOptions || undefined}
						aria-hidden={!showLossyOptions || undefined}
						onTransitionEnd={(event) => {
							if (event.target === event.currentTarget && event.propertyName === "grid-template-rows") {
								setLossyAnimating(false);
							}
						}}
					>
						<div className="settings-capture-lossy-inner">
							<div className="settings-flat-row">
								<div className="settings-row-copy">
									<span>图片格式</span>
								</div>
								<div className="settings-format-dropdown" ref={formatMenuRef}>
									<button
										ref={formatTriggerRef}
										type="button"
										className="settings-format-trigger"
										aria-haspopup="listbox"
										aria-expanded={formatMenuOpen}
										aria-label={`图片格式：${FORMAT_LABELS[format]}`}
										disabled={!showLossyOptions || captureDisabled || busy || captureState.loading}
										onClick={() => setFormatMenuOpen((v) => !v)}
										onKeyDown={(event) => {
											if (!formatMenuOpen && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
												event.preventDefault();
												setFormatMenuOpen(true);
											}
										}}
									>
										<span>{FORMAT_LABELS[format]}</span>
										<ChevronDown size={13} aria-hidden="true" />
									</button>
									{formatMenuPresence.mounted && (
										<div
											ref={formatMenuPresence.surfaceRef}
											className="settings-format-menu"
											data-state={formatMenuPresence.state}
											inert={formatMenuPresence.exiting || undefined}
											aria-hidden={formatMenuPresence.exiting || undefined}
											role="listbox"
											aria-label="选择图片格式"
											onKeyDown={(event) => {
												const activeEl = document.activeElement as HTMLButtonElement | null;
												const curIdx = Math.max(0, formatOptionRefs.current.indexOf(activeEl));
												if (event.key === "ArrowDown") {
													event.preventDefault();
													const next = (curIdx + 1) % FORMAT_OPTIONS.length;
													formatOptionRefs.current[next]?.focus();
												} else if (event.key === "ArrowUp") {
													event.preventDefault();
													const prev = (curIdx - 1 + FORMAT_OPTIONS.length) % FORMAT_OPTIONS.length;
													formatOptionRefs.current[prev]?.focus();
												} else if (event.key === "Home") {
													event.preventDefault();
													formatOptionRefs.current[0]?.focus();
												} else if (event.key === "End") {
													event.preventDefault();
													formatOptionRefs.current[FORMAT_OPTIONS.length - 1]?.focus();
												} else if (event.key === "Tab") {
													setFormatMenuOpen(false);
												}
											}}
										>
											{FORMAT_OPTIONS.map((fmt, idx) => {
												const selected = format === fmt;
												return (
													<button
														key={fmt}
														ref={(node) => {
															formatOptionRefs.current[idx] = node;
														}}
														type="button"
														role="option"
														aria-selected={selected}
														className="settings-format-option"
														onClick={() => {
															setFormatMenuOpen(false);
															formatTriggerRef.current?.focus();
															if (!selected) {
																void patchCapture({ compression: { format: fmt } });
															}
														}}
													>
														<span>{FORMAT_LABELS[fmt]}</span>
														{selected ? <Check size={13} aria-hidden="true" /> : null}
													</button>
												);
											})}
										</div>
									)}
								</div>
							</div>
							<div className="settings-flat-row">
								<div className="settings-row-copy">
									<span>最大边长</span>
								</div>
								<SettingsSegment
									label="最大边长"
									value={String(comp?.maxEdgePx ?? 2560)}
									items={MAX_EDGE_ITEMS}
									recessed
									busy={busy || captureState.loading}
									disabled={!showLossyOptions || captureDisabled}
									onChange={(val) => void patchCapture({ compression: { maxEdgePx: Number(val) } })}
								/>
							</div>
						</div>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>会话导出同步压缩</span>
							<span className="settings-description">开启后，导出会话图片默认采用此处图像质量</span>
						</div>
						<SettingsSwitch
							label="会话导出同步压缩"
							checked={cap.exportCompressEnabled ?? true}
							disabled={captureDisabled || busy || captureState.loading}
							onChange={(next) => void patchCapture({ exportCompressEnabled: next })}
						/>
					</div>
				</div>
			</section>
		</div>
	);
}
