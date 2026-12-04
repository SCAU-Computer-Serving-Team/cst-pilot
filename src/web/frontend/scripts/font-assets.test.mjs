import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { access, readFile } from "node:fs/promises";
import { test } from "node:test";

const sharedFonts = new URL("../../../../assets/fonts/", import.meta.url);
const webStaticFonts = new URL("../../../../agent/home/extensions/web/static/fonts/", import.meta.url);

const EXPECTED_VF_SHA256 = "ad10f878ea1af97d66ec8bd10eb39798784f3a1ee3d5987a570ef6083f941ef3";
const EXPECTED_VF_BYTES = 15_636_088;
const EXPECTED_MONO_REGULAR_SHA256 = "d9a80146bbf2ff23b187316a3e82ee2a2ceab8220267fe09ac150ca46ab2c3bd";
const EXPECTED_MONO_REGULAR_BYTES = 2_491_088;
const EXPECTED_MONO_MEDIUM_SHA256 = "609259fa79a9e08721a2af1e71f7fa3009d374f890372c9d2816994cef683283";
const EXPECTED_MONO_MEDIUM_BYTES = 2_490_820;

function readSfntTableTags(buffer, expectedMagicHex) {
  assert.equal(buffer.subarray(0, 4).toString("hex"), expectedMagicHex);
  const numTables = buffer.readUInt16BE(4);
  const tags = new Set();
  for (let index = 0; index < numTables; index += 1) {
    const offset = 12 + index * 16;
    tags.add(buffer.subarray(offset, offset + 4).toString("ascii"));
  }
  return tags;
}

test("桌面与 Web 共用单文件原版可变字体、等宽字体与 OFL 许可，Web 静态目录不重复拷贝", async () => {
  const bytes = await readFile(new URL("SourceHanSansCN-VF.otf", sharedFonts));
  assert.equal(bytes.length, EXPECTED_VF_BYTES);
  assert.equal(createHash("sha256").update(bytes).digest("hex"), EXPECTED_VF_SHA256);

  const tags = readSfntTableTags(bytes, "4f54544f");
  for (const required of ["CFF2", "fvar", "STAT", "cmap", "name"]) {
    assert.equal(tags.has(required), true, `缺少 OpenType 表 ${required}`);
  }

  for (const [fileName, expectedBytes, expectedSha256] of [
    ["JetBrainsMono-Regular.ttf", 273_900, "a0bf60ef0f83c5ed4d7a75d45838548b1f6873372dfac88f71804491898d138f"],
    ["JetBrainsMono-Medium.ttf", 273_860, "31c92d01a8a08528b718a43addf0ad3df0af2ca4b7b3290a452f70f358e14d3d"],
    ["JetBrainsMonoNLNerdFontMono-Regular.ttf", EXPECTED_MONO_REGULAR_BYTES, EXPECTED_MONO_REGULAR_SHA256],
    ["JetBrainsMonoNLNerdFontMono-Medium.ttf", EXPECTED_MONO_MEDIUM_BYTES, EXPECTED_MONO_MEDIUM_SHA256],
  ]) {
    const monoBytes = await readFile(new URL(fileName, sharedFonts));
    assert.equal(monoBytes.length, expectedBytes);
    assert.equal(createHash("sha256").update(monoBytes).digest("hex"), expectedSha256);
    const monoTags = readSfntTableTags(monoBytes, "00010000");
    for (const required of ["glyf", "head", "cmap", "name", "OS/2"]) {
      assert.equal(monoTags.has(required), true, `${fileName} 缺少 TrueType 表 ${required}`);
    }
  }

  const license = await readFile(new URL("LICENSE.txt", sharedFonts), "utf8");
  assert.match(license, /SIL OPEN FONT LICENSE/);

  const monoLicense = await readFile(new URL("JetBrainsMono-OFL.txt", sharedFonts), "utf8");
  assert.match(monoLicense, /SIL OPEN FONT LICENSE/);

  await assert.rejects(
    access(webStaticFonts),
    { code: "ENOENT" },
    "Web 静态目录不应重复存放字体副本",
  );
});
