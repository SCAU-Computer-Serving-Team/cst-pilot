export type ShortcutActionId =
	| "palette_commands"
	| "palette_quick_open"
	| "toggle_sidebar"
	| "new_session"
	| "open_settings"
	| "focus_input"
	| "model_picker"
	| "slash_completion"
	| "file_completion"
	| "accept_completion"
	| "navigate_list"
	| "confirm_or_send"
	| "newline"
	| "dismiss_or_stop"
	| "reorder_models";

type ShortcutDefinition = {
	id: ShortcutActionId;
	command: string;
	keys: string;
};

export type ShortcutGroupDefinition = {
	title: string;
	items: readonly ShortcutDefinition[];
};

export const WEB_SHORTCUT_GROUPS: readonly ShortcutGroupDefinition[] = [
	{
		title: "全局与窗口",
		items: [
			{ id: "palette_commands", command: "打开命令面板与常见导航", keys: "Ctrl+P" },
			{ id: "palette_quick_open", command: "打开指定会话与近期导出", keys: "Ctrl+O" },
			{ id: "toggle_sidebar", command: "展开或收起侧边栏", keys: "Ctrl+B" },
			{ id: "new_session", command: "新建对话", keys: "Alt+N" },
			{ id: "open_settings", command: "打开设置", keys: "Ctrl+," },
			{ id: "focus_input", command: "聚焦当前页面或弹窗的输入框", keys: "Ctrl+J" },
		],
	},
	{
		title: "对话与输入",
		items: [
			{ id: "model_picker", command: "打开模型与思考强度选择器", keys: "Alt+M" },
			{ id: "slash_completion", command: "打开命令与技能补全", keys: "/" },
			{ id: "file_completion", command: "打开工作目录文件补全", keys: "@" },
			{ id: "accept_completion", command: "插入选中补全项", keys: "Tab" },
			{ id: "navigate_list", command: "在补全面板或菜单中移动焦点", keys: "↑ ↓" },
			{ id: "confirm_or_send", command: "确认选项；发送消息", keys: "Enter" },
			{ id: "newline", command: "在输入框中换行", keys: "Shift+Enter" },
			{ id: "dismiss_or_stop", command: "关闭当前浮层；停止当前生成", keys: "Esc" },
		],
	},
	{
		title: "模型偏好",
		items: [{ id: "reorder_models", command: "在模型偏好中调整模型顺序", keys: "Alt+↑/↓" }],
	},
] as const;

export const WEB_SHORTCUT_KEYS: Readonly<Record<ShortcutActionId, string>> = Object.fromEntries(
	WEB_SHORTCUT_GROUPS.flatMap((group) => group.items.map((item) => [item.id, item.keys])),
) as Record<ShortcutActionId, string>;
