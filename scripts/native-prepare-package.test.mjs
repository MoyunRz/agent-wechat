import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { assetName, executableName, manifestName, releaseRepository, supportedTargets, targetFor }
  from '../packages/cli/scripts/native-runtime.mjs';
import { createNativeBundle } from './native-bundle.mjs';
import { prepareNativePackage } from './native-prepare-package.mjs';

const digest = bytes => createHash('sha256').update(bytes).digest('hex');

async function fixture(t, { bundles = true, mismatchedBundle = false } = {}) {
  const directory = await mkdtemp(join(tmpdir(), 'native-prepare-package-test-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const root = join(directory, 'package');
  const uiDirectory = join(directory, 'ui');
  await mkdir(root);
  await mkdir(join(uiDirectory, 'assets'), { recursive: true });
  await writeFile(join(uiDirectory, 'index.html'), '<script src="./assets/chat.js"></script>');
  await writeFile(join(uiDirectory, 'assets', 'chat.js'), 'console.log("synthetic UI");');
  const version = '2.1.0';
  const sourceCommit = 'a'.repeat(40);
  const target = targetFor();
  const targets = [target, ...supportedTargets.filter(item => item !== target)];
  const responses = new Map();
  const assets = [];
  for (const item of targets) {
    const name = assetName(version, item);
    const binary = Buffer.from(`synthetic executable: ${name}`);
    const path = join(directory, name);
    await writeFile(path, mismatchedBundle && item === targets.at(-1) ? Buffer.from('substituted executable') : binary);
    const asset = { ...item, name, bytes: binary.length, sha256: digest(binary) };
    responses.set(name, binary);
    if (bundles) {
      asset.bundle = await createNativeBundle({ binary: path, version, output: directory, uiDirectory, target: item });
      responses.set(asset.bundle.name, await readFile(join(directory, asset.bundle.name)));
    }
    assets.push(asset);
  }
  const manifest = { schemaVersion: 1, version, repository: releaseRepository, sourceCommit,
    sourceTreeDirty: false, assets };
  await writeFile(join(root, 'package.json'), JSON.stringify({ name: '@agent-wechat/cli', version }));
  const previous = 'previous verified manifest\n';
  await writeFile(join(root, 'native-release.json'), previous);
  const requests = [];
  const inspected = [];
  const fetchImpl = async url => {
    const name = url.pathname.split('/').pop();
    requests.push(name);
    if (name === manifestName(version)) return Response.json(manifest);
    assert.ok(responses.has(name), `Unexpected release request: ${name}`);
    return new Response(responses.get(name));
  };
  const inspect = async (path, actualVersion) => {
    assert.equal(actualVersion, version);
    assert.equal(basename(path), executableName());
    assert.deepEqual(await readFile(path), responses.get(assetName(version)));
    inspected.push(path);
  };
  return { options: { root, sourceCommit, fetchOptions: { fetchImpl }, inspect }, root, version,
    manifest, responses, requests, inspected, previous };
}

async function assertTemporaryRemoved(inspected) {
  assert.equal(inspected.length, 1);
  await assert.rejects(stat(dirname(inspected[0])), { code: 'ENOENT' });
}

async function assertUnchangedAfterFailure(value, pattern) {
  await assert.rejects(prepareNativePackage(value.options), pattern);
  assert.equal(await readFile(join(value.root, 'native-release.json'), 'utf8'), value.previous);
  await assertTemporaryRemoved(value.inspected);
}

test('package preparation verifies every executable and UI bundle before embedding the manifest', async t => {
  const value = await fixture(t);
  assert.deepEqual(await prepareNativePackage(value.options), value.manifest);
  assert.deepEqual(value.requests, [manifestName(value.version),
    ...value.manifest.assets.flatMap(asset => [asset.name, asset.bundle.name])]);
  assert.deepEqual(JSON.parse(await readFile(join(value.root, 'native-release.json'), 'utf8')), value.manifest);
  await assertTemporaryRemoved(value.inspected);
});

test('package preparation retains support for binary-only release manifests', async t => {
  const value = await fixture(t, { bundles: false });
  assert.deepEqual(await prepareNativePackage(value.options), value.manifest);
  assert.deepEqual(value.requests, [manifestName(value.version), ...value.manifest.assets.map(asset => asset.name)]);
  await assertTemporaryRemoved(value.inspected);
});

test('a corrupted archive checksum preserves the previous manifest and removes temporary files', async t => {
  const value = await fixture(t);
  const bundle = value.manifest.assets.at(-1).bundle;
  value.responses.set(bundle.name, Buffer.alloc(bundle.bytes));
  await assertUnchangedAfterFailure(value, /SHA-256/);
});

test('a checksum-valid malformed archive cannot replace the embedded manifest', async t => {
  const value = await fixture(t);
  const bundle = value.manifest.assets.at(-1).bundle;
  const bytes = Buffer.from('not a gzip archive');
  bundle.bytes = bytes.length;
  bundle.sha256 = digest(bytes);
  value.responses.set(bundle.name, bytes);
  await assertUnchangedAfterFailure(value, /header|gzip|archive/i);
});

test('a valid bundle cannot substitute an executable different from its raw release asset', async t => {
  const value = await fixture(t, { mismatchedBundle: true });
  await assertUnchangedAfterFailure(value, /SHA-256/);
});
