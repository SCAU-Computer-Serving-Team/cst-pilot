// 颜色常量子集测试
// 扫描 cst-pilot-desktop.pen 与 cst-pilot-web.pen 中出现的全部颜色常量，断言每个都满足以下二者之一：
//   1. 在 cst-pilot-colors.pen 中定义（12 步色阶、语义色、首页 Blue hour 色表等）；
//   2. 在下方 EXCEPTIONS 清单中，且带有出处（DESIGN.md 例外章节等）。
// 新增颜色时：优先取色阶画布已定义的步；确需新色时在 EXCEPTIONS 登记出处。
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
const colorsPenPath = path.join(root, "design/cst-pilot-colors.pen");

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

function count(colors) {
  const map = new Map();
  for (const c of colors) map.set(c, (map.get(c) ?? 0) + 1);
  return map;
}

/**
 * 例外清单：key = 大写 hex（不带 #），value = 出处。
 * 只收录「不在色阶画布中、但被设计文档明文允许」的颜色。
 */
const EXCEPTIONS = {
  // DESIGN.md「聊天页浅色例外」：聊天页用无色偏灰白，不取 12 步中性色阶
  "202020": "DESIGN.md 聊天页浅色例外 · 正文",
  "646464": "DESIGN.md 聊天页浅色例外 · 次要文字（卡片文字统一降一档）",
  "F6F6F6": "DESIGN.md 聊天页浅色例外 · 页面底色/原文块灰底",
  "FCFCFC": "DESIGN.md 错误与退出 · 无色偏近白组件底色",
  "F0F0F0": "DESIGN.md 聊天页浅色例外 · 弱边框/调用语句片",
  "E5E5E5": "DESIGN.md 聊天页浅色例外 · 边框",
  "EAEAEA": "DESIGN.md 聊天页浅色例外 · 悬停/选中底色",
  "D5D5D5": "登录卡片输入框描边（聊天页例外灰体系内）",
  "F5F6F8": "主页侧栏底色 light-sidebar（DESIGN.md colors）",
  // DESIGN.md「特殊工具内嵌组件」：基板面色、描边与投影
  "0F1517": "DESIGN.md 特殊工具内嵌组件 · 深色纯色面色",
  "FAFAFA": "DESIGN.md 特殊工具内嵌组件 · 浅色面色 0%",
  "F9F9F9": "DESIGN.md 特殊工具内嵌组件 · 浅色面色 8%",
  "F7F7F7": "DESIGN.md 特殊工具内嵌组件 · 浅色面色 50%",
  "F5F5F5": "DESIGN.md 特殊工具内嵌组件 · 浅色面色 100%",
  "1C272C": "DESIGN.md 特殊工具内嵌组件 · 深色面色 0%",
  "192328": "DESIGN.md 特殊工具内嵌组件 · 深色面色 8%",
  "161F24": "DESIGN.md 特殊工具内嵌组件 · 深色面色 50%",
  "ECECEC": "DESIGN.md 特殊工具内嵌组件 · 浅色边缘 0%",
  "3B484E": "DESIGN.md 特殊工具内嵌组件 · 深色边缘 0%",
  "2D373C": "DESIGN.md 特殊工具内嵌组件 · 深色边缘 48%",
  "242D32": "DESIGN.md 特殊工具内嵌组件 · 深色边缘 100%",
  // DESIGN.md「会话导出」：预览文档与工作区的区域边界
  "8A8A8A": "DESIGN.md 会话导出 · 浅色预览文档边框",
  "77838A": "DESIGN.md 会话导出 · 深色预览文档边框",
  // DESIGN.md colors 记录的产品色，色阶画布未收录
  "465A9F": "DESIGN.md light-send · 发送/登录/进度弧强调色（Blue hour 深段）",
  "161C4A": "登录深色 AIR 底色（asset/blue-hour-air-dark-palette.png 色表）",
  // 既有帧 context 记录的深色体系取值
  "E0E0E0": "聊天工作台 HeroUI 表格行描边（主画布既有元件）",
  // doc/rust/plan/9.desktop.md「设计变量与主题」：cst-pilot-desktop.pen 浮层玻璃与遮罩变量
  "18181C": "桌面端浮层玻璃与弹窗底色 $bg-glass / $bg-modal（dark）",
  "111114": "桌面端模态遮罩底色 $bg-scrim（light）",
  "040406": "桌面端模态遮罩底色 $bg-scrim（dark）",
  // cst-pilot-desktop.pen「00G · 应用图标定稿与品牌视觉」（om887）：品牌图标展示台与阳极黑瓷材质色
  "0C0D10": "om887 品牌图标展示台深色底板",
  "141518": "om887 阳极黑瓷图标底色",
  "141519": "om887 品牌图标展示台卡片底色",
  "16171B": "om887 阳极黑瓷图标渐变色",
  "5F636B": "om887 品牌图标展示台次要标注文字",
  "9BA3B4": "om887 阳极黑瓷图标金属高光描边",
  "F4F5F7": "om887 品牌图标展示台浅色底板",
  "F7F8FA": "om887 品牌图标展示台浅色卡片底色",
  // doc/rust/plan/10.tui.md「深色语义色映射」与 cst-pilot-desktop.pen 页 IoYJe（VjKKh）用户定稿色
  "252630": "IoYJe VjKKh 终端用户消息通栏底色（深蓝灰）",
  "FFED8A": "IoYJe VjKKh 终端用户消息文字与队列高亮色（淡浅黄）",
  // ADR-043 与 cst-pilot-desktop.pen 页 IoYJe（ke7KW）：上游 pi-TUI dark.json 思考强度 7 档配色
  "6C767B": "ADR-043 / IoYJe ke7KW 思考强度 off（上游 pi-TUI dark.json）",
  "68808D": "ADR-043 / IoYJe ke7KW 思考强度 minimal（上游 pi-TUI dark.json）",
  "5489A4": "ADR-043 / IoYJe ke7KW 思考强度 low（上游 pi-TUI dark.json）",
  "6185CC": "ADR-043 / IoYJe ke7KW 思考强度 medium（上游 pi-TUI dark.json）",
  "9776E5": "ADR-043 / IoYJe ke7KW 思考强度 high（上游 pi-TUI dark.json）",
  "DE54C1": "ADR-043 / IoYJe ke7KW 思考强度 xhigh（上游 pi-TUI dark.json）",
  "FE5462": "ADR-043 / IoYJe ke7KW 思考强度 max（上游 pi-TUI dark.json）",
};

test("界面画布的颜色常量是色阶画布定义色与登记例外的子集", () => {
  const palette = new Set(extractColors(readFileSync(colorsPenPath, "utf8")));

  for (const penPath of penPaths) {
    const used = count(extractColors(readFileSync(penPath, "utf8")));
    const unknown = [...used.entries()]
      .filter(([c]) => !palette.has(c) && !(c in EXCEPTIONS))
      .sort((a, b) => b[1] - a[1]);

    const lines = unknown.map(
      ([c, n]) => `  #${c} ×${n}（色阶画布无此色，EXCEPTIONS 无登记）`,
    );
    assert.equal(
      unknown.length,
      0,
      `${path.basename(penPath)} 发现 ${unknown.length} 个未登记颜色：\n${lines.join("\n")}\n` +
        `处理：取色阶画布已有步替换，或在 EXCEPTIONS 中登记出处。`,
    );
  }
});
