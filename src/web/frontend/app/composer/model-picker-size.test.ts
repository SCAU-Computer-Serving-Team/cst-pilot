import assert from "node:assert/strict";
import { test } from "node:test";
import {
	computeModelPickerHeight,
	computeModelPickerWidth,
	modelDisplayName,
	PICKER_MAX_WIDTH,
	PICKER_MIN_WIDTH,
} from "./model-picker-size.ts";

test("模型选择器随名称变宽，并限制过长的列表项", () => {
	const input = {
		page: "main" as const,
		selectedLabel: "Mini",
		thinkingLabel: "High",
		models: [],
		thinkingLabels: ["High"],
	};
	const compact = computeModelPickerWidth(input);
	const wide = computeModelPickerWidth({ ...input, selectedLabel: "DeepSeek Long Reasoning Display Name" });
	assert.equal(compact, PICKER_MIN_WIDTH);
	assert.ok(wide > compact && wide <= PICKER_MAX_WIDTH);
	assert.equal(
		computeModelPickerWidth({
			...input,
			page: "models",
			models: [{ id: "long", name: "长模型名称".repeat(20), provider: "custom-gateway" }],
		}),
		PICKER_MAX_WIDTH,
	);
});

test("空白显示名回退到模型 ID，列表高度随行数增加", () => {
	assert.equal(modelDisplayName({ id: "deepseek-flash", name: "   " }), "deepseek-flash");
	assert.ok(computeModelPickerHeight("models", 3) > computeModelPickerHeight("models", 1));
});
