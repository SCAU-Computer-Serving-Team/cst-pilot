import { KeyRound } from "lucide-react";
import { useState } from "react";
import { ModelKeyDialog } from "../auth/model-key-dialog";
import type { ModelChoice } from "../data/model-selection";
import { ModelOptionSelect, type ModelSelectOption } from "../shell/model-option-select";
import { focusSettingsStop, querySettingsRouteStops } from "./settings-frame";

const fullId = (model: ModelChoice) => `${model.provider}/${model.id}`;

export function DefaultModelPicker({
	model,
	models,
	busy,
	onSelect,
}: {
	model: ModelChoice;
	models: ModelChoice[];
	busy: boolean;
	onSelect: (model: ModelChoice) => Promise<boolean>;
}) {
	const [query, setQuery] = useState("");
	const [missingKey, setMissingKey] = useState<ModelChoice | null>(null);

	const needle = query.trim().toLocaleLowerCase();
	const ordered = [
		model,
		...models.filter((item) => fullId(item) !== fullId(model) && item.credentialReady),
		...models.filter((item) => fullId(item) !== fullId(model) && !item.credentialReady),
	];
	const matches = ordered.filter((item) =>
		`${item.name} ${item.providerName ?? item.provider} ${fullId(item)}`.toLocaleLowerCase().includes(needle),
	);
	const shown = matches.slice(0, 50);

	const options: ModelSelectOption[] = shown.map((item) => {
		const itemKey = fullId(item);
		const meta = !item.credentialReady
			? "未配置密钥"
			: item.provider === "cstoa"
				? "CSTOA 积分"
				: (item.providerName ?? item.provider);
		return {
			key: itemKey,
			name: item.name,
			meta,
			metaWarning: !item.credentialReady,
		};
	});

	async function select(key: string) {
		const selected = models.find((item) => fullId(item) === key);
		if (!selected || busy) return;
		if (await onSelect(selected)) {
			if (!selected.credentialReady) setMissingKey(selected);
		}
	}

	return (
		<div className="settings-default-model">
			<div className="settings-default-row">
				<span className="settings-default-label cjk">默认模型</span>
				<ModelOptionSelect
					selectedKey={fullId(model)}
					options={options}
					triggerPrimary={model.name}
					triggerMeta={model.provider}
					ariaLabel="选择默认模型"
					menuAriaLabel="默认模型列表"
					disabled={busy}
					searchable
					searchPlaceholder="搜索已启用模型"
					searchQuery={query}
					onSearchChange={setQuery}
					emptyLabel="没有匹配的模型"
					footerHint={matches.length > shown.length ? "输入名称查找更多模型" : undefined}
					menuWidth={440}
					onSelect={(key) => void select(key)}
					onVerticalNav={(dir) => {
						if (dir < 0) {
							document
								.querySelector<HTMLElement>('.settings-nav-link.is-current, .settings-nav-link[tabindex="0"]')
								?.focus();
							return;
						}
						const trigger = document.querySelector<HTMLElement>(".settings-default-row .model-opt-trigger");
						const route = trigger?.closest<HTMLElement>(".settings-route");
						const focusables = querySettingsRouteStops(route);
						const idx = trigger ? focusables.indexOf(trigger) : -1;
						if (idx >= 0) focusSettingsStop(focusables[idx + 1]);
					}}
				/>
			</div>
			{!model.credentialReady && (
				<div className="settings-default-status">
					<span>
						<KeyRound size={14} aria-hidden="true" />
						尚未配置 {model.providerName ?? model.provider} 密钥
					</span>
					<button
						type="button"
						className="settings-inline-action settings-inline-action--primary"
						onClick={() => setMissingKey(model)}
					>
						<span className="cjk">配置密钥</span>
					</button>
				</div>
			)}
			{missingKey && <ModelKeyDialog model={missingKey} onClose={() => setMissingKey(null)} />}
		</div>
	);
}
