import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { gzipSync } from 'node:zlib';
import { create, Header } from 'tar';
import { extractNativeBundle } from '../scripts/native-bundle.mjs';
import { assetName, bundleName, executableName, installNative, installPath, manifestName,
  resolveNative, supportedTargets, targetFor, validateManifest } from '../scripts/native-runtime.mjs';

const version = '1.2.3';
const target = targetFor();
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const inspect = async () => {};

async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), 'wx-ui-install-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, 'source');
  const artifacts = join(root, 'artifacts');
  await mkdir(join(source, 'wechat-ui', 'assets'), { recursive: true });
  await mkdir(artifacts);
  const binary = Buffer.from('synthetic native executable');
  await writeFile(join(source, executableName()), binary);
  await writeFile(join(source, 'wechat-ui', 'index.html'), '<script src="./assets/chat.js"></script>');
  await writeFile(join(source, 'wechat-ui', 'assets', 'chat.js'), 'console.log("synthetic UI");');
  const archive = join(artifacts, bundleName(version));
  await create({ cwd: source, file: archive, gzip: true, portable: true }, [executableName(), 'wechat-ui']);
  const bytes = await readFile(archive);
  const asset = { ...target, name: assetName(version), bytes: binary.length, sha256: digest(binary),
    bundle: { name: bundleName(version), format: 'tar.gz', bytes: bytes.length, sha256: digest(bytes) } };
  const manifest = { schemaVersion: 1, version, repository: 'thisnick/agent-wechat',
    sourceCommit: 'a'.repeat(40), sourceTreeDirty: false, assets: [asset] };
  await writeFile(join(root, 'package.json'), JSON.stringify({ version, type: 'module' }));
  await writeFile(join(root, 'native-release.json'), JSON.stringify(manifest));
  await writeFile(join(artifacts, manifestName(version)), JSON.stringify(manifest));
  return { root, source, artifacts, archive, bytes, binary, asset, manifest };
}

function craftedArchive(entries) {
  const chunks = [];
  for (const { path, type = 'File', data = 'synthetic', size, linkpath } of entries) {
    const bytes = Buffer.from(data);
    const header = new Header({ path, type, mode: 0o644, size: size ?? (type === 'Directory' ? 0 : bytes.length), linkpath });
    header.encode();
    chunks.push(header.block);
    if (size === undefined && type !== 'Directory') {
      chunks.push(bytes, Buffer.alloc((512 - bytes.length % 512) % 512));
    }
  }
  chunks.push(Buffer.alloc(1024));
  return gzipSync(Buffer.concat(chunks));
}

test('bundle manifests pin the target-specific archive and bounded SHA-256 metadata', async t => {
  const { manifest } = await fixture(t);
  for (const mutation of [bundle => bundle.name = '../bundle.tar.gz', bundle => bundle.sha256 = 'invalid',
    bundle => bundle.bytes = 2 ** 32, bundle => bundle.format = 'zip']) {
    const value = structuredClone(manifest); mutation(value.assets[0].bundle);
    assert.throws(() => validateManifest(value, version), /Invalid native UI bundle/);
  }
});

test('offline installation publishes the executable with its matching production UI', async t => {
  const { root, artifacts, binary } = await fixture(t);
  const destination = await installNative({ root, artifactDir: artifacts, inspect });
  assert.equal(destination, installPath(root, version));
  assert.deepEqual(await readFile(destination), binary);
  assert.match(await readFile(join(dirname(destination), 'wechat-ui', 'index.html'), 'utf8'), /assets\/chat\.js/);
  assert.equal(await resolveNative({ root, inspect }), destination);
  await installNative({ root, artifactDir: artifacts, inspect });
  assert.equal(await resolveNative({ root, inspect }), destination);
});

test('archive corruption and invalid embedded identity preserve the previous runtime and UI', async t => {
  const options = await fixture(t);
  const destination = await installNative({ root: options.root, artifactDir: options.artifacts, inspect });
  await writeFile(options.archive, Buffer.alloc(options.bytes.length));
  await assert.rejects(installNative({ root: options.root, artifactDir: options.artifacts, inspect }), /SHA-256/);
  await writeFile(options.archive, options.bytes);
  await assert.rejects(installNative({ root: options.root, artifactDir: options.artifacts,
    inspect: async () => { throw new Error('wrong identity'); } }), /wrong identity/);
  assert.deepEqual(await readFile(destination), options.binary);
  assert.equal(await resolveNative({ root: options.root, inspect }), destination);
});

test('an archive cannot substitute a different executable under a valid archive checksum', async t => {
  const { root, artifacts, asset, manifest } = await fixture(t);
  manifest.assets[0].sha256 = 'b'.repeat(64);
  await writeFile(join(root, 'native-release.json'), JSON.stringify(manifest));
  await writeFile(join(artifacts, manifestName(version)), JSON.stringify(manifest));
  await assert.rejects(installNative({ root, artifactDir: artifacts, inspect }), /SHA-256/);
  await assert.rejects(readFile(installPath(root, version)), { code: 'ENOENT' });
  assert.equal(asset.bundle.name, bundleName(version));
});

test('offline manifests cannot replace or drop the pinned UI bundle', async t => {
  const { root, artifacts, manifest } = await fixture(t);
  manifest.assets[0].bundle.sha256 = 'b'.repeat(64);
  await writeFile(join(artifacts, manifestName(version)), JSON.stringify(manifest));
  await assert.rejects(installNative({ root, artifactDir: artifacts, inspect }), /differs/);
  delete manifest.assets[0].bundle;
  await writeFile(join(artifacts, manifestName(version)), JSON.stringify(manifest));
  await assert.rejects(installNative({ root, artifactDir: artifacts, inspect }), /differs/);
});

test('network installation downloads the pinned bundle rather than a separate executable', async t => {
  const { root, bytes, asset } = await fixture(t);
  const requests = [];
  const fetchImpl = async url => { requests.push(url.pathname.split('/').pop()); return new Response(bytes); };
  await installNative({ root, fetchOptions: { fetchImpl }, inspect });
  assert.deepEqual(requests, [asset.bundle.name]);
});

test('invocation refuses missing or mismatched UI without downloading', async t => {
  const { root, artifacts } = await fixture(t);
  const path = await installNative({ root, artifactDir: artifacts, inspect });
  await writeFile(join(dirname(path), '.ui-bundle.json'), '{}');
  await assert.rejects(resolveNative({ root, inspect }), /UI bundle is missing or mismatched/);
  await installNative({ root, artifactDir: artifacts, inspect });
  await rm(join(dirname(path), 'wechat-ui', 'index.html'));
  await assert.rejects(resolveNative({ root, inspect }), /No download occurs/);
});

test('extraction supports each target layout but never overwrites an existing directory', async t => {
  const { root, archive } = await fixture(t);
  const directory = join(root, 'extracted');
  await extractNativeBundle({ archive, directory });
  await assert.rejects(extractNativeBundle({ archive, directory }), { code: 'EEXIST' });
  const foreign = supportedTargets.find(item => (item.platform === 'win32') !== (target.platform === 'win32'));
  await assert.rejects(extractNativeBundle({ archive, directory: join(root, 'foreign'), target: foreign }), /unexpected file/);
});

test('extraction rejects links, traversal, duplicate paths, special files and oversized entries', async t => {
  const { root } = await fixture(t);
  const binary = { path: executableName() };
  const index = { path: 'wechat-ui/index.html' };
  const attacks = [
    { path: '../outside' }, { path: '/outside' }, { path: 'wechat-ui/../outside' },
    { path: 'wechat-ui\\outside' }, { path: 'wechat-ui/NUL.txt' },
    { path: 'wechat-ui/link', type: 'SymbolicLink', linkpath: '../../outside' },
    { path: 'wechat-ui/link', type: 'Link', linkpath: executableName() },
    { path: 'wechat-ui/fifo', type: 'FIFO', data: '' },
    { path: 'wechat-ui/INDEX.HTML' }, { path: 'wechat-ui/large', size: 129 * 1024 * 1024 },
  ];
  for (const [position, attack] of attacks.entries()) {
    const archive = join(root, `invalid-${position}.tar.gz`);
    const directory = join(root, `invalid-${position}`);
    await writeFile(archive, craftedArchive([binary, index, attack]));
    await assert.rejects(extractNativeBundle({ archive, directory }), `attack ${position}: ${attack.path}`);
    await assert.rejects(readFile(join(directory, executableName())), { code: 'ENOENT' });
  }
});

test('extraction requires a nonempty production entry point', async t => {
  const { root } = await fixture(t);
  const archive = join(root, 'empty-index.tar.gz');
  await writeFile(archive, craftedArchive([{ path: executableName() }, { path: 'wechat-ui/index.html', data: '' }]));
  await assert.rejects(extractNativeBundle({ archive, directory: join(root, 'empty-index') }), /nonempty/);
});
