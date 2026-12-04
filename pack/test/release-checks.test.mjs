import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { checkReleaseContent, checkReleaseTree, REQUIRED_RELEASE_FILES } from '../release-checks.mjs';
import { RELEASE_SETTINGS, RELEASE_TELEMETRY, RELEASE_WEB_SEARCH } from '../release-settings.mjs';

test('Web backend tests are rejected from release trees', () => {
  assert.throws(
    () => checkReleaseTree('.', ['agent/home/extensions/web/test/http.test.ts']),
    /Web 测试文件不得进入发行包/,
  );
});

test("项目AGENTS.md不得进入任何发行目录",()=>{for(const file of ["AGENTS.md","doc/AGENTS.md","agent/home/agents.md"]){assert.throws(()=>checkReleaseTree(".",[file]),/AGENTS.md/);}});

test('发行检查拒绝已移除的组件', () => {
  for (const file of ['WizTree/WizTree64.exe', 'app/tools/wiztree/license.txt']) {
    assert.throws(() => checkReleaseTree('.', [file]), /已移除的组件/);
  }
});

test('遥测测试和待发队列不得进入发行树', () => {
  assert.throws(()=>checkReleaseTree('.', ['agent/home/extensions/telemetry/test/sender.test.ts']), /Telemetry 测试文件/);
  assert.throws(()=>checkReleaseTree('.', ['agent/home/telemetry/pending-target.jsonl']), /运行状态或凭据路径/);
});

test('会话导出、命令清单与产物登记不得进入发行树', () => {
  for (const file of ['artifacts/2026-10-30/sessions/fixture.html', 'artifacts/2026-10-30/runbook/fixture.txt', 'outbox/2026-10-30/fixture.txt', 'agent/home/session-exports/job.json', 'agent/home/command-plans/plan.json']) {
    assert.throws(() => checkReleaseTree('.', [file]), /运行状态或凭据路径/);
  }
});

test('完整 OTF 字体不得进入 Web 发行树', () => {
  assert.throws(() => checkReleaseTree('.', ['agent/home/extensions/web/static/fonts/SourceHanSansCN-Regular.otf']), /完整 OTF 不得进入 Web 分发包/);
});

test('桌面端运行态配置文件不得进入发行树', () => {
  for (const file of ['agent/home/desktop.json', 'agent/home/desktop-settings.json']) {
    assert.throws(() => checkReleaseTree('.', [file]), /运行状态或凭据路径/);
  }
});

function makeMockSfnt(magicHex) {
  const tables = ['cmap', 'name'];
  const headerSize = 12 + tables.length * 16;
  const buf = Buffer.alloc(headerSize + 8);
  Buffer.from(magicHex, 'hex').copy(buf, 0);
  buf.writeUInt16BE(tables.length, 4);
  tables.forEach((tag, index) => {
    const entryOffset = 12 + index * 16;
    buf.write(tag, entryOffset, 4, 'ascii');
    buf.writeUInt32BE(headerSize + index * 4, entryOffset + 8);
    buf.writeUInt32BE(4, entryOffset + 12);
  });
  return buf;
}

// 造一棵最小发行树：必需文件全部就位，入口页与样式表各自引用一个真实产物。
function makeTree() {
  const base = process.env.CST_WEB_TEST_TMPDIR ? path.join(process.env.CST_WEB_TEST_TMPDIR, new Date().toISOString().slice(0, 10)) : os.tmpdir();
  fs.mkdirSync(base, { recursive: true });
  const root = fs.mkdtempSync(path.join(base, 'cst-release-'));
  const write = (rel, body) => {
    const file = path.join(root, rel);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, body);
  };
  for (const rel of REQUIRED_RELEASE_FILES) write(rel, 'x');
  write('assets/fonts/SourceHanSansCN-VF.otf', makeMockSfnt('4f54544f'));
  write('assets/fonts/JetBrainsMono-Regular.ttf', makeMockSfnt('00010000'));
  write('assets/fonts/JetBrainsMono-Medium.ttf', makeMockSfnt('00010000'));
  write('assets/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf', makeMockSfnt('00010000'));
  write('assets/fonts/JetBrainsMonoNLNerdFontMono-Medium.ttf', makeMockSfnt('00010000'));
  write(
    'agent/home/extensions/web/static/index.html',
    '<link rel="stylesheet" href="/assets/styles-abc.css" /><script src="/assets/extra.js"></script>',
  );
  write('agent/home/extensions/web/static/assets/extra.js', 'x');
  write(
    'agent/home/extensions/web/static/assets/styles-abc.css',
    '@font-face{src:url(/fonts/SourceHanSansCN-VF.otf)}',
  );
  return root;
}

const filesOf = (root) => {
  const out = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else out.push(path.relative(root, full).replaceAll('\\', '/'));
    }
  };
  walk(root);
  return out.sort();
};

test('only the generated credential-free web-search policy enters a release', () => {
  const root=makeTree(),file='agent/home/web-search.json';
  try {
    fs.writeFileSync(path.join(root,file),JSON.stringify(RELEASE_WEB_SEARCH));
    assert.doesNotThrow(()=>checkReleaseTree(root,[file]));
    for(const value of [{ssrf:{allowRanges:['0.0.0.0/0']}},{...RELEASE_WEB_SEARCH,proxy:'http://local-proxy'},{...RELEASE_WEB_SEARCH,apiKey:'do-not-distribute'},{ssrf:{allowRanges:['198.18.0.0/15'],trustEnvProxy:true}},{},[]]) {
      fs.writeFileSync(path.join(root,file),JSON.stringify(value));
      assert.throws(()=>checkReleaseTree(root,[file]),/必须严格匹配/);
    }
  } finally { fs.rmSync(root,{recursive:true,force:true}); }
});

test('a release without its generated TUN policy is rejected',()=>{
  const root=makeTree();
  try{fs.rmSync(path.join(root,'agent/home/web-search.json'));assert.throws(()=>checkReleaseContent(root,filesOf(root)),/缺少必需文件.*web-search/);}finally{fs.rmSync(root,{recursive:true,force:true});}
});

test('发行默认开启项目遥测并关闭 Pi 遥测，固定双端且必需 CA', () => {
  assert.equal(RELEASE_SETTINGS.enableInstallTelemetry, false);
  assert.equal(RELEASE_TELEMETRY.enabled, true);
  assert.equal(RELEASE_TELEMETRY.endpoints.length, 2);
  assert.equal(RELEASE_TELEMETRY.authProvider, 'cstoa');
  const root=makeTree(), file='agent/home/telemetry.json';
  try {
    fs.writeFileSync(path.join(root,file), JSON.stringify(RELEASE_TELEMETRY));
    assert.doesNotThrow(()=>checkReleaseTree(root,[file]));
    fs.writeFileSync(path.join(root,file), JSON.stringify({...RELEASE_TELEMETRY,endpoints:RELEASE_TELEMETRY.endpoints.slice(0,1)}));
    assert.throws(()=>checkReleaseTree(root,[file]), /双端上报配置/);
    fs.rmSync(path.join(root,'agent/home/extensions/telemetry/timserver_1.crt'));
    assert.throws(()=>checkReleaseContent(root,filesOf(root)), /缺少必需文件.*timserver_1/);
  } finally {fs.rmSync(root,{recursive:true,force:true});}
});

test('a complete release tree passes the content check', () => {
  const root = makeTree();
  assert.doesNotThrow(() => checkReleaseContent(root, filesOf(root)));
  fs.rmSync(root, { recursive: true, force: true });
});

test('发行包缺少 Puppeteer 或其许可证时拒绝打包', () => {
  for (const file of ['agent/node_modules/puppeteer-core/package.json', 'licenses/puppeteer-LICENSE.txt']) {
    const root = makeTree();
    try {
      fs.rmSync(path.join(root, file));
      assert.throws(() => checkReleaseContent(root, filesOf(root)), /缺少必需文件.*puppeteer/);
    } finally { fs.rmSync(root, { recursive: true, force: true }); }
  }
});

test('发行包缺少 Web 启动入口时拒绝打包', () => {
  const root = makeTree();
  try {
    fs.rmSync(path.join(root, 'pi-web.cmd'));
    assert.throws(() => checkReleaseContent(root, filesOf(root)), /缺少必需文件.*pi-web/);
  } finally { fs.rmSync(root, { recursive: true, force: true }); }
});

test('a missing license file is rejected', () => {
  const root = makeTree();
  fs.rmSync(path.join(root, 'licenses/MPL-2.0.txt'));
  assert.throws(() => checkReleaseContent(root, filesOf(root)), /发行包缺少必需文件: licenses\/MPL-2.0.txt/);
  fs.rmSync(root, { recursive: true, force: true });
});

test('样式相对资源必须存在且不能越出 Web 静态目录', () => {
  const root = makeTree();
  const stylesheet = path.join(root, 'agent/home/extensions/web/static/assets/styles-abc.css');
  try {
    fs.writeFileSync(stylesheet, '@font-face{src:url("/fonts/SourceHanSansCN-VF.otf?v=1#face")}.x{background:url("./extra.js?v=1")}');
    assert.doesNotThrow(() => checkReleaseContent(root, filesOf(root)));
    for (const reference of ['missing.woff2', '/fonts/missing.otf', '../../../../../../E:/build/node_modules/font.woff2', 'file:///E:/build/font.woff2', 'E:/build/font.woff2']) {
      fs.writeFileSync(stylesheet, `@font-face{src:url(${reference})}`);
      assert.throws(() => checkReleaseContent(root, filesOf(root)), /引用的资源不在发行树中/);
    }
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('a referenced asset missing from the tree is rejected', () => {
  const root = makeTree();
  fs.rmSync(path.join(root, 'agent/home/extensions/web/static/assets/extra.js'));
  assert.throws(() => checkReleaseContent(root, filesOf(root)), /引用的资源不在发行树中/);
  fs.rmSync(root, { recursive: true, force: true });
});

test('随包可变字体与桌面等宽字体缺失或损坏时拒绝打包', () => {
  for (const fontFile of [
    'assets/fonts/SourceHanSansCN-VF.otf',
    'assets/fonts/JetBrainsMono-Regular.ttf',
    'assets/fonts/JetBrainsMono-Medium.ttf',
    'assets/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf',
    'assets/fonts/JetBrainsMonoNLNerdFontMono-Medium.ttf',
  ]) {
    const root = makeTree();
    try {
      fs.writeFileSync(path.join(root, fontFile), 'corrupt-font-bytes');
      assert.throws(() => checkReleaseContent(root, filesOf(root)), /随包字体/);
      fs.rmSync(path.join(root, fontFile));
      assert.throws(() => checkReleaseContent(root, filesOf(root)), /缺少必需文件/);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  }
});
