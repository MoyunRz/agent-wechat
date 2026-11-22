import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { assetName, validateManifest, verifyBytes } from '../packages/cli/scripts/native-runtime.mjs';
import { generateManifest } from './native-release-manifest.mjs';

test('release manifest keeps the raw executable and records the complete UI archive', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wx-release-manifest-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const version = '1.0.0';
  const binary = join(root, assetName(version));
  const uiDirectory = join(root, 'dist');
  const executable = Buffer.from('synthetic native executable');
  await writeFile(binary, executable);
  await mkdir(uiDirectory);
  await writeFile(join(uiDirectory, 'index.html'), '<html>synthetic production UI</html>');
  let inspected = false;
  const manifest = await generateManifest(binary, version, 'a'.repeat(40), false, {
    uiDirectory,
    inspect: async (path, value) => {
      assert.equal(path, binary);
      assert.equal(value, version);
      inspected = true;
    },
  });
  assert(inspected);
  const asset = validateManifest(manifest, version);
  assert.equal(asset.name, assetName(version));
  assert.equal(asset.bytes, executable.length);
  assert.equal(asset.sha256, createHash('sha256').update(executable).digest('hex'));
  assert.equal(asset.bundle.format, 'tar.gz');
  assert.match(asset.bundle.name, /-bundle\.tar\.gz$/);
  verifyBytes(await readFile(join(root, asset.bundle.name)), asset.bundle);
  assert.deepEqual(await readFile(binary), executable);
});
