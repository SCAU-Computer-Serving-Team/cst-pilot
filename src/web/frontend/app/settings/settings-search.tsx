import { SearchField } from "@heroui/react";
import { Search } from "lucide-react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";

export function SettingsSearch({
	label,
	value,
	onChange,
	onKeyDown,
}: {
	label: string;
	value: string;
	onChange: (value: string) => void;
	onKeyDown?: (event: ReactKeyboardEvent<HTMLInputElement>) => void;
}) {
	return (
		<SearchField aria-label={label} className="settings-search" value={value} onChange={onChange}>
			<SearchField.Group>
				<Search size={16} aria-hidden="true" />
				<SearchField.Input placeholder={`${label}…`} type="search" onKeyDown={onKeyDown} />
			</SearchField.Group>
		</SearchField>
	);
}
