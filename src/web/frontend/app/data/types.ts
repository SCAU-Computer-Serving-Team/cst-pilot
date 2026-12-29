type ForegroundWindowInfo = {
	title?: string;
	processName?: string;
	pid?: number;
	executablePath?: string;
	width?: number;
	height?: number;
	dpi?: number;
};

type SystemStateInfo = {
	cpuUsedPercent?: number;
	memoryUsedPercent?: number;
	memoryUsedMb?: number;
	memoryTotalMb?: number;
	monitors?: string[];
	osSummary?: string;
	networkSummary?: string;
};

export type CapturedEnvContext = {
	capturedAtMs?: number;
	foregroundWindow?: ForegroundWindowInfo;
	uiTextSummary?: string[];
	systemState?: SystemStateInfo;
	summaryText?: string;
};

export type ContentPart =
	| { type: "text"; text: string }
	| { type: "thinking"; thinking: string; redacted?: boolean }
	| { type: "image"; mimeType: string; data: string; envContext?: CapturedEnvContext }
	| {
			type: "toolCall";
			id: string;
			name: string;
			arguments: Record<string, unknown>;
			execution?: {
				startedAt: number;
				endedAt?: number;
				stage?: string;
				partialDetails?: unknown;
				result?: Message;
			};
	  };

export type Message = {
	role: "user" | "assistant" | "toolResult" | "branchSummary" | "compactionSummary";
	content: string | ContentPart[];
	timestamp: number;
	provider?: string;
	clientMessageId?: string;
	contentPending?: boolean;
	work?: { startedAt: number; endedAt: number };
	summary?: string;
	tokensBefore?: number;
	fromId?: string;
	toolCallId?: string;
	toolName?: string;
	isError?: boolean;
	durationMs?: number;
	details?: unknown;
	stopReason?: string;
	steered?: boolean;
	errorMessage?: string;
};

type ConversationEntry = { id: string; parentId?: string | null; message: Message };

type RunbookExecutionStatus = "running" | "succeeded" | "failed" | "timed_out" | "cancelled" | "blocked";

export type RunbookExecution = {
	runId: string;
	runbookId: string;
	version: number;
	stepIndex: number;
	entryId?: string | null;
	toolCallId?: string | null;
	shell: string;
	command: string;
	status: RunbookExecutionStatus;
	exitCode?: number | null;
	durationMs: number;
	startedAt: string;
	finishedAt: string;
	output: string;
	truncated: boolean;
	truncatedBytes?: number | null;
	truncatedLines?: number | null;
	rawOverflowBytes?: number | null;
	fullOutputPath?: string | null;
	errorSummary?: string | null;
	statusNote?: string | null;
};

export type ExportOptions = {
	format: "png" | "webp" | "jpeg" | "html";
	theme: "light" | "dark";
	includeThinking: boolean;
	includeTools: boolean;
	compressionPreset?: "low" | "medium" | "high" | "lossless";
};

export type ExportSnapshot = {
	sessionId: string;
	title: string;
	capturedAt: string;
	options: ExportOptions & { date: string };
	entries: ConversationEntry[];
	runbookExecutions?: RunbookExecution[];
	deprecatedRunbooks?: Record<string, string | null>;
};

type ExportFile = { name: string; bytes: number; url: string };

export type SessionExport = {
	id: string;
	sessionId: string;
	title: string;
	capturedAt: string;
	options: ExportSnapshot["options"];
	status: "queued" | "rendering" | "completed" | "failed";
	files: ExportFile[];
	directory: string;
	error?: { code: string; message: string };
};
