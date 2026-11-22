import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { assetName, manifestName, releaseRepository, supportedTargets, targetFor } from '../packages/cli/scripts/native-runtime.mjs';
import { stageReleaseImageBinary } from './native-image-release.mjs';

async function fixture(t, arch = 'x64', { dirty = false, corrupt = false } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'native-image-release-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const version = '2.1.0';
  const sourceCommit = 'a'.repeat(40);
  const target = targetFor({ platform: 'linux', arch, glibc: '2.36' });
  const binary = Buffer.from(assetName(version, target));
  const assets = supportedTargets.map(item => {
    const name = assetName(version, item);
    return { ...item, name, bytes: Buffer.byteLength(name), sha256: createHash('sha256').update(name).digest('hex') };
  });
  const manifest = Buffer.from(JSON.stringify({ schemaVersion: 1, version, repository: releaseRepository,
    sourceCommit, sourceTreeDirty: dirty, assets }, null, 2) + '\n');
  const requests = [];
  const fetchImpl = async url => {
    const name = url.pathname.split('/').pop();
    requests.push(name);
    if (name === manifestName(version)) return new Response(manifest);
    assert.equal(name, assetName(version, target));
    return new Response(corrupt ? Buffer.alloc(binary.length) : binary);
  };
  return { options: { version, sourceCommit, target, directory: join(root, 'image'), fetchOptions: { fetchImpl } },
    binary, manifest, requests };
}

test('image staging fetches only the matching Linux executable and preserves the attested bytes', async t => {
  for (const arch of ['x64', 'arm64']) {
    const { options, binary, manifest, requests } = await fixture(t, arch);
    await stageReleaseImageBinary(options);
    assert.deepEqual(requests, [manifestName(options.version), assetName(options.version, options.target)]);
    assert.deepEqual(await readFile(join(options.directory, 'manifest.json')), manifest);
    assert.deepEqual(await readFile(join(options.directory, 'wx')), binary);
  }
});

test('wrong source, dirty artifacts and a bad checksum never leave an image context', async t => {
  const wrongSource = await fixture(t);
  await assert.rejects(stageReleaseImageBinary({ ...wrongSource.options, sourceCommit: 'b'.repeat(40) }), /exact clean release commit/);
  assert.equal(wrongSource.requests.length, 1);
  await assert.rejects(stat(wrongSource.options.directory), { code: 'ENOENT' });

  const dirty = await fixture(t, 'x64', { dirty: true });
  await assert.rejects(stageReleaseImageBinary(dirty.options), /exact clean release commit/);
  assert.equal(dirty.requests.length, 1);
  await assert.rejects(stat(dirty.options.directory), { code: 'ENOENT' });

  const corrupt = await fixture(t, 'arm64', { corrupt: true });
  await assert.rejects(stageReleaseImageBinary(corrupt.options), /SHA-256/);
  await assert.rejects(stat(corrupt.options.directory), { code: 'ENOENT' });
});

test('image staging retains the verified UI bundle and refuses mismatched embedded executables', async t => {
  const { createNativeBundle } = await import('./native-bundle.mjs');
  for (const mismatch of [false, true]) {
    const { options, binary, manifest } = await fixture(t);
    const root = join(options.directory, '..');
    const executable = join(root, 'fixture-wx');
    const uiDir = join(root, 'ui');
    await mkdir(uiDir);
    await writeFile(join(uiDir, 'index.html'), '<html>synthetic UI</html>');
    await writeFile(executable, mismatch ? 'different executable' : binary);
    const bundleAsset = await createNativeBundle({ binary: executable, version: options.version,
      output: root, uiDirectory: uiDir, target: options.target });
    const bundle = await readFile(join(root, bundleAsset.name));
    const value = JSON.parse(manifest);
    value.assets.find(asset => asset.name === assetName(options.version, options.target)).bundle = bundleAsset;
    options.fetchOptions = { fetchImpl: async url => {
      const name = url.pathname.split('/').pop();
      if (name === manifestName(options.version)) return Response.json(value);
      if (name === bundleAsset.name) return new Response(bundle);
      assert.equal(name, assetName(options.version, options.target));
      return new Response(binary);
    } };
    if (mismatch) {
      await assert.rejects(stageReleaseImageBinary(options), /SHA-256/);
      await assert.rejects(stat(options.directory), { code: 'ENOENT' });
    } else {
      await stageReleaseImageBinary(options);
      assert.deepEqual(await readFile(join(options.directory, 'bundle.tar.gz')), bundle);
      assert.equal(await readFile(join(options.directory, 'wechat-ui/index.html'), 'utf8'), '<html>synthetic UI</html>');
      assert.deepEqual(await readFile(join(options.directory, 'wx')), binary);
    }
  }
});
