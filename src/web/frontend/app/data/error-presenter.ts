export type AutoRetryState = {
	attempt: number;
	maxAttempts: number;
	delayMs: number;
	errorMessage: string;
	provider?: string | null;
	scheduledAt: number;
	inFlight: boolean;
};

export function formatAutoRetryBadge(retry: AutoRetryState): string {
	return retry.maxAttempts > 0 ? `自动重试 ${retry.attempt}/${retry.maxAttempts}` : `自动重试第 ${retry.attempt} 次`;
}

function formatAutoRetryDescription(retry: AutoRetryState, nowMs = Date.now()): string {
	const attemptTag = retry.maxAttempts > 0 ? `第 ${retry.attempt}/${retry.maxAttempts} 次` : `第 ${retry.attempt} 次`;
	if (!retry.inFlight) {
		const remainingMs = retry.scheduledAt + retry.delayMs - nowMs;
		if (remainingMs > 0) {
			const secs = Math.max(1, Math.ceil(remainingMs / 1000));
			return `将在 ${secs}s 后自动重试（${attemptTag}）。`;
		}
	}
	return `正在自动重试（${attemptTag}）。`;
}

export function presentError(
	message: string,
	{
		model = false,
		input = false,
		autoRetry = null,
		nowMs = Date.now(),
	}: { model?: boolean; input?: boolean; autoRetry?: AutoRetryState | null; nowMs?: number } = {},
) {
	const retryDescription = autoRetry ? formatAutoRetryDescription(autoRetry, nowMs) : null;
	const detail = message
		.replace(/(Bearer\s+)[^\s"',}]+/gi, "$1[已隐藏]")
		.replace(/((?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*["']?)[^\s"',}]+/gi, "$1[已隐藏]")
		.slice(0, 4000);
	if (/already_compacted|会话已压缩/.test(message))
		return {
			kind: "compaction",
			title: "会话已压缩",
			description: "上次压缩后没有新增对话，本次无需重复生成摘要。继续对话后可再次压缩。",
			action: "",
			detail,
		};
	if (/nothing_to_compact|当前没有可压缩的较早内容/.test(message))
		return {
			kind: "compaction",
			title: "暂无可压缩内容",
			description:
				"压缩会把较早的对话整理成摘要，并保留近期原文。当前内容不足以分出可总结的历史部分，请继续对话后再试。",
			action: "",
			detail,
		};
	if (/当前会话无需压缩/.test(message))
		return {
			kind: "compaction",
			title: "暂时无法压缩",
			description: "本次未找到可压缩的历史内容。可能是内容较少，或已压缩后没有新增对话；继续对话后可再次尝试。",
			action: "",
			detail,
		};
	if (/会话正在执行/.test(message))
		return { kind: "busy", title: "会话正在执行", description: "请等待当前操作完成后重试。", action: "", detail };
	if (/session_owned|该会话正由另一端使用/.test(message))
		return {
			kind: "owner",
			title: "会话正由另一端使用",
			description: "请先关闭持有此会话的 TUI 或 Web 服务，再重新打开。",
			action: "重试",
			detail,
		};
	if (/configuration_unavailable|(?:设置文件|模型或凭据配置|Web外观配置)无法读取/.test(message)) {
		const files = [...new Set(message.match(/(?:web-settings|settings|models|auth)\.json/g) ?? [])];
		return {
			kind: "configuration",
			title: "配置文件需要修正",
			description: `请检查${files.length ? ` ${files.join("、")} ` : "工具包配置文件"}，修正后重试。`,
			action: "重试",
			detail,
		};
	}
	if (
		/\b(?:401|403)\b|unauthorized|invalid.api.key|authentication[_ .-]?(?:failed|error)|凭据.*(?:失效|过期)/i.test(
			message,
		)
	)
		return {
			kind: "auth",
			title: "登录已失效",
			description: "",
			action: "重新登录",
			detail,
		};
	if (/无法写入|空间不足|未能保存|ENOSPC|EACCES|EROFS|EPERM|storage_(full|unavailable)/i.test(message))
		return {
			kind: "storage",
			title: "保存失败",
			description: input ? "输入已保留，请检查空间或权限。" : "请检查空间或权限。",
			action: "重试",
			detail,
		};
	if (/连接.*断开|事件流.*断开|无法连接|Failed to fetch|network|fetch failed/i.test(message))
		return {
			kind: "connection",
			title: input ? "提交待确认" : "连接断开",
			description: input ? "输入已保留，恢复后重试核查提交。" : "正在重连，输入已保留。",
			action: "重新连接",
			detail,
		};
	if (/export_too_tall|超过\s*100,?000|文档高度超出/i.test(message))
		return {
			kind: "general",
			title: "导出内容过长",
			description: "请缩短当前分支对话，或改用 HTML 格式导出。",
			action: "",
			detail,
		};
	if (/export_too_large|超过\s*32\s*MiB|快照超出上限/i.test(message))
		return {
			kind: "general",
			title: "导出体积超出上限",
			description: "请取消勾选过程结果或缩短当前分支后再试。",
			action: "",
			detail,
		};
	if (/图片总大小不能超过|仅支持.*图片|图片不完整|无法添加图片|无法恢复未发送的图片/.test(message))
		return {
			kind: "general",
			title: message,
			description: "已保留当前文字草稿与前序合法图片。",
			action: "",
			detail,
		};
	if (
		/^`\/shell`\s*不接受参数|无法确认内置(?:Pwsh7| PowerShell) 终端是否已打开|内置(?:Pwsh7| PowerShell) 终端.*上限/.test(
			message,
		)
	)
		return {
			kind: "general",
			title: message,
			description: input ? "已保留当前输入草稿。" : "",
			action: "",
			detail,
		};
	if (/\b429\b|rate.limit|resource[ _-]?exhausted/i.test(message))
		return {
			kind: "rate",
			title: "请求过于频繁",
			description: retryDescription ?? "请稍后重试或切换其他模型。",
			action: "模型设置",
			detail,
		};
	return {
		kind: "general",
		title: model ? "请求失败" : "操作未完成",
		description: retryDescription ?? (model ? "消息已保存。" : "请检查设置后重试。"),
		action: "模型设置",
		detail,
	};
}
