import { Button } from "@heroui/react";
import { Command, FileText, PencilLine, Sparkles, X } from "lucide-react";
import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { ModelKeyDialog } from "../auth/model-key-dialog";
import { ApiFailure, apiJson } from "../data/api";
import { PreviewableImage } from "../images/image-preview";
import { ConfirmDialog } from "../shell/app-dialogs";
import { ErrorNotice } from "../shell/error-notice";
import { handleContentEditableVerticalArrow } from "../shell/input-shortcuts";
import { KbdFocusOverlay, useKeyboardFocusStyle, usePointerMutex } from "../shell/kbd-focus";
import { hasOpenDismissiblePanel, usePanelDismiss } from "../shell/panel-dismiss";
import { usePresenceExit } from "../shell/use-presence-exit";
import { useWorkspaceShell } from "../shell/workspace-shell-context";
import { ComposerActions } from "./composer-actions";
import { useComposerDraftEditing, useComposerDraftImages } from "./composer-draft";
import {
	chipCaretSpace,
	editorHtml,
	extractPayload,
	parseEditor,
	readEditorContent,
	replaceTrailingFileQuery,
} from "./composer-editor";
import { ContextMeter } from "./context-meter";
import { collectDraftImages } from "./draft-images";
import { draftKey as makeDraftKey, readSavedDrafts } from "./drafts";
import { ModelPicker } from "./model-picker";
import { useComposerModel } from "./use-composer-model";
import { useSessionUsage } from "./use-session-usage";
export type ComposerConfig = {
	provider?: string;
	modelId?: string;
	thinkingLevel?: string;
	messageId: string;
	images: string[];
	serialized: string;
	skill?: string;
};
const commandLabels: Record<string, string> = {
	"/compact": "压缩上下文",
	"/fork": "派生当前会话",
	"/tree": "打开分支树",
	"/skill:bitlocker": "BitLocker 状态、解锁与解密",
	"/skill:codemode": "只读脚本沙箱",
	"/skill:disk": "磁盘容量、型号与健康",
	"/skill:driver": "设备识别与驱动状态",
	"/skill:eventlog": "崩溃、蓝屏与服务历史",
	"/skill:files": "查找文件和检索正文",
	"/skill:ls": "目录索引与文件列表",
	"/skill:pwsh": "只读 PowerShell 诊断与网络排障",
	"/skill:runbook": "手动修复命令清单",
	"/skill:startup": "开机启动项",
	"/skill:sys": "系统概览",
	"/skill:web-search": "联网检索错误码与技术资料",
};
const knownCommands = Object.keys(commandLabels);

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
	contextUsage?: { tokens: number | null; contextWindow: number; percent: number | null } | null;
	/** 待填的自定义总结提示词：标记块在输入框内，回车走总结而不是发消息。 */
	summaryTag?: { label: string; onCancel: () => void };
	onSend?: (text: string, config: ComposerConfig) => Promise<void>;
	onStop?: () => Promise<void>;
	onCommand?: (name: "compact", text: string) => Promise<void>;
	onFork?: () => void;
	onSummary?: (instructions: string) => Promise<void>;
	onSubmittingChange?: (submitting: boolean) => void;
}) {
	const busyRef = useRef(busy);
	busyRef.current = busy;
	const onSubmittingChangeRef = useRef(onSubmittingChange);
	onSubmittingChangeRef.current = onSubmittingChange;
	useEffect(
		() => () => {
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
	const [commands, setCommands] = useState<string[]>([]);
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
	const slashItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const fileListRef = useRef<HTMLFieldSetElement>(null);
	const fileItemRefs = useRef<Map<string, HTMLElement>>(new Map());
	const suggestions =
		chipCount === 0 && suggestionsVisible && /^\/[\w:-]*$/.test(text)
			? commands.filter((item) => item.startsWith(text))
			: [];
	// `@` 文件引用：光标位于行尾的 @query 时列出项目文件。
	const fileMatch = filesVisible ? /(?:^|\s)@([^\s@]*)$/.exec(text) : null;
	const editorRef = useRef<HTMLDivElement>(null);
	function readEditor(withChips: boolean): string {
		return readEditorContent(editorRef.current, withChips);
	}
	// 编辑器 DOM 是事实源：同步纯文本状态、草稿和空态。
	function syncFromEditor() {
		editorRevision.current++;
		const root = editorRef.current;
		if (!root) return;
		const chips = root.querySelectorAll(".composer-chip").length;
		if (chips === 0 && !readEditor(false).trim() && root.innerHTML !== "") root.innerHTML = "";
		setChipCount(chips);
		setText(readEditor(false));
		setMessageId(crypto.randomUUID());
		setCommandIndex(0);
		setFileIndex(0);
		setSuggestionsVisible(true);
		setFilesVisible(true);
		sessionStorage.setItem(draftKey, readEditor(true));
	}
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
	// 视图类命令（/tree、/fork）在补全面板里选中即执行，不折叠成标记，也不等回车。
	function selectCommand(name: string) {
		setSuggestionsVisible(false);
		setCommandIndex(0);
		if (name === "/fork" || name === "/tree") {
			if (!sessionId) {
				renderEditor("");
				setError("请先进入会话，再使用此命令。");
				return;
			}
			renderEditor("");
			if (name === "/tree") navigate(`/s/${sessionId}/tree`);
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
		const stored = sessionStorage.getItem(draftKey) ?? "";
		const root = editorRef.current;
		if (root) {
			root.innerHTML = editorHtml(parseEditor(stored, knownCommands));
			setChipCount(root.querySelectorAll(".composer-chip").length);
		}
		setText(
			parseEditor(stored, knownCommands)
				.filter((segment) => segment.kind === "text")
				.map((segment) => (segment.kind === "text" ? segment.text : ""))
				.join(""),
		);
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
		dragEnter,
		dragOver,
		dragLeave,
		dropFiles,
		paste,
	} = useComposerDraftImages({ draftKey, sending, restoring, setMessageId, setError });
	useEffect(() => {
		let active = true;
		apiJson<{ commands: string[] }>("/api/state")
			.then((state) => {
				if (active) setCommands(state.commands.filter((name) => name in commandLabels));
			})
			.catch(() => {
				if (active) setCommands(["/compact", "/fork"]);
			});
		return () => {
			active = false;
		};
	}, []);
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
	async function submit() {
		if (busyRef.current || submitLock.current || sending || attaching || imagesLoading || restoring.current) return;
		// 自定义总结提示词：回车不是发消息，而是带着这段提示词去发起导航与总结。
		if (summaryTag) {
			if (!text.trim() || !onSummary) return;
			submitLock.current = true;
			onSubmittingChangeRef.current?.(true);
			setSending(true);
			setError("");
			try {
				if (!(await ensureCredentials())) return;
				if (busyRef.current) return;
				await onSummary(text.trim());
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
		const { command, body } = extractPayload(serialized, knownCommands);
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
		submitLock.current = true;
		onSubmittingChangeRef.current?.(true);
		const revision = editorRevision.current;
		const submittedImages = [...images];
		setSending(true);
		setError("");
		try {
			if (command === "/tree") {
				if (!sessionId) throw new Error("请先进入会话，再使用此命令。");
				navigate(`/s/${sessionId}/tree`);
			} else if (command === "/fork") {
				if (!sessionId || !onFork) throw new Error("请先进入会话，再使用此命令。");
				onFork();
			} else if (command === "/compact") {
				if (!onCommand) throw new Error("请先进入会话，再使用此命令。");
				if (!(await ensureCredentials())) return;
				if (busyRef.current) return;
				await onCommand("compact", body);
			} else {
				if (!onSend) throw new Error("当前无法提交消息");
				const model = selected?.catalogPresent && selected.credentialReady ? selected : await ensureCredentials();
				if (!model) return;
				if (busyRef.current) return;
				if (editorRevision.current !== revision) return;
				if (body.length > 100_000) throw new Error("消息不能超过 100000 个字符");
				await onSend(body, {
					provider: model.provider,
					modelId: model.id,
					thinkingLevel: thinking,
					messageId,
					images: submittedImages.map((image) => image.hash),
					serialized,
					skill: command.startsWith("/skill:") ? command.slice(7) : undefined,
				});
			}
			// 等待配置或本地保存期间的新输入归下一条草稿，不能被迟到完成清空。
			if (editorRevision.current !== revision) return;
			submittedImages.forEach((image) => {
				URL.revokeObjectURL(image.url);
			});
			imagesRef.current = [];
			setImages([]);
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
			else selectCommand(suggestions[commandIndex] ?? suggestions[0]);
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
		const panel = editorRef.current?.parentElement;
		panel?.querySelector<HTMLElement>(".command-active")?.scrollIntoView({ block: "nearest" });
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
	const slashPresence = usePresenceExit(suggestions.length > 0 ? suggestions : null);
	const filePresence = usePresenceExit(fileSuggestions.length > 0 ? fileSuggestions : null);
	const renderedSlashSuggestions = slashPresence.value ?? [];
	const renderedFileSuggestions = filePresence.value ?? [];

	return (
		<div className={`composer-shell ${home ? "composer-shell--home" : "composer-shell--chat"}`}>
			{missingKey && (
				<ModelKeyDialog model={missingKey.model} reason={missingKey.reason} onClose={() => setMissingKey(null)} />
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
			{!!images.length && (
				<ul className="composer-attachments" aria-label="待发送图片">
					{images.map((image, index) => {
						return (
							<li className="draft-image" key={image.url} ref={draftImageFlip.register(image.url)}>
								<PreviewableImage
									buttonClassName="draft-image-open"
									label={`查看图片 ${index + 1}`}
									src={image.url}
									alt={`待发送图片 ${index + 1}`}
								/>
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
			<section
				ref={composerRef}
				className={`composer ${home ? "composer--home" : "composer--chat"}`}
				aria-label="消息编辑器"
				data-dragging={dragging || undefined}
				onDragEnter={dragEnter}
				onDragOver={dragOver}
				onDragLeave={dragLeave}
				onDrop={dropFiles}
			>
				{summaryTag && (
					<div className="composer-command composer-summary-tag">
						<span className="composer-chip-icon" aria-hidden="true">
							<PencilLine size={13} />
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
					data-placeholder={
						home
							? "描述这台电脑遇到的问题…"
							: summaryTag
								? "写下总结时要保留什么，回车开始总结…"
								: queueActive
									? "继续输入以追加排队消息…"
									: "继续提问，或补充这台电脑的情况…"
					}
					onInput={syncFromEditor}
					onKeyDown={keyDown}
					onPaste={paste}
					onClick={(event) => {
						const button = (event.target as HTMLElement).closest<HTMLElement>(".chip-remove");
						if (button) removeChip(button);
					}}
				/>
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
						{([false, true] as const).map((skill) => {
							const group = renderedSlashSuggestions.filter((item) => item.startsWith("/skill:") === skill);
							return group.length ? (
								<div key={String(skill)} className="command-group">
									<span className="command-group-title">{skill ? "技能" : "命令"}</span>
									{group.map((item) => (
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
											{skill ? (
												<Sparkles size={14} aria-hidden="true" />
											) : (
												<Command size={14} aria-hidden="true" />
											)}
											<span>{skill ? item.slice("/skill:".length) : item.slice(1)}</span>
											<small>{commandLabels[item]}</small>
										</Button>
									))}
								</div>
							) : null;
						})}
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
						<div className="command-group">
							<span className="command-group-title">最近文件</span>
							{renderedFileSuggestions.map((file, index) => (
								<Button
									key={file.path}
									ref={(node) => {
										if (node) fileItemRefs.current.set(file.path, node);
										else fileItemRefs.current.delete(file.path);
									}}
									className={`command-option ${index === fileIndex ? "command-active" : ""}`}
									variant="ghost"
									onPress={() => selectFile(file.path)}
								>
									<FileText size={14} aria-hidden="true" />
									<span>{file.path.split("/").pop()}</span>
									<small>{file.dir}</small>
								</Button>
							))}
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
					onAttach={(files) => void attach(files)}
					stopping={running && nothingToSend}
					submitDisabled={
						busy ||
						sending ||
						attaching ||
						imagesLoading ||
						(summaryTag ? !text.trim() : (nothingToSend && !running) || (!onSend && !onStop && !onCommand))
					}
					submitLabel={summaryTag ? "开始分支总结" : running && nothingToSend ? "停止生成" : "发送消息"}
					onSubmit={() => void submit()}
				>
					<div className="composer-model-controls">
						<ContextMeter
							usage={usage}
							cacheHitRate={cacheHitRate}
							provider={selected?.provider ?? ""}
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
