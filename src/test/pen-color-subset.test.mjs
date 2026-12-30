// 颜色常量子集测试
// 扫描 cst-pilot-desktop.pen 与 cst-pilot-web.pen 中出现的全部颜色常量，断言每个都满足以下二者之一：
//   1. 在 cst-pilot-desktop.pen 顶层 variables 颜色令牌中声明；
//   2. 在下方 EXCEPTIONS 领域专色清单中登记出处（上下文洞察、00G 品牌展示台、IoYJe 终端）。
// 新增颜色时：优先复用顶层语义变量；确需领域专色时在 EXCEPTIONS 登记出处。
// 运行：node --test src/test/pen-color-subset.test.mjs

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const penPaths = [
  "design/cst-pilot-desktop.pen",
  "design/cst-pilot-web.pen",
].map((p) => path.join(root, p));

test("Storybook 浅深主题的静态颜色与桌面画布一致，包含透明度", () => {
  const { variables } = JSON.parse(readFileSync(penPaths[0], "utf8"));
  const storybook = readFileSync(path.join(root, "design/storybook.html"), "utf8");

  for (const mode of ["light", "dark"]) {
    const block = storybook.match(new RegExp(`\\[data-theme="${mode}"\\] \\{([^}]+)\\}`))?.[1];
    assert.ok(block, `缺少 ${mode} 主题`);
    const staticBlock = block.split("/* --- B.")[0];
    const actual = Object.fromEntries(
      Array.from(staticBlock.matchAll(/--([\w-]+):\s*([^;]+);/g), ([, key, value]) => [key, value.toUpperCase()]),
    );
    const expected = Object.fromEntries(
      Object.entries(variables)
        .filter(([, def]) => def.type === "color")
        .map(([key, { value }]) => [
          key,
          (Array.isArray(value) ? value.find((item) => item.theme.mode === mode).value : value).toUpperCase(),
        ]),
    );
    assert.deepEqual(actual, expected, `${mode} 静态颜色与桌面画布不一致`);
  }
});

/** 提取文本中的十六进制颜色。8 位含透明通道：全透明（alpha=00）视为不可见，跳过。 */
function extractColors(text) {
  const found = [];
  const re = /#([0-9a-fA-F]{6,8})\b/g;
  for (const m of text.matchAll(re)) {
    const hex = m[1].toUpperCase();
    if (hex.length === 8) {
      if (hex.slice(6) === "00") continue; // 全透明，不产生视觉颜色
      found.push(hex.slice(0, 6));
    } else {
      found.push(hex);
    }
  }
  return found;
}

function extractVariablePalette(penJson) {
  const palette = new Set();
  for (const def of Object.values(penJson.variables ?? {})) {
    if (def.type !== "color") continue;
    const entries = Array.isArray(def.value) ? def.value : [{ value: def.value }];
    for (const item of entries) {
      for (const hex of extractColors(String(item.value))) {
        palette.add(hex);
      }
    }
  }
  return palette;
}

function count(colors) {
  const map = new Map();
  for (const c of colors) map.set(c, (map.get(c) ?? 0) + 1);
  return map;
}

/**
 * 领域专色例外清单：key = 大写 hex（不带 #），value = 出处。
 * 只收录顶层静态变量之外、被设计规范明文允许的专域色值（洞察数据可视化、00G 品牌展示台、IoYJe 终端）。
 */
const EXCEPTIONS = {
  // 上下文洞察（tKT2C / U1gzHR）与工作台容量条专属数据色板
  "DDECFF": "上下文洞察热力图浅色 1 档与系统前缀浅底",
  "A9D0FF": "上下文洞察热力图浅色 2 档与提示浅描边",
  "77B4FF": "上下文洞察系统前缀浅描边与深色辅助蓝",
  "3493FB": "上下文洞察深色主蓝条与系统前缀文字",
  "2563EB": "上下文洞察浅色工具调用主蓝（AA 达标）",
  "1B85F2": "上下文洞察热力图浅色 3 档",
  "137BE1": "上下文洞察热力图与趋势柱主蓝",
  "0665BE": "上下文洞察浅色高对比蓝墨",
  "4F46E5": "上下文洞察浅色对话历史靛蓝（AA 达标）",
  "6366F1": "上下文洞察浅色思考分类蓝紫",
  "7C3AED": "上下文洞察浅色知识注入紫（AA 达标）",
  "0F766E": "上下文洞察浅色技能分类青碧（AA 达标，与工具执行绿分色）",
  "2DD4BF": "上下文洞察深色技能分类青碧（与工具执行绿分色）",
  "B45309": "上下文洞察浅色压缩回收琥珀墨色（AA 达标）",
  "52525B": "上下文洞察浅色系统提示中性深灰（AA 达标）",
  "3B4EA8": "上下文洞察 Blue Hour 深蓝分类与徽标",
  "7785DE": "上下文洞察深色蓝紫分类与曲线",
  "1C1C26": "上下文洞察深色热力图 0 档（空态底格）",
  "1D3557": "上下文洞察深色热力图 1 档（单调递增蓝阶）",
  "264B80": "上下文洞察深色热力图 2 档（单调递增蓝阶）",
  "305FC0": "上下文洞察深色热力图 3 档（单调递增蓝阶）",
  "4B7BF5": "上下文洞察深色热力图 4 档（峰值亮蓝）",
  "189A4E": "上下文洞察浅色绿分类与对比墨色",
  "20A655": "上下文洞察与容量条工具/技能分类绿",
  "3CB264": "上下文洞察深色绿分类与进度条",
  "DF9520": "上下文洞察与容量条对话历史/警告琥珀",
  "FAEEDF": "上下文洞察浅色琥珀徽标底色",
  "F1D8BB": "上下文洞察浅色琥珀描边",
  "6F4E1F": "上下文洞察与 IoYJe 深色琥珀描边",
  "422F16": "上下文洞察深色琥珀徽标底色",
  "2C2012": "上下文洞察深色琥珀次级底色",
  "FFEAE8": "上下文洞察浅色红徽标底色",
  "FF8A80": "上下文洞察深色红分类墨色",
  "BF091B": "上下文洞察浅色高对比红墨",
  "8B3531": "上下文洞察与 IoYJe 深色红描边",
  "361917": "上下文洞察深色红徽标底色",
  "C5CED2": "上下文洞察浅色次级中性柱/辅线",
  "AAB3B7": "上下文洞察深色次级中性标签",
  "7F888C": "上下文洞察双态中性分类灰",
  "5F676C": "上下文洞察与容量条中性缓存/开销灰",
  "4F575B": "上下文洞察深色中性分隔与刻度",
  // 00G · 应用图标定稿与品牌视觉（om887 / wz2Al）：阳极黑瓷材质与展示台色值
  "0C0D10": "00G 品牌图标展示台深色底板",
  "141518": "00G 阳极黑瓷图标底色",
  "141519": "00G 品牌图标展示台卡片底色",
  "16171B": "00G 阳极黑瓷图标渐变色",
  "5F636B": "00G 品牌图标展示台次要标注文字",
  "71717A": "00G 品牌图标展示台浅态辅助说明文字",
  "727280": "00G 品牌图标展示台深态辅助说明文字",
  "8A8A8E": "00G 品牌图标展示台参数标注文字",
  "9BA3B4": "00G 阳极黑瓷图标金属高光描边",
  "F4F5F7": "00G 品牌图标展示台浅色底板",
  "F7F8FA": "00G 品牌图标展示台浅色卡片底色",
  // IoYJe 内置终端定稿专色与 ADR-043 思考强度 7 档配色
  "252630": "IoYJe VjKKh 终端用户消息通栏底色（深蓝灰）",
  "FFED8A": "IoYJe VjKKh 终端用户消息文字与队列高亮色（淡浅黄）",
  "2E5787": "IoYJe EWBG7 终端命令清单运行态蓝底",
  "30623E": "IoYJe EWBG7 终端命令清单通过态绿底",
  "6C767B": "ADR-043 / IoYJe ke7KW 思考强度 off（上游 pi-TUI dark.json）",
  "68808D": "ADR-043 / IoYJe ke7KW 思考强度 minimal（上游 pi-TUI dark.json）",
  "5489A4": "ADR-043 / IoYJe ke7KW 思考强度 low（上游 pi-TUI dark.json）",
  "6185CC": "ADR-043 / IoYJe ke7KW 思考强度 medium（上游 pi-TUI dark.json）",
  "9776E5": "ADR-043 / IoYJe ke7KW 思考强度 high（上游 pi-TUI dark.json）",
  "DE54C1": "ADR-043 / IoYJe ke7KW 思考强度 xhigh（上游 pi-TUI dark.json）",
  "FE5462": "ADR-043 / IoYJe ke7KW 思考强度 max（上游 pi-TUI dark.json）",
};

test("界面画布的颜色常量是顶层语义变量与登记领域专色的子集", () => {
  const desktopDoc = JSON.parse(readFileSync(penPaths[0], "utf8"));
  const palette = extractVariablePalette(desktopDoc);

  for (const penPath of penPaths) {
    const used = count(extractColors(readFileSync(penPath, "utf8")));
    const unknown = [...used.entries()]
      .filter(([c]) => !palette.has(c) && !(c in EXCEPTIONS))
      .sort((a, b) => b[1] - a[1]);

    const lines = unknown.map(
      ([c, n]) => `  #${c} ×${n}（未在顶层语义变量声明，且 EXCEPTIONS 无登记）`,
    );
    assert.equal(
      unknown.length,
      0,
      `${path.basename(penPath)} 发现 ${unknown.length} 个未登记颜色：\n${lines.join("\n")}\n` +
        `处理：改绑顶层语义变量，或在 EXCEPTIONS 中登记领域专色出处。`,
    );
  }
});
