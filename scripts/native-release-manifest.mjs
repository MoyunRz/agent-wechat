#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assetName, inspectBinary, releaseRepository, targetFor, validateManifest } from '../packages/cli/scripts/native-runtime.mjs';
import { createNativeBundle } from './native-bundle.mjs';

export async function generateManifest(binary, version, sourceCommit, sourceTreeDirty = false, { uiDirectory, inspect = inspectBinary } = {}) {
  await inspect(resolve(binary), version);
  const bytes = await readFile(binary);
  const bundle = await createNativeBundle({ binary, version, output: dirname(resolve(binary)), uiDirectory });
  const manifest = { schemaVersion: 1, version, repository: releaseRepository, sourceCommit, sourceTreeDirty,
    assets: [{ name: assetName(version), ...targetFor(), bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex'), bundle }] };
  validateManifest(manifest, version);
  return manifest;
}
if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const [binary, version, sourceCommit, output, dirty, uiDirectory] = process.argv.slice(2);
  if (!binary || !version || !sourceCommit || !output) throw new Error('Usage: native-release-manifest.mjs BINARY VERSION SOURCE_COMMIT OUTPUT [DIRTY] [UI_DIRECTORY]');
  await writeFile(output, `${JSON.stringify(await generateManifest(binary, version, sourceCommit, dirty === 'true', { uiDirectory }), null, 2)}\n`, { flag: 'wx' });
}
