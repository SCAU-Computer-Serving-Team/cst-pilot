import { TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { apiJson } from "../data/api";
import { focusSettingsStop, SettingsSection, useSettingsFeedback } from "../settings/settings-frame";
import { cacheSetting } from "../settings/settings-resource-cache";
import { useSettingsResource } from "../settings/use-settings-resource";

type CaptureShortcutsPayload = {
	settings: {
		enabled: boolean;
		regionHotkey: string;
		quickHotkey: string;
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

const staticShortcutGroups = [
	{
		title: "全局与窗口",
		items: [
			{ command: "打开命令面板与常见导航操作", keys: "Ctrl + P" },
			{ command: "快速打开指定会话与近期导出", keys: "Ctrl + O" },
			{ command: "新建对话（浏览器环境避让 Ctrl + N）", keys: "Alt + N" },
			{ command: "展开或收起左侧会话导航栏", keys: "Ctrl + B" },
			{ command: "打开设置页面", keys: "Ctrl + ," },
			{ command: "聚焦当前页面或弹窗的输入框", keys: "Ctrl + J" },
		],
	},
	{
		title: "对话与输入",
		items: [
			{ command: "发送当前消息（中文输入法候选态下仅选词）", keys: "Enter" },
			{ command: "在聊天输入框中换行", keys: "Shift + Enter" },
			{ command: "打开模型与思考强度选择器", keys: "Alt + M" },
			{ command: "唤出斜杠命令与诊断技能补全面板", keys: "行首 /" },
			{ command: "检索当前会话工作目录文件并附加引用", keys: "@" },
			{ command: "补全打开时接受候选项；补全关闭时移出输入焦点", keys: "Tab" },
			{ command: "方向键浏览列表与按钮；输入框首末行跳至起止", keys: "↑ ↓ ← →" },
			{ command: "逐级关闭浮层与补全、停止当前生成或退出输入态", keys: "Esc" },
		],
	},
	{
		title: "列表与排序",
		items: [{ command: "上下移动已启用模型或排队消息顺序", keys: "Alt + ↑ / ↓" }],
	},
] as const;

function formatHotkeyLabel(spec: string): string {
	if (spec === "LCtrl+RCtrl") return "左 Ctrl + 右 Ctrl";
	return spec.replaceAll("+", " + ");
}

function keyEventToHotkeySpec(event: KeyboardEvent): string | null {
	if (event.key === "Escape") return null;
	if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return null;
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

export default function ShortcutSettings() {
	const captureState = useSettingsResource<CaptureShortcutsPayload>("/api/settings/capture");
	const feedback = useSettingsFeedback();
	const [recordingField, setRecordingField] = useState<"regionHotkey" | "quickHotkey" | null>(null);
	const [busy, setBusy] = useState(false);

	const saveHotkeyPatch = useCallback(
		async (patch: Record<string, unknown>, message: string) => {
			setBusy(true);
			try {
				const updated = await apiJson<CaptureShortcutsPayload>("/api/settings/capture", {
					method: "PATCH",
					idempotencyKey: crypto.randomUUID(),
					body: patch,
				});
				cacheSetting("/api/settings/capture", updated);
				feedback(message);
			} catch (cause) {
				feedback(cause instanceof Error ? cause.message : "快捷键保存失败", "warning");
			} finally {
				setBusy(false);
			}
		},
		[feedback],
	);

	useEffect(() => {
		if (!recordingField) return;
		const onKeyDown = (event: KeyboardEvent) => {
			event.preventDefault();
			event.stopPropagation();
			if (event.key === "Escape") {
				setRecordingField(null);
				return;
			}
			const spec = keyEventToHotkeySpec(event);
			if (!spec) return;
			const targetField = recordingField;
			setRecordingField(null);
			void saveHotkeyPatch({ [targetField]: spec }, `已更新快捷键为 ${formatHotkeyLabel(spec)}`);
		};
		window.addEventListener("keydown", onKeyDown, true);
		return () => window.removeEventListener("keydown", onKeyDown, true);
	}, [recordingField, saveHotkeyPatch]);

	const regionBtnRef = useRef<HTMLButtonElement>(null);
	const quickBtnRef = useRef<HTMLButtonElement>(null);
	const cap = captureState.data?.settings;
	const status = captureState.data?.hotkeyStatus;
	const regionKey = cap?.regionHotkey ?? "F1";
	const quickKey = cap?.quickHotkey ?? "LCtrl+RCtrl";

	return (
		<section
			className="settings-shortcuts-pane"
			aria-label="快捷键列表"
			ref={(node) => {
				if (node) node.tabIndex = -1;
			}}
		>
			<SettingsSection title="全局截图">
				<div className="settings-flat-list settings-shortcuts">
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>全局框选截图与轻量标注（复制至剪贴板）</span>
							{status?.regionConflict && (
								<span className="settings-description" data-warning="true">
									<TriangleAlert size={12} aria-hidden="true" />
									<span>热键冲突：{status.regionConflict}</span>
								</span>
							)}
						</div>
						<button
							ref={regionBtnRef}
							type="button"
							className="settings-key-kbd"
							data-recording={recordingField === "regionHotkey" || undefined}
							aria-disabled={busy || !cap || undefined}
							disabled={!cap}
							aria-label="点击录制框选截图热键"
							onClick={() => {
								if (!busy && cap) setRecordingField(recordingField === "regionHotkey" ? null : "regionHotkey");
							}}
						>
							{recordingField === "regionHotkey" ? "请按键（Esc 取消）" : formatHotkeyLabel(regionKey)}
						</button>
					</div>
					<div className="settings-flat-row">
						<div className="settings-row-copy">
							<span>静默快速截图并收集环境信息</span>
							{status?.quickConflict && (
								<span className="settings-description" data-warning="true">
									<TriangleAlert size={12} aria-hidden="true" />
									<span>热键冲突：{status.quickConflict}</span>
								</span>
							)}
						</div>
						<button
							ref={quickBtnRef}
							type="button"
							className="settings-key-kbd"
							data-recording={recordingField === "quickHotkey" || undefined}
							aria-disabled={busy || !cap || undefined}
							disabled={!cap}
							aria-label="点击录制快速截图热键"
							onClick={() => {
								if (!busy && cap) setRecordingField(recordingField === "quickHotkey" ? null : "quickHotkey");
							}}
						>
							{recordingField === "quickHotkey" ? "请按键（Esc 取消）" : formatHotkeyLabel(quickKey)}
						</button>
					</div>
					{(regionKey !== "F1" || quickKey !== "LCtrl+RCtrl") && (
						<div className="settings-flat-row">
							<span className="settings-description">已自定义全局截图快捷键</span>
							<button
								type="button"
								className="settings-inline-action"
								aria-disabled={busy || undefined}
								onClick={(event) => {
									if (busy) return;
									if (event.detail === 0 && regionBtnRef.current) {
										focusSettingsStop(regionBtnRef.current);
									}
									void saveHotkeyPatch(
										{ regionHotkey: "F1", quickHotkey: "LCtrl+RCtrl" },
										"已恢复默认截图快捷键",
									);
								}}
							>
								恢复默认
							</button>
						</div>
					)}
				</div>
			</SettingsSection>
			{staticShortcutGroups.map((group) => (
				<SettingsSection title={group.title} key={group.title}>
					<div className="settings-flat-list settings-shortcuts">
						{group.items.map((shortcut) => (
							<div className="settings-flat-row" key={shortcut.keys}>
								<span>{shortcut.command}</span>
								<kbd className="settings-key-kbd">{shortcut.keys}</kbd>
							</div>
						))}
					</div>
				</SettingsSection>
			))}
		</section>
	);
}
