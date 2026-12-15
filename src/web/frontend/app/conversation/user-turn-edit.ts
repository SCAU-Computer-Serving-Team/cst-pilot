export function userTurnEditControls(running: boolean, submitDisabled: boolean, submitting: boolean) {
	return {
		closeEditor: running && !submitting,
		allowSubmit: !running && !submitDisabled && !submitting,
	};
}
