import { X } from "lucide-react";
import type { KeyboardEventHandler, ReactNode, RefObject } from "react";
import { createPortal } from "react-dom";

export type ModalShellWidth = "compact" | "wide";

export function ModalShell({
	dialogRef,
	size = "compact",
	titleId,
	descriptionId,
	ariaLabel,
	title,
	titleIcon,
	titleTone,
	hasCancel = false,
	onCloseButton,
	closeLabel = "关闭",
	closeDisabled = false,
	closing = false,
	className = "",
	onKeyDown,
	onCancel,
	children,
	footer,
	footerRef,
	footerKbdActive,
}: {
	dialogRef: RefObject<HTMLDialogElement | null>;
	size?: ModalShellWidth;
	titleId?: string;
	descriptionId?: string;
	ariaLabel?: string;
	title?: ReactNode;
	titleIcon?: ReactNode;
	titleTone?: "danger" | "warning" | "info";
	/** 底部存在取消类按钮时禁止再渲染右上角重复关闭钮（Q6 规范）。 */
	hasCancel?: boolean;
	onCloseButton?: () => void;
	closeLabel?: string;
	closeDisabled?: boolean;
	closing?: boolean;
	className?: string;
	onKeyDown?: KeyboardEventHandler<HTMLDialogElement>;
	onCancel?: () => void;
	children: ReactNode;
	footer?: ReactNode;
	footerRef?: RefObject<HTMLDivElement | null>;
	footerKbdActive?: boolean;
}) {
	const showHeaderClose = !hasCancel && Boolean(onCloseButton);
	const toneClass = titleTone ? ` dialog-title-row--${titleTone}` : "";

	return createPortal(
		<dialog
			ref={dialogRef}
			className={`tier-3-dialog exit-dialog modal-shell modal-shell--${size} ${className}`.trim()}
			data-closing={closing || undefined}
			aria-labelledby={titleId}
			aria-describedby={descriptionId}
			aria-label={titleId ? undefined : ariaLabel}
			onKeyDown={onKeyDown}
			onCancel={(event) => {
				event.preventDefault();
				onCancel?.();
			}}
		>
			{title !== undefined && (
				<header className={`dialog-title-row modal-shell-head${toneClass}`}>
					{titleIcon}
					<h2 id={titleId} className="cjk">
						{title}
					</h2>
					{showHeaderClose && (
						<button
							type="button"
							className="btn-icon sm-28 model-key-close"
							aria-label={closeLabel}
							disabled={closeDisabled || closing}
							onClick={onCloseButton}
						>
							<X size={16} aria-hidden="true" />
						</button>
					)}
				</header>
			)}
			<div className="modal-shell-body">{children}</div>
			{footer !== undefined && (
				<div
					ref={footerRef}
					className="exit-actions modal-shell-actions kbd-focus-scope kbd-dialog-actions"
					data-kbd-active={footerKbdActive === undefined ? undefined : footerKbdActive ? "true" : "false"}
				>
					{footer}
				</div>
			)}
		</dialog>,
		document.body,
	);
}
