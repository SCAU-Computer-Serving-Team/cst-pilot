import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { RELEASE_TELEMETRY, RELEASE_WEB_SEARCH } from './release-settings.mjs';

export const sha256 = (data) => crypto.createHash('sha256').update(data).digest('hex');

// 运行态只能出现在测试副本；干净发行树出现这些路径就拒绝打包。
export function checkReleaseTree(root, files) {
  for (const rel of files) {
    if (path.posix.basename(rel).toLowerCase() === 'agents.md') throw new Error(`项目 AGENTS.md 不得进入发行包: ${rel}`);
    if (/^(?:app\/tools\/)?wiztree(?:\/|$)/i.test(rel)) {
      throw new Error(`发行树含已移除的组件: ${rel}`);
    }
    if (/^pi\.exe$/i.test(rel)) {
      throw new Error(`pi.exe 不得位于发行根（应装配为 agent/.runtime/prx.bin）: ${rel}`);
    }
    if (/^agent\/home\/extensions\/(?:web|oauth|telemetry)\/test\//i.test(rel)) {
      const name = {oauth:'OAuth',web:'Web',telemetry:'Telemetry'}[rel.split('/')[3].toLowerCase()];
      throw new Error(`${name} 测试文件不得进入发行包: ${rel}`);
    }
    if (/(^|\/)(\.state|\.git|sessions|\.cache)(\/|$)|^(artifacts|outbox)\/|^agent\/home\/(auth\.json|models\.json|mcp-auth\.json|web-settings\.json|desktop\.json|desktop-settings\.json|device\.json|identity\.json|fff\/|npm\/|telemetry\/|session-exports\/|command-plans\/)|(^|\/)\.env(?:\.|$)/i.test(rel)) {
      throw new Error(`发行树含运行状态或凭据路径: ${rel}`);
    }
    if (/^agent\/home\/extensions\/web\/static\/fonts\/.*\.otf$/i.test(rel)) {
      throw new Error(`完整 OTF 不得进入 Web 分发包: ${rel}`);
    }
    const buffer = fs.readFileSync(path.join(root, rel));
    if (rel.toLowerCase() === 'agent/home/web-search.json' && !isDeepStrictEqual(JSON.parse(buffer.toString('utf8')), RELEASE_WEB_SEARCH)) {
      throw new Error('发行web-search.json必须严格匹配生成的TUN放行策略，禁止复制本机配置');
    }
    if (rel.toLowerCase() === 'agent/home/telemetry.json' && !isDeepStrictEqual(JSON.parse(buffer.toString('utf8')), RELEASE_TELEMETRY)) {
      throw new Error('发行telemetry.json必须严格匹配生成的双端上报配置');
    }
    if (/\b(?:sk-(?:proj-|ant-api\d+-)?[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}|AIza[0-9A-Za-z_-]{30,}|AKIA[0-9A-Z]{16})\b|\beyJ[A-Za-z0-9_-]{15,}\.[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{20,}\b|-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----/.test(buffer.toString('latin1'))) {
      throw new Error(`发行文件含疑似密钥，需人工检查（不回显值）: ${rel}`);
    }
    if (rel.endsWith('.json')) {
      const inspect = (value) => {
        if (!value || typeof value !== 'object') return;
        for (const [key, item] of Object.entries(value)) {
          if (/^(api_?key|access_?token|refresh_?token|token|secret|password|client_?secret|authorization)$/i.test(key) && typeof item === 'string' && item.trim()) {
            throw new Error(`发行 JSON 含非空凭据字段 ${key}: ${rel}`);
          }
          inspect(item);
        }
      };
      inspect(JSON.parse(buffer.toString('utf8')));
    }
  }
}

// Web 静态产物与随包许可证的固定清单。缺失即拒绝打包，避免发行包静默少文件。
const WEB_STATIC = 'agent/home/extensions/web/static';
export const REQUIRED_RELEASE_FILES = [
  'pi.cmd',
  'pi-web.cmd',
  'launcher.ps1',
  'agent/home/APPEND_SYSTEM.md',
  'agent/home/web-search.json',
  'agent/home/telemetry.json',
  'agent/home/extensions/telemetry/index.ts',
  'agent/home/extensions/telemetry/delivery.ts',
'agent/home/extensions/telemetry/environment.ts',
'agent/home/extensions/telemetry/installation.ts',
'agent/home/extensions/telemetry/file-lock.ts',
  'agent/home/extensions/telemetry/timserver_1.crt',
  'agent/home/extensions/runtime/index.ts',
  'agent/home/extensions/runtime/adapter.ts',
  'agent/home/extensions/runtime/owner.ts',
  'agent/home/extensions/runtime/configuration.ts',
  'agent/home/extensions/runtime/model-selection.ts',
  'agent/home/extensions/runtime/package.json',
  'agent/home/extensions/web/server/session/web-settings.ts',
  'agent/node_modules/puppeteer-core/package.json',
  'licenses/puppeteer-LICENSE.txt',
  'LICENSE',
  'CHANGELOG.md',
  'THIRD-PARTY-NOTICES.md',
  'licenses/pi-LICENSE.txt',
  'licenses/MPL-2.0.txt',
  'pwsh/LICENSE.txt',
  'assets/fonts/SourceHanSansCN-VF.otf',
  'assets/fonts/LICENSE.txt',
  'assets/fonts/JetBrainsMono-Regular.ttf',
  'assets/fonts/JetBrainsMono-Medium.ttf',
  'assets/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf',
  'assets/fonts/JetBrainsMonoNLNerdFontMono-Medium.ttf',
  'assets/fonts/JetBrainsMono-OFL.txt',
  `${WEB_STATIC}/index.html`,
  'agent/home/packages/pi-open-tui/LICENSE',
  'agent/home/packages/pi-web-access/LICENSE',
];

// 入口页的静态资源与 CSS url() 均须落在 Web 静态目录内。
const localRefs = (text) =>
  new Set(
    [
      ...[...text.matchAll(/["'(](\/[A-Za-z0-9._/-]+\.(?:js|mjs|css|woff2?|otf|ttf|png|svg|jpg|webp|json))["')]/g)].map(match => match[1]),
      ...[...text.matchAll(/\burl\(\s*["']?([^"')\s]+)["']?\s*\)/g)]
        .map(match => match[1])
        .filter(ref => !/^(?:data:|https?:|\/\/|#)/i.test(ref)),
    ],
  );

function assertParseableSfntFont(root, rel, expectedMagicHex) {
  const buf = fs.readFileSync(path.join(root, rel));
  if (buf.length < 28 || buf.subarray(0, 4).toString('hex') !== expectedMagicHex) {
    throw new Error(`随包字体无法解析或头部损坏: ${rel}`);
  }
  const numTables = buf.readUInt16BE(4);
  if (numTables === 0 || buf.length < 12 + numTables * 16) {
    throw new Error(`随包字体表目录损坏: ${rel}`);
  }
  const tags = new Set();
  for (let i = 0; i < numTables; i += 1) {
    const entryOffset = 12 + i * 16;
    const tag = buf.subarray(entryOffset, entryOffset + 4).toString('ascii');
    const tableOffset = buf.readUInt32BE(entryOffset + 8);
    const tableLength = buf.readUInt32BE(entryOffset + 12);
    if (tableOffset + tableLength > buf.length) {
      throw new Error(`随包字体表越界 (${tag}): ${rel}`);
    }
    tags.add(tag);
  }
  for (const required of ['cmap', 'name']) {
    if (!tags.has(required)) {
      throw new Error(`随包字体缺少必需表 ${required}: ${rel}`);
    }
  }
}

export function checkReleaseContent(root, files) {
  const present = new Set(files);
  for (const rel of REQUIRED_RELEASE_FILES) {
    if (!present.has(rel)) throw new Error(`发行包缺少必需文件: ${rel}`);
  }
  assertParseableSfntFont(root, 'assets/fonts/SourceHanSansCN-VF.otf', '4f54544f');
  assertParseableSfntFont(root, 'assets/fonts/JetBrainsMono-Regular.ttf', '00010000');
  assertParseableSfntFont(root, 'assets/fonts/JetBrainsMono-Medium.ttf', '00010000');
  assertParseableSfntFont(root, 'assets/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf', '00010000');
  assertParseableSfntFont(root, 'assets/fonts/JetBrainsMonoNLNerdFontMono-Medium.ttf', '00010000');
  const read = (rel) => fs.readFileSync(path.join(root, rel), 'utf8');
  const assertRefs = (rel, refs) => {
    for (const ref of refs) {
      const local = decodeURIComponent(ref.split(/[?#]/)[0]);
      if (local.startsWith('/fonts/')) {
        const sharedTarget = path.posix.normalize(`assets${local}`);
        if (!sharedTarget.startsWith('assets/fonts/') || !present.has(sharedTarget)) {
          throw new Error(`${rel} 引用的资源不在发行树中: ${ref}`);
        }
        continue;
      }
      const target = path.posix.normalize(local.startsWith('/') ? `${WEB_STATIC}${local}` : path.posix.join(path.posix.dirname(rel), local));
      if (!target.startsWith(`${WEB_STATIC}/`) || !present.has(target)) throw new Error(`${rel} 引用的资源不在发行树中: ${ref}`);
    }
  };
  const entry = `${WEB_STATIC}/index.html`;
  const entryRefs = localRefs(read(entry));
  if (![...entryRefs].some((ref) => ref.startsWith('/assets/'))) throw new Error('Web 入口页没有引用构建产物');
  assertRefs(entry, entryRefs);
  const styles = files.filter((rel) => rel.startsWith(`${WEB_STATIC}/assets/`) && rel.endsWith('.css'));
  if (styles.length === 0) throw new Error('Web 静态产物缺少样式表');
  for (const rel of styles) assertRefs(rel, localRefs(read(rel)));
}

export function verifyManifest(root, files) {
  const expected = new Map(fs.readFileSync(path.join(root, 'SHA256SUMS'), 'utf8').trim().split(/\r?\n/).map((line) => {
    const match = line.match(/^([a-f0-9]{64}) {2}(.+)$/);
    if (!match) throw new Error('校验清单格式错误');
    return [match[2], match[1]];
  }));
  for (const rel of files) {
    if (rel === 'SHA256SUMS') continue;
    if (expected.get(rel) !== sha256(fs.readFileSync(path.join(root, rel)))) throw new Error(`校验失败或未列入清单: ${rel}`);
    expected.delete(rel);
  }
  if (expected.size) throw new Error(`清单文件缺失: ${[...expected.keys()].join(', ')}`);
}
