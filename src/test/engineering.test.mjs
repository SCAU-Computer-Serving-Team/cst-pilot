import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import ts from '../../src/web/frontend/node_modules/typescript/lib/typescript.js';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const json = async path => JSON.parse(await readFile(join(root, path), 'utf8'));

test('静态检查拒绝无效 MJS、重复 JSON 键和重复 CSS 属性', async t => {
  const biome = join(root, 'src/web/frontend/node_modules/@biomejs/biome/bin/biome');
  const cwd = await mkdtemp(join(process.env.CST_WEB_TEST_TMPDIR || tmpdir(), 'cst-biome-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  await copyFile(join(root, 'biome.json'), join(cwd, 'biome.json'));
  for (const [file, source, valid, rule] of [
    ['src/check/invalid.mjs', 'const value = ;', 'export const value = 1;', /parse/],
    ['src/check/template.mjs', 'console.log("prefix" + process.argv[0]);', `console.log(\`prefix\${process.argv[0]}\`);`, /useTemplate/],
    ['src/web/frontend/invalid.json', '{"key": 1, "key": 2}', '{"key": 1}', /noDuplicateObjectKeys/],
    ['src/web/frontend/app/invalid.css', '.x { color: red; color: blue; }', '.x { color: red; }', /noDuplicateProperties/],
  ]) {
    const path = join(cwd, file);
    await mkdir(dirname(path), { recursive: true });
    const lint = () => spawnSync(process.execPath, [biome, 'lint', file], { cwd, encoding: 'utf8' });
    await writeFile(path, valid);
    const control = lint();
    assert.equal(control.status, 0, control.stderr);
    await writeFile(path, source);
    const result = lint();
    assert.equal(result.status, 1, file);
    assert.match(result.stderr, rule, file);
  }
});

test('直接依赖固定版本，清单与锁文件一致', async () => {
  for (const [manifest, lockfile] of [
    ['src/web/frontend/package.json', 'src/web/frontend/package-lock.json'],
  ]) {
    const pkg = await json(manifest);
    const lock = await json(lockfile);
    if (pkg.engines) assert.deepEqual(pkg.engines, lock.packages[''].engines, `${manifest}: engines`);
    for (const field of ['dependencies', 'devDependencies', 'optionalDependencies']) {
      assert.deepEqual(pkg[field] ?? {}, lock.packages[''][field] ?? {}, `${manifest}: ${field}`);
      for (const [name, version] of Object.entries(pkg[field] ?? {})) {
        assert.match(version, /^\d+\.\d+\.\d+(?:-[\da-zA-Z.-]+)?$/, `${manifest}: ${name}`);
        assert.equal(lock.packages[`node_modules/${name}`]?.version, version, `${lockfile}: ${name}`);
      }
    }
  }
});

test('前端统一使用严格、可直接擦除的 TypeScript 和显式类型规则', async () => {
  const { compilerOptions } = await json('src/web/frontend/tsconfig.json');
  for (const key of ['strict', 'erasableSyntaxOnly', 'noUnusedLocals', 'noUnusedParameters']) {
    assert.equal(compilerOptions[key], true, `src/web/frontend/tsconfig.json: ${key}`);
  }
  const { linter } = await json('biome.json');
  assert.equal(linter.rules.suspicious.noExplicitAny, 'error');
  assert.equal(linter.rules.style.useTemplate, 'error');
});

test('项目 TypeScript 使用顶层导入，不隐藏动态模块依赖', async () => {
  const failures = [];
  async function walk(directory) {
    for (const item of await readdir(directory, { withFileTypes: true })) {
      if (['node_modules', 'static', 'build', '.react-router'].includes(item.name)) continue;
      const file = join(directory, item.name);
      if (item.isDirectory()) await walk(file);
      else if (/\.tsx?$/.test(item.name)) {
        const source = ts.createSourceFile(file, await readFile(file, 'utf8'), ts.ScriptTarget.Latest, true);
        const visit = node => {
          if (ts.isImportTypeNode(node) || (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword)) {
            failures.push(`${relative(root, file)}:${source.getLineAndCharacterOfPosition(node.getStart()).line + 1}`);
          }
          ts.forEachChild(node, visit);
        };
        visit(source);
      }
    }
  }
  await walk(join(root, 'src/web/frontend/app'));
  assert.deepEqual(failures, []);
});
