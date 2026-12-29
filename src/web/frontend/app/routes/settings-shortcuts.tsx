import { SettingsSection } from "../settings/settings-frame";

const staticShortcutGroups = [
	{
		title: "全局与窗口",
		items: [
			{ command: "打开命令面板与常见导航", keys: "Ctrl + P" },
			{ command: "打开指定会话与近期导出", keys: "Ctrl + O" },
			{ command: "展开或收起侧边栏", keys: "Ctrl + B" },
			{ command: "新建对话", keys: "Ctrl + N" },
			{ command: "打开设置", keys: "Ctrl + ," },
			{ command: "聚焦当前页面或弹窗的输入框", keys: "Ctrl + J" },
		],
	},
	{
		title: "对话与输入",
		items: [
			{ command: "打开模型与思考强度选择器", keys: "Alt + M" },
			{ command: "打开命令与技能补全", keys: "/" },
			{ command: "打开工作目录文件补全", keys: "@" },
			{ command: "插入选中补全项", keys: "Tab" },
			{ command: "在补全面板或菜单中移动焦点", keys: "↑ ↓" },
			{ command: "确认选项；发送消息", keys: "Enter" },
			{ command: "在输入框中换行", keys: "Shift + Enter" },
			{ command: "关闭当前浮层；停止当前生成", keys: "Esc" },
		],
	},
	{
		title: "模型偏好",
		items: [{ command: "在模型偏好中调整模型顺序", keys: "Alt + ↑ / ↓" }],
	},
] as const;

export default function ShortcutSettings() {
	return (
		<section
			className="settings-shortcuts-pane"
			aria-label="快捷键列表"
			ref={(node) => {
				if (node) node.tabIndex = -1;
			}}
		>
			{staticShortcutGroups.map((group) => (
				<SettingsSection title={group.title} key={group.title}>
					<div className="settings-flat-list settings-shortcuts">
						{group.items.map((shortcut) => (
							<div className="settings-flat-row" key={shortcut.command}>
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
