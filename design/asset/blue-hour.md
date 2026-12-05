# Blue hour 背景来源与授权

`blue-hour.glsl` 为主页动态背景着色器，配套 `blue-hour-palette.png`、`blue-hour-dark-palette.png` 色表及无 WebGL 时的 `blue-hour.css` 降级实现。停帧、减少动态与静态回退规则见 [DESIGN.md](../../DESIGN.md#2-视觉定调字体与着色器边界)，具体参数以 `.pen` 画布与着色器源码为准。

## 来源

- 工具：[FeralUI Gradient Builder](https://feralui.dev/gradients)（作者 Sarthak Navalekar）。
- 参考类型：`PRISM2 / slant / expand`（原站为 Canvas 2D 实现，本目录着色器为独立 GLSL 实现）。

## 授权边界

[网站条款](https://feralui.dev/terms)仅明确已发布包采用 MIT，未对 Gradient Builder 演示提供明确开源许可。本目录仅保留独立实现与来源记录，不将原站打包代码纳入仓库，也不将演示代码标为 MIT。
