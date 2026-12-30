import { SettingsSection } from "../settings/settings-frame";
import { WEB_SHORTCUT_GROUPS } from "../shell/shortcut-registry";

export default function ShortcutSettings() {
	return (
		<section
			className="settings-shortcuts-pane"
			aria-label="快捷键列表"
			ref={(node) => {
				if (node) node.tabIndex = -1;
			}}
		>
			{WEB_SHORTCUT_GROUPS.map((group) => (
				<SettingsSection title={group.title} key={group.title}>
					<div className="settings-flat-list settings-shortcuts">
						{group.items.map((shortcut) => (
							<div className="settings-flat-row" key={shortcut.id}>
								<span className="cjk">{shortcut.command}</span>
								<kbd className="settings-key-kbd">{shortcut.keys}</kbd>
							</div>
						))}
					</div>
				</SettingsSection>
			))}
		</section>
	);
}
