export function CustomCheckbox({
	checked,
	onChange,
	disabled = false,
	label,
	id,
	className = "",
}: {
	checked: boolean;
	onChange: (next: boolean) => void;
	disabled?: boolean;
	label: string;
	id?: string;
	className?: string;
}) {
	return (
		<input
			id={id}
			type="checkbox"
			aria-label={label}
			checked={checked}
			disabled={disabled}
			className={`custom-checkbox ${className}`.trim()}
			onChange={(event) => {
				if (!disabled) onChange(event.target.checked);
			}}
		/>
	);
}
