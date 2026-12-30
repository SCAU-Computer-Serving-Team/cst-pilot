import { KeyRound } from "lucide-react";
import { useEffect, useId, useMemo, useRef } from "react";
import { useLocation, useNavigate } from "react-router";
import type { ModelChoice } from "../data/model-selection";
import { restorePreviousFocus, useAnimatedDialogClose, useStandbyDialogClose } from "../shell/app-dialogs";
import { useDialogFocusTrap } from "../shell/dialog-focus";
import { type DialogActionItem, KbdFocusOverlay, useDialogActionNav } from "../shell/kbd-focus";
import { ModalShell } from "../shell/modal-shell";
import { CSTOA_PROVIDER, loginPath, returnPath } from "./providers";

export type ModelKeyDialogReason = "initial" | "unsent" | "missing";

export function ModelKeyDialog({
	model,
	reason = "missing",
	onClose,
}: {
	model: ModelChoice;
	reason?: ModelKeyDialogReason;
	onClose: () => void;
}) {
	const dialog = useRef<HTMLDialogElement>(null);
	const cancelRef = useRef<HTMLButtonElement>(null);
	const titleId = useId();
	const descriptionId = useId();
	const navigate = useNavigate();
	const location = useLocation();
	const providerName = model.providerName ?? model.provider;
	const destination = returnPath(`${location.pathname}${location.search}`);
	const { requestClose, closing } = useAnimatedDialogClose(dialog);
	const actions = useMemo<readonly DialogActionItem[]>(
		() =>
			reason === "initial"
				? [
						{ id: "cancel", tone: "neutral" },
						{ id: "apikey", tone: "neutral" },
						{ id: "primary", tone: "accent" },
					]
				: [
						{ id: "cancel", tone: "neutral" },
						{ id: "primary", tone: "accent" },
					],
		[reason],
	);
	const actionNav = useDialogActionNav(actions, { initialId: "cancel", disabled: closing });
	useDialogFocusTrap(dialog, cancelRef);
	useStandbyDialogClose(dialog, onClose);
	useEffect(() => {
		const previous = document.activeElement;
		const node = dialog.current;
		node?.showModal();
		cancelRef.current?.focus();
		return () => restorePreviousFocus(node, previous);
	}, []);
	function leave() {
		requestClose(onClose);
	}
	function openProviderPage(method?: "api_key") {
		const params = new URLSearchParams({
			provider: model.provider,
			from: "model-key",
			returnTo: destination,
		});
		if (method) params.set("method", method);
		requestClose(() => {
			onClose();
			void navigate(`/settings/provider?${params}`);
		});
	}
	function login() {
		requestClose(() => {
			onClose();
			void navigate(loginPath(CSTOA_PROVIDER, "oauth", destination));
		});
	}
	return (
		<ModalShell
			dialogRef={dialog}
			size={reason === "initial" ? "wide" : "compact"}
			className="model-key-dialog"
			titleId={titleId}
			descriptionId={descriptionId}
			title={reason === "initial" ? "尚未配置模型" : `配置 ${providerName} 密钥`}
			titleIcon={<KeyRound size={16} aria-hidden="true" />}
			titleTone="warning"
			hasCancel
			closing={closing}
			onKeyDown={actionNav.onDialogKeyDown}
			onCancel={leave}
			footerRef={actionNav.containerRef}
			footerKbdActive={actionNav.kbdActive}
			footer={
				<>
					<button
						ref={actionNav.registerButton("cancel", cancelRef)}
						type="button"
						className="tier-1-btn-outline"
						disabled={closing}
						onPointerDown={actionNav.onButtonPointerDown}
						onFocus={() => actionNav.onButtonFocus("cancel")}
						onClick={leave}
					>
						<span className="cjk">暂不配置</span>
					</button>
					{reason === "initial" ? (
						<>
							<button
								ref={actionNav.registerButton("apikey")}
								type="button"
								className="tier-1-btn-outline"
								disabled={closing}
								onPointerDown={actionNav.onButtonPointerDown}
								onFocus={() => actionNav.onButtonFocus("apikey")}
								onClick={() => openProviderPage("api_key")}
							>
								<span className="cjk">填写 API Key</span>
							</button>
							<button
								ref={actionNav.registerButton("primary")}
								type="button"
								className="tier-1-btn-primary model-key-configure"
								disabled={closing}
								onPointerDown={actionNav.onButtonPointerDown}
								onFocus={() => actionNav.onButtonFocus("primary")}
								onClick={login}
							>
								<span className="cjk">登录 CSTOA</span>
							</button>
						</>
					) : (
						<button
							ref={actionNav.registerButton("primary")}
							type="button"
							className="tier-1-btn-primary model-key-configure"
							disabled={closing}
							onPointerDown={actionNav.onButtonPointerDown}
							onFocus={() => actionNav.onButtonFocus("primary")}
							onClick={() => openProviderPage()}
						>
							<span className="cjk">配置密钥</span>
						</button>
					)}
					<KbdFocusOverlay
						containerRef={actionNav.containerRef}
						itemRefs={actionNav.itemRefs}
						targetId={actionNav.targetId}
						style={actionNav.kbdStyle}
						tone={actionNav.activeTone}
						railPlacement="bottom"
						bracketOutset={3}
					/>
				</>
			}
		>
			{reason !== "initial" && (
				<div className="model-key-identity">
					<strong>{model.name}</strong>
					<span>
						{providerName} · {model.id}
					</span>
				</div>
			)}
			<p id={descriptionId} className="exit-description">
				{reason === "initial"
					? "登录 CSTOA 可直接使用内置模型；其他提供商请在「设置 · 提供商」填写 API Key。"
					: reason === "unsent"
						? "尚未配置 API Key。消息未发送，草稿已保留。"
						: "尚未配置 API Key，配置后即可开始对话。"}
			</p>
		</ModalShell>
	);
}
