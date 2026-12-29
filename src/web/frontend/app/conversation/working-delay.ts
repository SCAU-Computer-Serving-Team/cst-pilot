/** 首字到达小于 300ms 时跳过「工作中」等待态；单条消息最多播一次。 */
export const WORKING_ROW_DELAY_MS = 300;

export type WorkingWaitGate = "delaying" | "shown" | "skipped";

export function initialWorkingGate({
	live,
	hasContent,
	exportFormat,
}: {
	live: boolean;
	hasContent: boolean;
	exportFormat: boolean;
}): WorkingWaitGate {
	if (exportFormat || !live) return "shown";
	if (hasContent) return "skipped";
	return "delaying";
}

export function resolveWorkingGate(
	current: WorkingWaitGate,
	{ live, hasContent }: { live: boolean; hasContent: boolean },
): WorkingWaitGate {
	if (current !== "delaying") return current;
	if (hasContent || !live) return "skipped";
	return "delaying";
}
