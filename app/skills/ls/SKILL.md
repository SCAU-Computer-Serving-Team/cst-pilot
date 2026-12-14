---
name: ls
description: ls 目录直接子项大小浏览，按体积倒序查看子目录与文件。Use when 已知大目录路径需要下钻查看具体子目录或文件占用。
---

# ls

只读目录直接子项大小工具（必填 `path`，可选 `top` 默认 `20`、上限 `50`），超时上限 215 秒。

- **扫描口径**：管理员本地 NTFS 卷复用或自动重建 `$MFT` 快照并返回 `method: "native-index"`；普通权限、非 NTFS 或索引回退整次走并行遍历并返回 `walk`（跳过链接与云占位目录）。
- **字段判读**：`entries[]` 含 `name`、`type`、`bytes`、`size`、`pct`。无权限项 `bytes: null` 并隐藏工具包敏感路径名；**任一子项不完整时 `totalSize` 为下界且全部 `pct` 置 `null`**。出现 `omitted.unknownCount > 0` 时不可把省略项当小文件；禁止拿不同扫描口径的两次结果直接做精确差分。
