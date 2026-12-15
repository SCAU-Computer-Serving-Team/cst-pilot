type PanKeyEvent = Pick<KeyboardEvent, "code" | "target" | "ctrlKey" | "metaKey" | "altKey" | "preventDefault">;

export function handleLightboxPanKey(
	event: PanKeyEvent,
	dialog: EventTarget,
	canvas: EventTarget | null,
	scrim: EventTarget | null,
): boolean {
	if (event.code !== "Space" || event.ctrlKey || event.metaKey || event.altKey || !event.target) return false;
	// 原生键盘事件以焦点元素为目标；只允许画布和背景本身进入抓手状态。
	if (event.target !== dialog && event.target !== canvas && event.target !== scrim) return false;
	event.preventDefault();
	return true;
}
