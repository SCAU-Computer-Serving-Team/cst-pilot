import { Button } from "@heroui/react";
import {
	Activity,
	AlertTriangle,
	Check,
	FileClock,
	FileCode,
	FileDown,
	FileTerminal,
	FileText,
	Folder,
	FolderOpen,
	GitBranch,
	GitFork,
	HardDrive,
	Image as ImageIcon,
	Layers,
	Mic,
	PencilLine,
	Play,
	Settings2,
	Shield,
	SquareTerminal,
	X,
} from "lucide-react";
import { type KeyboardEvent, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { ModelKeyDialog } from "../auth/model-key-dialog";
import { type CapturedGroupItem, useFloatingCaptures } from "../capture/floating-capture-context";
import { ApiFailure, apiJson, openPwshShell } from "../data/api";
import { validateMessageLength } from "../data/message-text";
import { useCommands } from "../data/web-state";
import { type PreviewQueueItem, QueueImageLightbox } from "../images/image-preview";
import { ConfirmDialog } from "../shell/app-dialogs";
import { ErrorNotice } from "../shell/error-notice";
import { handleContentEditableVerticalArrow } from "../shell/input-shortcuts";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { Notification } from "../shell/notification";
import { hasOpenDismissiblePanel, usePanelDismiss } from "../shell/panel-dismiss";
import { useSmoothWheel } from "../shell/smooth-wheel";
import { usePresenceExit } from "../shell/use-presence-exit";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import {
	extractContextPrefixBefore,
	type PlainEditorSnapshot,
	promotePendingToSettling,
	readPlainEditorSnapshot,
	replacePlainRange,
	unwrapVoiceSpans,
	wrapPendingSpan,
} from "../voice/editor-span";
import { useVoiceInput } from "../voice/use-voice-input";
import type { PendingPolishSpan } from "../voice/voice-fsm";
import { ComposerActions } from "./composer-actions";
import { useComposerDraftEditing, useComposerDraftImages } from "./composer-draft";
import {
	chipCaretSpace,
	editorHtml,
	extractPayload,
	parseEditor,
	readEditorContent,
	replaceTrailingFileQuery,
	shellIntent,
} from "./composer-editor";
import { ContextMeter } from "./context-meter";
import {
	clearDraftKeyImageMeta,
	collectDraftImages,
	type DraftImage,
	type DraftImageMeta,
	getWebCaptureClaimantId,
} from "./draft-images";
import { draftKey as makeDraftKey, readSavedDrafts } from "./drafts";
import { ModelPicker } from "./model-picker";
import { useComposerModel } from "./use-composer-model";
import { type SessionContextUsage, useSessionUsage } from "./use-session-usage";
export type ComposerConfig = {
	provider?: string;
	modelId?: string;
	thinkingLevel?: string;
	messageId: string;
	images: string[];
	imageMetas?: (DraftImageMeta | undefined)[];
	imagePreviews?: DraftImage[];
	serialized: string;
	skill?: string;
};
const FALLBACK_COMMANDS = ["/shell", "/compact", "/context", "/tree", "/export", "/fork"] as const;
const commandLabels: Record<string, string> = {
	"/skill:disk": "分区容量、磁盘健康与目录空间排查",
	"/skill:ls": "浏览指定目录结构与文件属性",
	"/skill:sys": "整机硬件、处理器、内存、显卡与传感器采样",
	"/skill:startup": "开机自启项、计划任务与第三方服务审查",
	"/skill:eventlog": "系统与应用程序关键事件日志检索",
	"/skill:driver": "异常设备、驱动版本与硬件连接排查",
	"/skill:files": "查找文件和检索正文",
	"/skill:web-search": "联网检索错误码与技术资料",
	"/skill:runbook": "生成可审阅的内置 Pwsh 7 修复命令清单",
	"/skill:bitlocker": "BitLocker 卷状态核查、解锁与关闭加密",
	"/skill:codemode": "在只读脚本沙箱内并发排查与汇总结果",
	"/skill:pwsh": "只读内置 Pwsh 7 诊断与网络排障",
	"/shell": "打开内置 Pwsh 7 终端",
	"/compact": "压缩当前会话上下文历史",
	"/context": "查看当前会话的上下文容量与明细",
	"/tree": "打开会话分支树视图",
	"/export": "预览并导出当前会话",
	"/fork": "从当前对话节点派生新会话",
};
const knownCommands = Object.keys(commandLabels);

function slashItemIcon(command: string) {
	const key = command.startsWith("/skill:") ? command.slice("/skill:".length) : command.slice(1);
	switch (key) {
		case "disk":
			return HardDrive;
		case "ls":
			return FolderOpen;
		case "sys":
		case "context":
			return Activity;
		case "startup":
			return Play;
		case "eventlog":
			return FileClock;
		case "driver":
			return Settings2;
		case "pwsh":
			return FileTerminal;
		case "runbook":
			return FileText;
		case "shell":
			return SquareTerminal;
		case "bitlocker":
			return Shield;
		case "tree":
			return GitBranch;
		case "export":
			return FileDown;
		case "fork":
			return GitFork;
		default:
			return Layers;
	}
}

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "ico", "avif"]);
const CODE_EXTS = new Set([
	"rs",
	"ts",
	"tsx",
	"js",
	"jsx",
	"mjs",
	"cjs",
	"py",
	"go",
	"java",
	"kt",
	"c",
	"h",
	"cpp",
	"hpp",
	"cs",
	"ps1",
	"psm1",
	"sh",
	"bash",
	"bat",
	"cmd",
	"json",
	"jsonc",
	"toml",
	"yaml",
	"yml",
	"xml",
	"html",
	"css",
	"scss",
	"sql",
	"glsl",
	"hlsl",
	"wgsl",
	"lua",
	"rb",
	"php",
	"swift",
]);

function filePathIcon(path: string) {
	if (path.endsWith("/") || path.endsWith("\\")) return Folder;
	const dot = path.lastIndexOf(".");
	const ext = dot > 0 ? path.slice(dot + 1).toLowerCase() : "";
	if (IMAGE_EXTS.has(ext)) return ImageIcon;
	if (CODE_EXTS.has(ext)) return FileCode;
	return FileText;
}

function formatFileSuggestion(path: string): { name: string; parentDir: string } {
	const isDir = path.endsWith("/") || path.endsWith("\\");
	if (isDir) {
		const trimmed = path.replace(/[/\\]+$/, "");
		if (!trimmed) return { name: "/", parentDir: "" };
		const sep = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
		return {
			name: `${sep >= 0 ? trimmed.slice(sep + 1) : trimmed}/`,
			parentDir: sep > 0 ? trimmed.slice(0, sep) : "",
		};
	}
	const sep = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
	return {
		name: sep >= 0 ? path.slice(sep + 1) : path,
		parentDir: sep > 0 ? path.slice(0, sep) : "",
	};
}
const COMPOSER_INPUT_MIN_H = 24;
const COMPOSER_INPUT_MAX_H = 192;

export function Composer({
	home = false,
	sessionId,
	running = false,
	busy = false,
	queueActive = false,
	contextUsage,
	summaryTag,
	onSend,
	onStop,
	onCommand,
	onFork,
	onSummary,
	onSubmittingChange,
}: {
	home?: boolean;
	sessionId?: string;
	running?: boolean;
	busy?: boolean;
	queueActive?: boolean;
	contextUsage?: SessionContextUsage | null;
	/** 待填的自定义总结提示词：标记块在输入框内，回车走总结而不是发消息。 */
	summaryTag?: { label: string; onCancel: () => void };
	onSend?: (text: string, config: ComposerConfig) => Promise<void>;
	onStop?: () => Promise<void>;
	onCommand?: (name: "compact", text: string) => Promise<void>;
	onFork?: () => void;
	onSummary?: (instructions: string) => Promise<boolean>;
	onSubmittingChange?: (submitting: boolean) => void;
}) {
	const busyRef = useRef(busy);
	busyRef.current = busy;
	const onSubmittingChangeRef = useRef(onSubmittingChange);
	onSubmittingChangeRef.current = onSubmittingChange;
	useEffect(
		() => () => {
			editorRevision.current++;
			onSubmittingChangeRef.current?.(false);
		},
		[],
	);
	const draftKey = makeDraftKey(sessionId);
	const [text, setText] = useState(() =>
		typeof window !== "undefined" ? (sessionStorage.getItem(draftKey) ?? "") : "",
	);
	const [messageId, setMessageId] = useState(() =>
		typeof window !== "undefined" ? (sessionStorage.getItem(`${draftKey}:id`) ?? crypto.randomUUID()) : "",
	);
	const composerRef = useRef<HTMLElement>(null);
	const { payload: sessionUsage, refresh: refreshUsage } = useSessionUsage(sessionId, !!onSend);
	const [sending, setSending] = useState(false);
	const submitLock = useRef(false);
	const editorRevision = useRef(0);
	const restoring = useRef(false);
	const [savedCount, setSavedCount] = useState(() => {
		try {
			return readSavedDrafts(sessionStorage, draftKey).length;
		} catch {
			return 0;
		}
	});
	const shell = useWorkspaceShell();
	const rawCommands = useCommands(FALLBACK_COMMANDS);
	const commands = useMemo(() => {
		const present = new Set(rawCommands.filter((name) => name in commandLabels));
		present.add("/context");
		present.add("/export");
		return knownCommands.filter((name) => present.has(name));
	}, [rawCommands]);
	const [contextOpenSignal, setContextOpenSignal] = useState(0);
	const [commandIndex, setCommandIndex] = useState(0);
	const [suggestionsVisible, setSuggestionsVisible] = useState(true);
	const [files, setFiles] = useState<{ path: string; dir: string }[]>([]);
	const [fileScope, setFileScope] = useState<string | undefined>();
	const [fileIndex, setFileIndex] = useState(0);
	const [filesVisible, setFilesVisible] = useState(true);
	const [chipCount, setChipCount] = useState(0);
	const kbdStyle = useKeyboardFocusStyle();
	const [compKbdActive, setCompKbdActive] = useState(true);
	const clearCompKbd = useCallback(() => setCompKbdActive(false), []);
	const slashListRef = useRef<HTMLFieldSetElement>(null);
	const slashBodyRef = useRef<HTMLDivElement>(null);
	const slashItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const fileListRef = useRef<HTMLFieldSetElement>(null);
	const fileBodyRef = useRef<HTMLDivElement>(null);
	const fileItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const rawSlashSuggestions =
		chipCount === 0 && suggestionsVisible && /^\/[\w:-]*$/.test(text)
			? commands.filter((item) => item.startsWith(text) && !(summaryTag && item === "/shell"))
			: [];
	const suggestions = [
		...rawSlashSuggestions.filter((item) => item.startsWith("/skill:")),
		...rawSlashSuggestions.filter((item) => !item.startsWith("/skill:")),
	];
	// `@` 文件引用：光标位于行尾的 @query 时列出项目文件。
	const fileMatch = filesVisible ? /(?:^|\s)@([^\s@]*)$/.exec(text) : null;
	const inputSlotRef = useRef<HTMLDivElement>(null);
	const editorRef = useRef<HTMLDivElement>(null);
	const composingRef = useRef(false);
	const liveVoiceNodeRef = useRef<HTMLSpanElement | null>(null);
	const prevVoiceSnapRef = useRef<PlainEditorSnapshot | null>(null);
	const applyingVoiceEditRef = useRef(false);
	const settleTimerRef = useRef<number | null>(null);
	const lastInputHeightRef = useRef(0);
	const lastInputDraftKeyRef = useRef(draftKey);
	const syncInputSlotHeight = useCallback((instant: boolean) => {
		const slotEl = inputSlotRef.current;
		const editorEl = editorRef.current;
		if (!slotEl || !editorEl) return;
		const reduced = typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
		const prevOverflow = editorEl.dataset.overflow === "true";
		let rawH: number;
		if (prevOverflow) {
			const clampedScrollH = Math.ceil(editorEl.scrollHeight);
			if (clampedScrollH > COMPOSER_INPUT_MAX_H) {
				rawH = clampedScrollH;
			} else {
				editorEl.dataset.overflow = "false";
				rawH = Math.ceil(editorEl.scrollHeight);
			}
		} else {
			rawH = Math.ceil(editorEl.scrollHeight);
		}
		const overflow = rawH > COMPOSER_INPUT_MAX_H;
		editorEl.dataset.overflow = String(overflow);
		if (!overflow) editorEl.scrollTop = 0;
		const targetH = Math.min(COMPOSER_INPUT_MAX_H, Math.max(COMPOSER_INPUT_MIN_H, rawH));
		const isFirstMeasure = lastInputHeightRef.current <= 0;
		if (!instant && !isFirstMeasure && Math.abs(lastInputHeightRef.current - targetH) <= 0.5) return;
		lastInputHeightRef.current = targetH;
		if (instant || isFirstMeasure || reduced || document.hidden || !document.hasFocus()) {
			slotEl.dataset.sizing = "instant";
			slotEl.style.setProperty("--composer-input-h", `${targetH}px`);
			void slotEl.offsetHeight;
			slotEl.dataset.sizing = "active";
		} else {
			if (slotEl.dataset.sizing !== "active") slotEl.dataset.sizing = "active";
			slotEl.style.setProperty("--composer-input-h", `${targetH}px`);
		}
	}, []);
	function readEditor(withChips: boolean): string {
		return readEditorContent(editorRef.current, withChips);
	}
	// 编辑器 DOM 是事实源：同步纯文本状态、草稿和空态。
	function syncFromEditor() {
		editorRevision.current++;
		const root = editorRef.current;
		if (!root) return;
		const chips = root.querySelectorAll(".composer-chip").length;
		const plain = readEditor(false);
		if (chips === 0 && !plain && root.innerHTML === "<br>") root.innerHTML = "";
		setChipCount(chips);
		setText(plain);
		setMessageId(crypto.randomUUID());
		setCommandIndex(0);
		setFileIndex(0);
		setSuggestionsVisible(true);
		setFilesVisible(true);
		sessionStorage.setItem(draftKey, readEditor(true));
		syncInputSlotHeight(false);
	}
	useLayoutEffect(() => {
		const switchedDraft = lastInputDraftKeyRef.current !== draftKey;
		if (switchedDraft) {
			lastInputDraftKeyRef.current = draftKey;
			lastInputHeightRef.current = 0;
		}
		void text;
		void chipCount;
		syncInputSlotHeight(switchedDraft);
	}, [draftKey, text, chipCount, syncInputSlotHeight]);
	useEffect(() => {
		const slotEl = inputSlotRef.current;
		if (!slotEl || typeof ResizeObserver === "undefined") return;
		let lastWidth = Math.floor(slotEl.clientWidth);
		const ro = new ResizeObserver(() => {
			const nextWidth = Math.floor(slotEl.clientWidth);
			if (nextWidth === lastWidth) return;
			lastWidth = nextWidth;
			syncInputSlotHeight(true);
		});
		ro.observe(slotEl);
		return () => ro.disconnect();
	}, [syncInputSlotHeight]);
	function caretToEnd() {
		const root = editorRef.current;
		if (!root) return;
		root.focus();
		const range = document.createRange();
		range.selectNodeContents(root);
		range.collapse(false);
		const selection = window.getSelection();
		selection?.removeAllRanges();
		selection?.addRange(range);
	}
	function renderEditor(serialized: string) {
		voice.cancelAll();
		if (settleTimerRef.current !== null) {
			window.clearTimeout(settleTimerRef.current);
			settleTimerRef.current = null;
		}
		prevVoiceSnapRef.current = null;
		composingRef.current = false;
		const root = editorRef.current;
		if (!root) return;
		root.innerHTML = editorHtml(parseEditor(serialized, knownCommands));
		syncFromEditor();
		caretToEnd();
	}
	function removeChip(button: HTMLElement) {
		const chip = button.closest(".composer-chip");
		const parent = chip?.parentNode;
		if (!chip || !parent) return;
		const at = [...parent.childNodes].indexOf(chip);
		const separator = chip.nextSibling;
		if (separator?.nodeType === Node.TEXT_NODE && separator.textContent?.startsWith(chipCaretSpace)) {
			separator.textContent = separator.textContent.slice(chipCaretSpace.length);
		}
		chip.remove();
		const range = document.createRange();
		range.setStart(parent, at);
		range.collapse(true);
		const selection = window.getSelection();
		selection?.removeAllRanges();
		selection?.addRange(range);
		syncFromEditor();
	}
	const fileSuggestions =
		fileMatch && fileScope === sessionId
			? files.filter((file) => file.path.toLowerCase().includes((fileMatch[1] ?? "").toLowerCase())).slice(0, 40)
			: [];
	const filesOpen = !!fileMatch;
	useEffect(() => {
		if (!filesOpen || (files.length && fileScope === sessionId)) return;
		let active = true;
		apiJson<{ files: { path: string; dir: string }[] }>(
			`/api/files${sessionId ? `?sessionId=${encodeURIComponent(sessionId)}` : ""}`,
		)
			.then((data) => {
				if (active) {
					setFiles(data.files);
					setFileScope(sessionId);
				}
			})
			.catch((cause: unknown) => {
				if (active) setError(cause instanceof Error ? cause.message : "文件列表加载失败");
			});
		return () => {
			active = false;
		};
	}, [filesOpen, files.length, fileScope, sessionId]);
	// 视图类命令（/context、/export、/tree、/fork）在补全面板里选中即执行，不折叠成标记，也不等回车。
	function selectCommand(name: string, activate = true) {
		setSuggestionsVisible(false);
		setCommandIndex(0);
		if (name === "/shell" && activate) {
			void submit(true);
			return;
		}
		if (name === "/context" && activate) {
			renderEditor("");
			setContextOpenSignal((value) => value + 1);
			return;
		}
		if ((name === "/export" || name === "/fork" || name === "/tree") && activate) {
			if (!sessionId) {
				renderEditor("");
				setError("请先进入会话，再使用此命令。");
				return;
			}
			renderEditor("");
			if (name === "/tree") navigate(`/s/${sessionId}/tree`);
			else if (name === "/export") navigate(`/s/${sessionId}/export`);
			else onFork?.();
			return;
		}
		renderEditor(`${name} `);
	}
	function selectFile(path: string) {
		renderEditor(replaceTrailingFileQuery(readEditor(true), path));
		setFileIndex(0);
		setFilesVisible(false);
	}
	const [error, setError] = useState("");
	const navigate = useNavigate();

	useEffect(() => {
		composingRef.current = false;
		const stored = sessionStorage.getItem(draftKey) ?? "";
		const root = editorRef.current;
		if (root) {
			root.innerHTML = editorHtml(parseEditor(stored, knownCommands));
			setChipCount(root.querySelectorAll(".composer-chip").length);
		}
		const nextPlain = parseEditor(stored, knownCommands)
			.filter((segment) => segment.kind === "text")
			.map((segment) => (segment.kind === "text" ? segment.text : ""))
			.join("");
		setText(nextPlain);
		setMessageId(sessionStorage.getItem(`${draftKey}:id`) ?? crypto.randomUUID());
	}, [draftKey]);
	useEffect(() => {
		sessionStorage.setItem(`${draftKey}:id`, messageId);
	}, [draftKey, messageId]);
	const {
		images,
		draftImageFlip,
		imagesLoading,
		attaching,
		dragging,
		attachmentBusy,
		imageGeneration,
		imagesRef,
		setImages,
		attach,
		removeImage,
		stripImageEnv,
		dragEnter,
		dragOver,
		dragLeave,
		dropFiles,
		paste,
	} = useComposerDraftImages({ draftKey, sending, submitLock, editorRevision, restoring, setMessageId, setError });
	const [draftPreview, setDraftPreview] = useState<{ index: number; trigger: HTMLButtonElement | null } | null>(null);
	const [captureBusy, setCaptureBusy] = useState(false);
	const [captureNotice, setCaptureNotice] = useState<{
		message: string;
		kind: "success" | "warning";
		revision: number;
	} | null>(null);
	const showCaptureNotice = useCallback((message: string, kind: "success" | "warning" = "success") => {
		setCaptureNotice((prev) => ({ message, kind, revision: (prev?.revision ?? 0) + 1 }));
	}, []);
	const attachRef = useRef(attach);
	attachRef.current = attach;
	const floatingCaptures = useFloatingCaptures();

	const triggerRegionCapture = useCallback(async () => {
		if (captureBusy) return;
		setCaptureBusy(true);
		setError("");
		const theme = document.documentElement.dataset.theme;
		const darkMode = theme === "dark" || (theme === "system" && matchMedia("(prefers-color-scheme: dark)").matches);
		try {
			await apiJson("/api/capture/trigger", {
				method: "POST",
				body: {
					mode: "region",
					hideWindow: false,
					darkMode,
					originTabId: getWebCaptureClaimantId(),
					originDraftKey: draftKey,
				},
			});
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "无法启动框选截图");
		} finally {
			setCaptureBusy(false);
		}
	}, [captureBusy, draftKey]);

	// 注册到应用级持久化截图接收器：待草稿图片加载完毕后注册，避免跨页跳转首帧因 imagesLoading 丢弃暂存图
	useEffect(() => {
		if (!floatingCaptures || shell?.appActive || imagesLoading) return;
		return floatingCaptures.registerComposer({
			draftKey,
			onReceive: async (items: CapturedGroupItem[]) => {
				if (!items.length) return false;
				const attached = await attachRef.current(items);
				if (!attached) return false;
				const hasEnv = items.some((item) => Boolean(item.envContext));
				const msg =
					items.length > 1
						? `已添加 ${items.length} 张暂存截图至输入框`
						: hasEnv
							? items[0]?.trigger === "quick"
								? "已快速截图并附带环境信息，粘贴至当前对话"
								: "已添加截图并附带环境信息"
							: "已添加截图至输入框";
				showCaptureNotice(msg, "success");
				// 仅在主动插入（悬浮窗加号/侧栏拖放）或显式框选请求时交接输入焦点；静默双 Ctrl 保持原前台应用（C07）
				if (items.some((item) => item.focusApp || item.trigger === "manual" || item.trigger === "region")) {
					try {
						window.focus();
						editorRef.current?.focus();
					} catch {
						/* 浏览器不允许后台抢焦点时静默忽略 */
					}
				}
				return true;
			},
		});
	}, [floatingCaptures, draftKey, shell?.appActive, imagesLoading, showCaptureNotice]);

	const draftPreviewQueue = useMemo<PreviewQueueItem[]>(
		() =>
			images.map((image, idx) => ({
				id: image.instanceId,
				src: image.url,
				alt: `待发送图片 ${idx + 1}`,
				envContext: image.envContext,
			})),
		[images],
	);
	const {
		selected,
		thinking,
		missingKey,
		setMissingKey,
		availableThinking,
		choices,
		setModelRevision,
		chooseModel,
		chooseThinking,
		ensureCredentials,
	} = useComposerModel({ sessionId, canSend: !!onSend, refreshUsage, setError });
	const usage = sessionUsage ? sessionUsage.contextUsage : sessionId ? (contextUsage ?? null) : null;
	const cacheHitRate = sessionUsage?.usage?.cacheHitRate ?? null;
	async function submit(shellSelected = false) {
		if (
			voiceBlocksInput ||
			busyRef.current ||
			submitLock.current ||
			sending ||
			attaching ||
			imagesLoading ||
			restoring.current
		)
			return;
		if (voice.phase === "polishing") {
			voice.notifySubmitted();
		}
		// 自定义总结提示词：回车不是发消息，而是带着这段提示词去发起导航与总结。
		if (summaryTag) {
			if (!text.trim() || !onSummary) return;
			const revision = editorRevision.current;
			submitLock.current = true;
			onSubmittingChangeRef.current?.(true);
			setSending(true);
			setError("");
			try {
				if (!(await ensureCredentials())) return;
				if (busyRef.current || editorRevision.current !== revision) return;
				if (!(await onSummary(text.trim()))) return;
				if (editorRevision.current !== revision) return;
				voice.cancelAll();
				renderEditor("");
				setMessageId(crypto.randomUUID());
				sessionStorage.removeItem(draftKey);
				sessionStorage.removeItem(`${draftKey}:id`);
			} catch (cause) {
				setError(cause instanceof Error ? cause.message : "分支总结未开始，请重试");
			} finally {
				submitLock.current = false;
				onSubmittingChangeRef.current?.(false);
				setSending(false);
			}
			return;
		}
		const serialized = readEditor(true);
		if (shellSelected && !/^\/\w*$/u.test(serialized)) return;
		const input = shellSelected ? "/shell" : serialized;
		const intent = shellIntent(input, images.length);
		if (intent === "invalid") {
			setError("`/shell` 不接受参数，请直接输入 `/shell` 打开内置 Pwsh 7 终端。");
			return;
		}
		const { command, body } = extractPayload(input, knownCommands);
		if (!body.trim() && !images.length && !command && running) {
			if (onStop) {
				setSending(true);
				try {
					await onStop();
					setError("");
				} catch (cause) {
					setError(cause instanceof Error ? cause.message : "停止失败");
				} finally {
					setSending(false);
				}
			}
			return;
		}
		if ((!body.trim() && !images.length && !command) || (!onSend && !onCommand)) return;
		if (command === "/context" || command === "/export" || command === "/tree" || command === "/fork") {
			setError("");
			try {
				if (command === "/context") {
					setContextOpenSignal((value) => value + 1);
				} else if (command === "/export") {
					if (!sessionId) throw new Error("请先进入会话，再使用此命令。");
					navigate(`/s/${sessionId}/export`);
				} else if (command === "/tree") {
					if (!sessionId) throw new Error("请先进入会话，再使用此命令。");
					navigate(`/s/${sessionId}/tree`);
				} else {
					if (!sessionId || !onFork) throw new Error("请先进入会话，再使用此命令。");
					onFork();
				}
				// 视图类命令不发送消息且不占用消息提交锁，保留未发送的正文和已选图片附件，仅移除命令前缀。
				const preservedBody = body.trim() ? body : "";
				renderEditor(preservedBody);
				if (preservedBody) sessionStorage.setItem(draftKey, preservedBody);
				else sessionStorage.removeItem(draftKey);
			} catch (cause) {
				setError(cause instanceof Error ? cause.message : "命令执行失败");
			}
			return;
		}
		submitLock.current = true;
		onSubmittingChangeRef.current?.(true);
		const revision = editorRevision.current;
		const submittedImages = [...images];
		setSending(true);
		setError("");
		try {
			if (intent === "open") {
				await openPwshShell();
			} else if (command === "/compact") {
				if (!onCommand) throw new Error("请先进入会话，再使用此命令。");
				if (!(await ensureCredentials())) return;
				if (busyRef.current || editorRevision.current !== revision) return;
				await onCommand("compact", body);
			} else {
				if (!onSend) throw new Error("当前无法提交消息");
				const model = selected?.catalogPresent && selected.credentialReady ? selected : await ensureCredentials();
				if (!model) return;
				if (busyRef.current) return;
				if (editorRevision.current !== revision) return;
				validateMessageLength(body);
				await onSend(body, {
					provider: model.provider,
					modelId: model.id,
					thinkingLevel: thinking,
					messageId,
					images: submittedImages.map((image) => image.hash),
					imageMetas: submittedImages.map((image) =>
						image.envContext || image.captureId
							? { envContext: image.envContext, captureId: image.captureId }
							: undefined,
					),
					imagePreviews: submittedImages,
					serialized,
					skill: command.startsWith("/skill:") ? command.slice(7) : undefined,
				});
			}
			// 等待配置或本地保存期间的新输入归下一条草稿，不能被迟到完成清空。
			if (editorRevision.current !== revision) return;
			voice.cancelAll();
			submittedImages.forEach((image) => {
				URL.revokeObjectURL(image.url);
			});
			imagesRef.current = [];
			setImages([]);
			clearDraftKeyImageMeta(draftKey);
			sessionStorage.removeItem(`${draftKey}:images`);
			void collectDraftImages().catch(() => {});
			renderEditor("");
			setMessageId(crypto.randomUUID());
			sessionStorage.removeItem(draftKey);
			sessionStorage.removeItem(`${draftKey}:id`);
		} catch (cause) {
			if (cause instanceof ApiFailure && cause.code === "credentials_required" && selected)
				setMissingKey({ model: selected, reason: "unsent" });
			else setError(cause instanceof Error ? cause.message : "消息未被接受，请重试");
		} finally {
			submitLock.current = false;
			onSubmittingChangeRef.current?.(false);
			setSending(false);
		}
	}
	const {
		pendingEditId,
		setPendingEditId,
		pendingQueueEdit,
		setPendingQueueEdit,
		replaceDraft,
		performOutgoingEdit,
		performQueueItemEdit,
	} = useComposerDraftEditing({
		draftKey,
		sessionId,
		imagesLoading,
		attaching,
		attachmentBusy,
		imageGeneration,
		imagesRef,
		setImages,
		restoring,
		submitLock,
		editorRevision,
		readEditor,
		renderEditor,
		setSavedCount,
		setError,
	});
	function keyDown(event: KeyboardEvent<HTMLDivElement>) {
		if (event.nativeEvent.isComposing || event.keyCode === 229) return;
		if (voice.phase === "recording" || voice.phase === "flushing") {
			if (event.key === "Enter" || event.key === "Backspace" || event.key === "Delete") {
				event.preventDefault();
			} else if (event.key === "Escape" && voice.phase === "flushing") {
				event.preventDefault();
			}
			return;
		}
		if (event.key === "Enter" && event.target instanceof HTMLElement && event.target.closest(".chip-remove")) return;
		if (fileSuggestions.length && ["ArrowUp", "ArrowDown", "Tab", "Enter", "Escape"].includes(event.key)) {
			if (event.key === "Tab" && (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey)) return;
			if (event.key === "Escape" && !suggestionsDismiss.isTop()) return;
			event.preventDefault();
			if (event.key === "ArrowUp") {
				setCompKbdActive(true);
				setFileIndex((value) => (value - 1 + fileSuggestions.length) % fileSuggestions.length);
			} else if (event.key === "ArrowDown") {
				setCompKbdActive(true);
				setFileIndex((value) => (value + 1) % fileSuggestions.length);
			} else if (event.key === "Escape") setFilesVisible(false);
			else selectFile((fileSuggestions[fileIndex] ?? fileSuggestions[0]).path);
			return;
		}
		if (suggestions.length && ["ArrowUp", "ArrowDown", "Tab", "Enter", "Escape"].includes(event.key)) {
			if (event.key === "Tab" && (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey)) return;
			if (event.key === "Escape" && !suggestionsDismiss.isTop()) return;
			event.preventDefault();
			if (event.key === "ArrowUp") {
				setCompKbdActive(true);
				setCommandIndex((value) => (value - 1 + suggestions.length) % suggestions.length);
			} else if (event.key === "ArrowDown") {
				setCompKbdActive(true);
				setCommandIndex((value) => (value + 1) % suggestions.length);
			} else if (event.key === "Escape") setSuggestionsVisible(false);
			else selectCommand(suggestions[commandIndex] ?? suggestions[0], event.key !== "Tab");
			return;
		}
		if (event.key === "Escape") {
			if (hasOpenDismissiblePanel()) return;
			event.preventDefault();
			if (running) {
				void onStop?.();
			} else {
				editorRef.current?.blur();
			}
			return;
		}
		if (event.key === "Enter" && !event.shiftKey) {
			event.preventDefault();
			void submit();
			return;
		}
		handleContentEditableVerticalArrow(event, editorRef.current, () => editorRevision.current);
	}
	// biome-ignore lint/correctness/useExhaustiveDependencies: 选项索引变化后滚动已渲染的高亮行。
	useEffect(() => {
		composerRef.current?.querySelector<HTMLElement>(".command-active")?.scrollIntoView({ block: "nearest" });
	}, [commandIndex, fileIndex]);
	// 通道切入软件端待机态时，同步收起补全浮层与原生确认/密钥弹窗，但完整保留输入草稿。
	useEffect(() => {
		if (!shell?.appActive) return;
		setSuggestionsVisible(false);
		setFilesVisible(false);
		setMissingKey(null);
		setPendingEditId(null);
		setPendingQueueEdit(null);
	}, [shell?.appActive, setMissingKey, setPendingEditId, setPendingQueueEdit]);
	const suggestionsOpen = suggestions.length > 0 || fileSuggestions.length > 0;
	usePointerMutex(suggestionsOpen && compKbdActive, clearCompKbd);
	useEffect(() => {
		if (suggestionsOpen) setCompKbdActive(true);
	}, [suggestionsOpen]);
	const suggestionsDismiss = usePanelDismiss(
		suggestionsOpen,
		() => {
			setSuggestionsVisible(false);
			setFilesVisible(false);
		},
		composerRef,
	);
	useEffect(() => {
		if (!suggestionsOpen) return;
		const onPointerDown = (event: PointerEvent) => {
			const target = event.target;
			if (!(target instanceof Node)) return;
			if (editorRef.current?.contains(target)) return;
			if (target instanceof Element && target.closest(".command-suggestions")) return;
			setSuggestionsVisible(false);
			setFilesVisible(false);
		};
		window.addEventListener("pointerdown", onPointerDown, true);
		return () => window.removeEventListener("pointerdown", onPointerDown, true);
	}, [suggestionsOpen]);
	const nothingToSend = !text.trim() && !images.length && chipCount === 0;
	// Keep partial transcripts out of the saved draft and the browser's undo history.
	function insertionRange(root: HTMLElement) {
		const selection = window.getSelection();
		const current = selection?.rangeCount ? selection.getRangeAt(0) : null;
		const end = current?.endContainer;
		const target = end instanceof Element ? end : end?.parentElement;
		const range = document.createRange();
		if (
			current &&
			root.contains(current.startContainer) &&
			root.contains(current.endContainer) &&
			!target?.closest(".composer-chip")
		) {
			range.setStart(current.endContainer, current.endOffset);
		} else {
			range.selectNodeContents(root);
			range.collapse(false);
		}
		return range;
	}

	function removeVoicePreview() {
		const root = editorRef.current;
		const node = liveVoiceNodeRef.current;
		liveVoiceNodeRef.current = null;
		if (!node || !root?.contains(node)) return;
		node.remove();
		syncInputSlotHeight(false);
	}

	function updateLiveVoiceText(partial: string) {
		const root = editorRef.current;
		if (!root || composingRef.current) return;
		if (!partial) {
			removeVoicePreview();
			return;
		}
		let node = liveVoiceNodeRef.current;
		if (!node || !root.contains(node)) {
			node = document.createElement("span");
			node.contentEditable = "false";
			node.dataset.voicePreview = "";
			insertionRange(root).insertNode(node);
			liveVoiceNodeRef.current = node;
			const selection = window.getSelection();
			if (document.activeElement === root && selection?.isCollapsed) {
				const range = document.createRange();
				range.setStartAfter(node);
				selection.removeAllRanges();
				selection.addRange(range);
			}
		}
		if (node.textContent === partial) return;
		node.textContent = partial;
		syncInputSlotHeight(false);
		if (root.dataset.overflow === "true") {
			const bottom = node.getBoundingClientRect().bottom - root.getBoundingClientRect().bottom;
			if (bottom > 0) root.scrollTop += bottom;
		}
	}

	function revertLiveVoiceText() {
		removeVoicePreview();
	}

	const clearSettleTimer = useCallback(() => {
		if (settleTimerRef.current !== null) {
			window.clearTimeout(settleTimerRef.current);
			settleTimerRef.current = null;
		}
	}, []);

	const scheduleSettleUnwrap = useCallback(() => {
		clearSettleTimer();
		const reduced =
			typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
		if (reduced) {
			if (editorRef.current) unwrapVoiceSpans(editorRef.current, "data-voice-settling");
			return;
		}
		settleTimerRef.current = window.setTimeout(() => {
			settleTimerRef.current = null;
			if (editorRef.current) unwrapVoiceSpans(editorRef.current, "data-voice-settling");
		}, 220);
	}, [clearSettleTimer]);

	useEffect(() => () => clearSettleTimer(), [clearSettleTimer]);

	const focusEditorForVoiceIfNeeded = useCallback((root: HTMLElement) => {
		const active = document.activeElement;
		if (active === document.body || active?.closest(".composer-voice-btn, .composer-voice-close")) {
			root.focus({ preventScroll: true });
		}
	}, []);

	const voice = useVoiceInput({
		disabled: busy || sending,
		draftKey,
		editor: {
			readSnapshot: () => {
				const root = editorRef.current;
				if (!root) return { text: "", selStart: 0, selEnd: 0, imeComposing: composingRef.current };
				return { ...readPlainEditorSnapshot(root), imeComposing: composingRef.current };
			},
			getContextPrefix: (anchorOffset: number) =>
				editorRef.current ? extractContextPrefixBefore(editorRef.current, anchorOffset) : undefined,
			onStreamUpdate: updateLiveVoiceText,
			onStreamRevert: revertLiveVoiceText,
			onCommitFinalText: (spoken: string, fadeSettle: boolean) => {
				const root = editorRef.current;
				if (!root) return;
				applyingVoiceEditRef.current = true;
				removeVoicePreview();
				const snap = readPlainEditorSnapshot(root);
				const caretAfter = snap.selEnd + spoken.length;
				focusEditorForVoiceIfNeeded(root);
				replacePlainRange(root, snap.selEnd, snap.selEnd, spoken, caretAfter, caretAfter, fadeSettle);
				prevVoiceSnapRef.current = null;
				syncFromEditor();
				applyingVoiceEditRef.current = false;
				if (fadeSettle) scheduleSettleUnwrap();
			},
			onCommitPendingSpan: (spoken: string, span: PendingPolishSpan) => {
				const root = editorRef.current;
				if (!root) return;
				applyingVoiceEditRef.current = true;
				removeVoicePreview();
				const snap = readPlainEditorSnapshot(root);
				const replaceStart = Math.min(span.start, snap.text.length);
				const caretAfter = replaceStart + spoken.length;
				focusEditorForVoiceIfNeeded(root);
				replacePlainRange(root, replaceStart, replaceStart, spoken, caretAfter, caretAfter, false);
				wrapPendingSpan(root, span.start, span.end);
				syncFromEditor();
				prevVoiceSnapRef.current = readPlainEditorSnapshot(root);
				applyingVoiceEditRef.current = false;
			},
			onUpdatePendingSpan: (span: PendingPolishSpan) => {
				const root = editorRef.current;
				if (!root || composingRef.current) return;
				const existing = root.querySelector<HTMLSpanElement>("span[data-voice-pending]");
				if (existing && existing.textContent === span.expectedText) return;
				applyingVoiceEditRef.current = true;
				wrapPendingSpan(root, span.start, span.end);
				prevVoiceSnapRef.current = readPlainEditorSnapshot(root);
				applyingVoiceEditRef.current = false;
			},
			onReplacePendingSpan: (
				start: number,
				end: number,
				replacement: string,
				nextSelStart: number,
				nextSelEnd: number,
				fadeSettle: boolean,
			) => {
				const root = editorRef.current;
				if (!root) return;
				applyingVoiceEditRef.current = true;
				replacePlainRange(root, start, end, replacement, nextSelStart, nextSelEnd, fadeSettle);
				prevVoiceSnapRef.current = null;
				syncFromEditor();
				applyingVoiceEditRef.current = false;
				if (fadeSettle) scheduleSettleUnwrap();
			},
			onSettlePendingSpan: (fadeSettle: boolean) => {
				const root = editorRef.current;
				prevVoiceSnapRef.current = null;
				if (!root) return;
				applyingVoiceEditRef.current = true;
				if (fadeSettle && promotePendingToSettling(root)) {
					scheduleSettleUnwrap();
				} else {
					unwrapVoiceSpans(root, "data-voice-pending");
				}
				applyingVoiceEditRef.current = false;
			},
		},
		onNotice: (message) => showCaptureNotice(message, "success"),
		onError: (message) => setError(message),
	});
	const voiceBlocksInput = voice.phase === "recording" || voice.phase === "flushing";
	const captureVoicePrevSnap = useCallback(() => {
		const root = editorRef.current;
		if (!root || applyingVoiceEditRef.current || voice.phase !== "polishing") return;
		const snap = readPlainEditorSnapshot(root);
		if (!prevVoiceSnapRef.current || prevVoiceSnapRef.current.text === snap.text) {
			prevVoiceSnapRef.current = snap;
		}
	}, [voice.phase]);

	useEffect(() => {
		if (voice.phase !== "polishing") return;
		const onSelectionChange = () => captureVoicePrevSnap();
		document.addEventListener("selectionchange", onSelectionChange);
		return () => document.removeEventListener("selectionchange", onSelectionChange);
	}, [voice.phase, captureVoicePrevSnap]);
	const slashPresence = usePresenceExit(suggestions.length > 0 ? suggestions : null);
	const filePresence = usePresenceExit(fileSuggestions.length > 0 ? fileSuggestions : null);
	const renderedSlashSuggestions = slashPresence.value ?? [];
	const renderedFileSuggestions = filePresence.value ?? [];
	useSmoothWheel(editorRef);
	useSmoothWheel(slashListRef, {
		blurTargetRef: slashBodyRef,
		attachKey: slashPresence.mounted && renderedSlashSuggestions.length > 0,
	});
	useSmoothWheel(fileListRef, {
		blurTargetRef: fileBodyRef,
		attachKey: filePresence.mounted && renderedFileSuggestions.length > 0,
	});

	return (
		<div className={`composer-shell ${home ? "composer-shell--home" : "composer-shell--chat"}`}>
			{missingKey && (
				<ModelKeyDialog model={missingKey.model} reason={missingKey.reason} onClose={() => setMissingKey(null)} />
			)}
			{voice.missingPackOpen && (
				<ConfirmDialog
					title="未安装语音输入包"
					titleIcon={<Mic size={16} aria-hidden="true" />}
					titleTone="warning"
					description="下载离线语音包（约 140 MB）后即可使用语音输入，当前草稿会保留。"
					confirmLabel="前往设置"
					onCancel={() => voice.setMissingPackOpen(false)}
					onConfirm={() => {
						voice.setMissingPackOpen(false);
						void navigate("/settings/voice", { viewTransition: true });
					}}
				/>
			)}
			{pendingEditId && (
				<ConfirmDialog
					title="继续编辑这条消息？"
					description="当前草稿将保留，可通过「恢复保留草稿」取回。"
					confirmLabel="继续编辑"
					onCancel={() => setPendingEditId(null)}
					onConfirm={() => {
						const id = pendingEditId;
						setPendingEditId(null);
						performOutgoingEdit(id);
					}}
				/>
			)}
			{pendingQueueEdit && (
				<ConfirmDialog
					title="继续编辑这条排队消息？"
					description="当前草稿将保留，可通过「恢复保留草稿」取回。"
					confirmLabel="继续编辑"
					onCancel={() => setPendingQueueEdit(null)}
					onConfirm={() => {
						const detail = pendingQueueEdit;
						setPendingQueueEdit(null);
						void performQueueItemEdit(detail);
					}}
				/>
			)}
			{savedCount > 0 && (
				<Button
					variant="ghost"
					className="btn-ghost composer-saved-draft"
					onPress={() => {
						void Promise.resolve()
							.then(() => {
								const saved = readSavedDrafts(sessionStorage, draftKey).at(-1);
								if (saved) return replaceDraft(saved, false);
							})
							.catch((cause: unknown) => setError(cause instanceof Error ? cause.message : "草稿恢复失败"));
					}}
				>
					恢复保留草稿（{savedCount}）
				</Button>
			)}
			{captureNotice && (
				<Notification
					className="chat-toast"
					label={captureNotice.message}
					kind={captureNotice.kind}
					duration={2600}
					lifetimeKey={captureNotice.revision}
					onDismiss={() => setCaptureNotice(null)}
				>
					{captureNotice.kind === "success" ? (
						<Check size={14} aria-hidden="true" />
					) : (
						<AlertTriangle size={14} aria-hidden="true" />
					)}
					<span className="notification-message">{captureNotice.message}</span>
				</Notification>
			)}
			{draftPreview !== null && draftPreviewQueue.length > 0 && (
				<QueueImageLightbox
					queue={draftPreviewQueue}
					initialIndex={Math.min(draftPreview.index, draftPreviewQueue.length - 1)}
					returnFocusTo={draftPreview.trigger}
					fallbackFocusTo={editorRef.current}
					onStripEnvAt={(idx) => {
						if (stripImageEnv(idx)) {
							showCaptureNotice("已移出附带环境文本，降级为普通图片", "success");
						}
					}}
					onDeleteAt={(idx) => removeImage(idx)}
					onClose={() => setDraftPreview(null)}
				/>
			)}
			<section
				ref={composerRef}
				className={`composer ${home ? "composer--home" : "composer--chat"}`}
				aria-label="消息编辑器"
				data-dragging={dragging || undefined}
				data-voice-active={voiceBlocksInput ? "true" : undefined}
				onDragEnter={dragEnter}
				onDragOver={dragOver}
				onDragLeave={dragLeave}
				onDrop={dropFiles}
			>
				{!!images.length && (
					<ul className="composer-attachments" aria-label="待发送图片">
						{images.map((image, index) => {
							return (
								<li
									className="draft-image"
									data-has-env={Boolean(image.envContext) || undefined}
									key={image.instanceId}
									ref={draftImageFlip.register(image.url)}
								>
									<button
										type="button"
										className="draft-image-open"
										aria-label={`查看图片 ${index + 1}`}
										onClick={(event) => {
											const imgEl = event.currentTarget.querySelector("img");
											if (imgEl?.naturalWidth) {
												setDraftPreview({ index, trigger: event.currentTarget });
											}
										}}
									>
										<img src={image.url} alt={`待发送图片 ${index + 1}`} />
										{image.envContext && (
											<span className="image-env-badge" aria-hidden="true">
												<Layers size={12} strokeWidth={2.1} aria-hidden="true" />
												<span>环境</span>
											</span>
										)}
									</button>
									<button
										className="draft-image-remove"
										type="button"
										aria-label={`移除图片 ${index + 1}`}
										onClick={() => removeImage(index)}
									>
										<X size={12} aria-hidden="true" />
									</button>
								</li>
							);
						})}
					</ul>
				)}
				{summaryTag && (
					<div className="composer-command composer-summary-tag">
						<span className="composer-chip-icon" aria-hidden="true">
							<PencilLine size={14} />
						</span>
						<span className="composer-chip-label">{summaryTag.label}</span>
						<Button
							variant="ghost"
							isIconOnly
							className="btn-icon xs-24"
							aria-label="取消自定义总结提示词"
							onPress={summaryTag.onCancel}
						>
							<X size={12} aria-hidden="true" />
						</Button>
					</div>
				)}
				<div ref={inputSlotRef} className="composer-input-slot" data-sizing="instant">
					{/* biome-ignore lint/a11y/useSemanticElements: 多行富文本输入没有等价的原生元素，contenteditable + textbox 是标准模式 */}
					<div
						ref={editorRef}
						className="composer-input"
						role="textbox"
						aria-multiline="true"
						aria-label="消息"
						tabIndex={0}
						contentEditable
						suppressContentEditableWarning
						data-overflow="false"
						data-placeholder={
							home
								? "描述这台电脑遇到的问题…"
								: summaryTag
									? "写下总结时要保留什么，回车开始总结…"
									: queueActive
										? "继续输入以追加排队消息…"
										: "继续提问，或补充这台电脑的情况…"
						}
						onBeforeInput={(event) => {
							if (voice.phase === "recording" || voice.phase === "flushing") {
								event.preventDefault();
								return;
							}
							captureVoicePrevSnap();
						}}
						onCut={(event) => {
							if (voice.phase === "recording" || voice.phase === "flushing") {
								event.preventDefault();
							}
						}}
						onDrop={(event) => {
							if (voice.phase === "recording" || voice.phase === "flushing") {
								event.preventDefault();
							}
						}}
						onInput={() => {
							if (applyingVoiceEditRef.current) return;
							const root = editorRef.current;
							if (root && voice.phase === "polishing") {
								const nextSnap = readPlainEditorSnapshot(root);
								const prevSnap = prevVoiceSnapRef.current;
								prevVoiceSnapRef.current = nextSnap;
								if (prevSnap && prevSnap.text !== nextSnap.text) {
									voice.notifyEditorEdited(
										prevSnap.text,
										nextSnap.text,
										prevSnap.selStart,
										prevSnap.selEnd,
										nextSnap.selStart,
										nextSnap.selEnd,
									);
								}
							} else if (root && settleTimerRef.current !== null) {
								clearSettleTimer();
								unwrapVoiceSpans(root, "data-voice-settling");
							}
							if (composingRef.current) {
								syncInputSlotHeight(false);
								return;
							}
							removeVoicePreview();
							syncFromEditor();
						}}
						onCompositionStart={(event) => {
							if (voice.phase === "recording" || voice.phase === "flushing") {
								event.preventDefault();
								return;
							}
							captureVoicePrevSnap();
							composingRef.current = true;
							removeVoicePreview();
						}}
						onCompositionUpdate={() => syncInputSlotHeight(false)}
						onCompositionEnd={() => {
							composingRef.current = false;
							syncFromEditor();
							const root = editorRef.current;
							if (!root) return;
							const snap = readPlainEditorSnapshot(root);
							if (voice.phase === "polishing") {
								const prevSnap = prevVoiceSnapRef.current;
								prevVoiceSnapRef.current = snap;
								if (prevSnap && prevSnap.text !== snap.text) {
									voice.notifyEditorEdited(
										prevSnap.text,
										snap.text,
										prevSnap.selStart,
										prevSnap.selEnd,
										snap.selStart,
										snap.selEnd,
									);
								}
							}
							voice.notifyImeCompositionEnded(snap.text, snap.selStart, snap.selEnd);
						}}
						onKeyDown={keyDown}
						onPaste={(event) => {
							if (voice.phase === "recording" || voice.phase === "flushing") {
								event.preventDefault();
								return;
							}
							void paste(event);
						}}
						onClick={(event) => {
							const button = (event.target as HTMLElement).closest<HTMLElement>(".chip-remove");
							if (button) removeChip(button);
						}}
					/>
				</div>
				{slashPresence.mounted && renderedSlashSuggestions.length > 0 && (
					<fieldset
						ref={(node) => {
							slashListRef.current = node;
							slashPresence.surfaceRef(node);
						}}
						className="tier-2-glass command-suggestions"
						data-state={slashPresence.state}
						data-kbd-active={compKbdActive && !slashPresence.exiting ? "true" : undefined}
						inert={slashPresence.exiting || undefined}
						aria-hidden={slashPresence.exiting || undefined}
						aria-label="命令补全"
					>
						<div className="command-group-title">
							<span>命令与诊断技能</span>
							<span className="command-group-hint">↑↓ 选择 · Tab 补全 · Esc 关闭</span>
						</div>
						<div ref={slashBodyRef} className="command-suggestions-body">
							{(() => {
								const skillItems = renderedSlashSuggestions.filter((item) => item.startsWith("/skill:"));
								const cmdItems = renderedSlashSuggestions.filter((item) => !item.startsWith("/skill:"));
								const renderOption = (item: string) => {
									const isSkill = item.startsWith("/skill:");
									const Icon = slashItemIcon(item);
									return (
										<Button
											key={item}
											ref={(node) => {
												if (node) slashItemRefs.current.set(item, node);
												else slashItemRefs.current.delete(item);
											}}
											className={`command-option ${renderedSlashSuggestions.indexOf(item) === commandIndex ? "command-active" : ""}`}
											variant="ghost"
											onPress={() => selectCommand(item)}
										>
											<Icon size={16} aria-hidden="true" />
											<span>{isSkill ? item.slice("/skill:".length) : item.slice(1)}</span>
											<small>{commandLabels[item]}</small>
										</Button>
									);
								};
								return (
									<>
										{skillItems.length > 0 && (
											<div className="command-group">{skillItems.map(renderOption)}</div>
										)}
										{skillItems.length > 0 && cmdItems.length > 0 && (
											<div className="command-suggestions-sep" aria-hidden="true" />
										)}
										{cmdItems.length > 0 && <div className="command-group">{cmdItems.map(renderOption)}</div>}
									</>
								);
							})()}
						</div>
						<KbdFocusOverlay
							containerRef={slashListRef}
							itemRefs={slashItemRefs}
							targetId={
								compKbdActive && !slashPresence.exiting
									? (renderedSlashSuggestions[commandIndex] ?? renderedSlashSuggestions[0] ?? null)
									: null
							}
							style={kbdStyle}
							railPlacement="inside"
						/>
					</fieldset>
				)}
				{filePresence.mounted && renderedFileSuggestions.length > 0 && (
					<fieldset
						ref={(node) => {
							fileListRef.current = node;
							filePresence.surfaceRef(node);
						}}
						className="tier-2-glass command-suggestions file-suggestions"
						data-state={filePresence.state}
						data-kbd-active={compKbdActive && !filePresence.exiting ? "true" : undefined}
						inert={filePresence.exiting || undefined}
						aria-hidden={filePresence.exiting || undefined}
						aria-label="文件引用补全"
					>
						<div className="command-group-title">
							<span>
								{fileMatch?.[1] ? `工作目录文件 · 匹配 "@${fileMatch[1]}"` : '工作目录文件 · 匹配 "@"'}
							</span>
							<span className="command-group-hint">↑↓ 选择 · Tab 引用 · Esc 关闭</span>
						</div>
						<div ref={fileBodyRef} className="command-suggestions-body">
							<div className="command-group">
								{renderedFileSuggestions.map((file, index) => {
									const FileIcon = filePathIcon(file.path);
									const { name, parentDir } = formatFileSuggestion(file.path);
									return (
										<Button
											key={file.path}
											ref={(node) => {
												if (node) fileItemRefs.current.set(file.path, node);
												else fileItemRefs.current.delete(file.path);
											}}
											className={`command-option command-option--file ${index === fileIndex ? "command-active" : ""}`}
											variant="ghost"
											onPress={() => selectFile(file.path)}
										>
											<FileIcon size={16} aria-hidden="true" />
											<span title={file.path}>{name}</span>
											{parentDir && <small title={parentDir}>{parentDir}</small>}
										</Button>
									);
								})}
							</div>
						</div>
						<KbdFocusOverlay
							containerRef={fileListRef}
							itemRefs={fileItemRefs}
							targetId={
								compKbdActive && !filePresence.exiting
									? (renderedFileSuggestions[fileIndex]?.path ?? renderedFileSuggestions[0]?.path ?? null)
									: null
							}
							style={kbdStyle}
							railPlacement="inside"
						/>
					</fieldset>
				)}
				{error && <ErrorNotice key={error} input message={error} onDismiss={() => setError("")} />}
				<ComposerActions
					kbdStyle={kbdStyle}
					attachmentDisabled={busy || sending || attaching || imagesLoading}
					captureDisabled={captureBusy}
					onAttach={(files) => void attach(files)}
					onCapture={() => void triggerRegionCapture()}
					voice={{
						phase: voice.phase,
						bars: voice.bars,
						elapsedSecs: voice.elapsedSecs,
						hotkeyLabel: voice.hotkeyLabel,
						disabled: busy || sending,
						onToggle: voice.toggleButton,
						onStopCutoff: () => void voice.stopCutoff(),
					}}
					stopping={running && nothingToSend && !voiceBlocksInput}
					submitDisabled={
						busy ||
						sending ||
						attaching ||
						imagesLoading ||
						voiceBlocksInput ||
						(summaryTag ? !text.trim() : (nothingToSend && !running) || (!onSend && !onStop && !onCommand))
					}
					submitLabel={
						voiceBlocksInput
							? "语音输入进行中"
							: summaryTag
								? "开始分支总结"
								: running && nothingToSend
									? "停止生成"
									: "发送消息"
					}
					onSubmit={() => void submit()}
				>
					<div className="composer-model-controls">
						<ContextMeter
							sessionId={sessionId}
							usage={usage}
							cacheHitRate={cacheHitRate}
							sessionTotals={sessionUsage?.sessionTotals ?? null}
							provider={selected?.provider ?? ""}
							openSignal={contextOpenSignal}
							onOpen={sessionId && onSend ? refreshUsage : undefined}
						/>
						<ModelPicker
							selected={selected}
							models={choices}
							thinking={thinking}
							levels={availableThinking}
							onOpen={() => setModelRevision((value) => value + 1)}
							onSelect={chooseModel}
							onThinking={chooseThinking}
						/>
					</div>
				</ComposerActions>
			</section>
		</div>
	);
}
