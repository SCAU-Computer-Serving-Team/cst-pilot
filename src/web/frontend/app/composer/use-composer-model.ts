import { useEffect, useRef, useState } from "react";
import type { ModelKeyDialogReason } from "../auth/model-key-dialog";
import { anyModelConfigured, claimMissingKeyPrompt } from "../auth/model-key-prompt";
import { apiJson } from "../data/api";
import { type ModelChoice, type ModelSelectionPayload, refreshManualSelection } from "../data/model-selection";
import { type Model, useGlobalEvents } from "../data/web-state";
import { scopedModels } from "./scoped-models";

export function useComposerModel({
	sessionId,
	canSend,
	refreshUsage,
	setError,
}: {
	sessionId?: string;
	canSend: boolean;
	refreshUsage: () => void;
	setError: (error: string) => void;
}) {
	const [models, setModels] = useState<Model[]>([]);
	const [enabled, setEnabled] = useState<string[] | null>(null);
	const [selected, setSelected] = useState<ModelChoice | null>(null);
	const manualHomeModel = useRef(false);
	const initialKeyPrompt = useRef(false);
	const [missingKey, setMissingKey] = useState<{ model: ModelChoice; reason: ModelKeyDialogReason } | null>(null);
	const [thinking, setThinking] = useState("off");
	const [thinkingLevels, setThinkingLevels] = useState<string[]>([]);
	const [modelRevision, setModelRevision] = useState(0);
	const sawStreamError = useRef(false);
	useGlobalEvents((name, event) => {
		if (name === "error") {
			sawStreamError.current = true;
			return;
		}
		if (name === "open") {
			if (sawStreamError.current) {
				sawStreamError.current = false;
				setModelRevision((value) => value + 1);
			}
			return;
		}
		if (name === "reset") {
			sawStreamError.current = false;
			setModelRevision((value) => value + 1);
			return;
		}
		if (name !== "state") return;
		try {
			const data = JSON.parse(event?.data ?? "null");
			if (data?.type === "auth_changed" || data?.type === "models_changed" || data?.type === "settings_changed")
				setModelRevision((value) => value + 1);
		} catch {
			/* 后续重连重新读取。 */
		}
	}, canSend);
	// biome-ignore lint/correctness/useExhaustiveDependencies: 全局登录和 scoped 事件通过版本号重新读取同一接口
	useEffect(() => {
		const controller = new AbortController();
		let active = true;
		apiJson<
			ModelSelectionPayload & {
				thinkingLevels?: string[];
			}
		>(`/api/models${sessionId ? `?sessionId=${encodeURIComponent(sessionId)}` : ""}`, { signal: controller.signal })
			.then((data) => {
				if (active) {
					setModels(data.models);
					setEnabled(data.enabled);
					setSelected((current) => refreshManualSelection(current, data, !sessionId && manualHomeModel.current));
					if (!initialKeyPrompt.current && canSend && data.selected) {
						initialKeyPrompt.current = true;
						// 只在完全没有配置模型时自动提示，且通过服务端接口在三端共享 24 小时冷却窗口。
						const candidate = data.selected;
						if (candidate.catalogPresent && !anyModelConfigured(data.catalog)) {
							void claimMissingKeyPrompt({
								catalog: data.catalog,
								signal: controller.signal,
							}).then((claimed) => {
								if (active && claimed && !anyModelConfigured(data.catalog)) {
									setMissingKey((current) => current ?? { model: candidate, reason: "initial" });
								}
							});
						}
					}
					setMissingKey((current) =>
						current &&
						data.catalog.some(
							(model) =>
								model.provider === current.model.provider &&
								model.id === current.model.id &&
								model.credentialReady,
						)
							? null
							: current,
					);
					if (sessionId || !manualHomeModel.current) {
						const levels = data.thinkingLevels?.length ? data.thinkingLevels : ["off"];
						setThinking(
							levels.includes(data.selected?.thinkingLevel ?? "")
								? (data.selected?.thinkingLevel ?? levels[0])
								: levels[0],
						);
						setThinkingLevels(levels);
					}
				}
			})
			.catch((cause: unknown) => {
				if (active && !controller.signal.aborted)
					setError(cause instanceof Error ? cause.message : "模型列表加载失败");
			});
		return () => {
			active = false;
			controller.abort();
		};
	}, [sessionId, modelRevision]);

	const availableThinking = thinkingLevels.length ? thinkingLevels : ["off"];
	const scoped = scopedModels(models, enabled);
	const choices =
		selected && !scoped.some((model) => model.provider === selected.provider && model.id === selected.id)
			? [selected, ...scoped]
			: scoped;
	async function chooseModel(key: string) {
		const choice = scoped.find((item) => `${item.provider}/${item.id}` === key);
		if (!choice) return false;
		try {
			const changed = await apiJson<ModelChoice & { thinkingLevels?: string[] }>("/api/models/select", {
				method: "POST",
				body: { ...(sessionId ? { sessionId } : {}), provider: choice.provider, modelId: choice.id },
			});
			const levels = changed.thinkingLevels?.length ? changed.thinkingLevels : ["off"];
			setThinking(levels.includes(changed.thinkingLevel ?? "") ? (changed.thinkingLevel ?? levels[0]) : levels[0]);
			setThinkingLevels(levels);
			manualHomeModel.current = !sessionId;
			setSelected(changed);
			if (sessionId) refreshUsage();
			setError("");
			return true;
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "无法切换模型");
			return false;
		}
	}
	async function chooseThinking(level: string) {
		try {
			if (sessionId) await apiJson("/api/models/thinking", { method: "POST", body: { sessionId, level } });
			setThinking(level);
			if (!sessionId) manualHomeModel.current = true;
			setError("");
			return true;
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : "无法调整思考强度");
			return false;
		}
	}
	async function ensureCredentials(): Promise<ModelChoice | null> {
		const data = await apiJson<ModelSelectionPayload>(
			`/api/models${sessionId ? `?sessionId=${encodeURIComponent(sessionId)}` : ""}`,
		);
		const model = refreshManualSelection(selected, data, !sessionId && manualHomeModel.current);
		setSelected(model);
		if (!model?.catalogPresent) throw new Error("所选模型不在目录中，请手动选择模型。");
		if (!model.credentialReady) {
			setMissingKey({ model, reason: "unsent" });
			return null;
		}
		return model;
	}

	return {
		selected,
		thinking,
		missingKey,
		setMissingKey,
		availableThinking,
		choices,
		setModelRevision,
		chooseModel,
		chooseThinking,
		ensureCredentials,
	};
}
