import test from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { executableName, supportedTargets } from '../packages/cli/scripts/native-runtime.mjs';
import { bundleName, createNativeBundle } from './native-bundle.mjs';

const exec = promisify(execFile);
async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), 'wx-bundle-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const binary = join(root, 'source-binary');
  const uiDirectory = join(root, 'ui');
  const output = join(root, 'output');
  await mkdir(join(uiDirectory, 'assets'), { recursive: true });
  await writeFile(binary, 'synthetic wx executable');
  await writeFile(join(uiDirectory, 'index.html'), '<html><script src="./assets/chat.js"></script></html>');
  await writeFile(join(uiDirectory, 'assets/chat.js'), 'console.log("synthetic UI")');
  return { root, binary, uiDirectory, output, version: '1.0.0' };
}

test('portable archive places the executable beside the complete production UI', async t => {
  for (const target of [supportedTargets[0], supportedTargets[3]]) {
    const options = await fixture(t);
    const bundle = await createNativeBundle({ ...options, target });
    assert.equal(bundle.name, bundleName(options.version, target));
    assert.equal(bundle.format, 'tar.gz');
    const archive = join(options.output, bundle.name);
    const bytes = await readFile(archive);
    assert.equal(bytes.length, bundle.bytes);
    assert.equal(createHash('sha256').update(bytes).digest('hex'), bundle.sha256);
    const extraction = join(options.root, 'extract');
    await mkdir(extraction);
    await exec('tar', ['-xzf', archive, '-C', extraction], { windowsHide: true });
    assert.equal(await readFile(join(extraction, executableName(target)), 'utf8'), 'synthetic wx executable');
    assert.match(await readFile(join(extraction, 'wechat-ui/index.html'), 'utf8'), /assets\/chat\.js/);
    assert.equal(await readFile(join(extraction, 'wechat-ui/assets/chat.js'), 'utf8'), 'console.log("synthetic UI")');
    await assert.rejects(createNativeBundle({ ...options, target }), /already exists/);
  }
});

test('portable archives require a production index rather than an empty directory', async t => {
  const options = await fixture(t);
  await rm(join(options.uiDirectory, 'index.html'));
  await assert.rejects(createNativeBundle(options), { code: 'ENOENT' });
  await writeFile(join(options.uiDirectory, 'index.html'), '');
  await assert.rejects(createNativeBundle(options), /built index\.html/);
});

test('portable archives reject symlinked UI files', { skip: process.platform === 'win32' }, async t => {
  const options = await fixture(t);
  await symlink(options.binary, join(options.uiDirectory, 'assets/link.js'));
  await assert.rejects(createNativeBundle(options), /links or special files/);
});
