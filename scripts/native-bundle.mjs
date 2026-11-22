#!/usr/bin/env node
// Build a portable executable/UI archive; no services or account data are used.
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmod, copyFile, cp, lstat, mkdir, mkdtemp, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { bundleName, executableName, targetFor } from '../packages/cli/scripts/native-runtime.mjs';

export { bundleName } from '../packages/cli/scripts/native-runtime.mjs';

const exec = promisify(execFile);
const maxUiBytes = 128 * 1024 * 1024;
const maxUiFiles = 10_000;

async function validateUi(directory) {
  const root = await lstat(directory);
  if (!root.isDirectory() || root.isSymbolicLink()) throw new Error('UI bundle source must be a regular directory');
  const index = await lstat(join(directory, 'index.html'));
  if (!index.isFile() || index.isSymbolicLink() || index.size === 0) throw new Error('UI bundle source requires a built index.html');
  let bytes = 0;
  let files = 0;
  async function visit(path) {
    for (const name of await readdir(path)) {
      const entry = join(path, name);
      const info = await lstat(entry);
      if (info.isSymbolicLink() || (!info.isDirectory() && !info.isFile())) {
        throw new Error('UI bundle source cannot contain links or special files');
      }
      if (info.isDirectory()) await visit(entry);
      else {
        bytes += info.size;
        files++;
        if (bytes > maxUiBytes || files > maxUiFiles) throw new Error('UI bundle source exceeds its size or file bound');
      }
    }
  }
  await visit(directory);
}

/** Package one native executable with the production UI at its expected relative path. */
export async function createNativeBundle({ binary, version, output, uiDirectory = resolve('wechat-ui/dist'), target = targetFor() }) {
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version)) throw new Error('A valid release version is required');
  const binaryInfo = await lstat(binary);
  if (!binaryInfo.isFile() || binaryInfo.isSymbolicLink() || binaryInfo.size === 0) throw new Error('Bundle executable must be a regular nonempty file');
  await validateUi(uiDirectory);
  const name = bundleName(version, target);
  const destination = join(resolve(output), name);
  await mkdir(dirname(destination), { recursive: true });
  try { await lstat(destination); throw new Error('Native bundle output already exists'); }
  catch (error) { if (error.code !== 'ENOENT') throw error; }
  const temporary = await mkdtemp(join(tmpdir(), 'wx-native-bundle-'));
  try {
    const executable = executableName(target);
    await copyFile(binary, join(temporary, executable));
    await chmod(join(temporary, executable), 0o755);
    await cp(uiDirectory, join(temporary, 'wechat-ui'), { recursive: true, errorOnExist: true, force: false });
    await exec('tar', ['-czf', destination, '-C', temporary, executable, 'wechat-ui'], {
      windowsHide: true, timeout: 120_000, env: { ...process.env, COPYFILE_DISABLE: '1' },
    });
    const bytes = await readFile(destination);
    return { name, format: 'tar.gz', bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') };
  } catch (error) {
    await rm(destination, { force: true });
    throw error;
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const [binary, version, output, uiDirectory] = process.argv.slice(2);
  if (!binary || !version || !output) throw new Error('Usage: native-bundle.mjs BINARY VERSION OUTPUT [UI_DIRECTORY]');
  console.log(JSON.stringify(await createNativeBundle({ binary: resolve(binary), version, output: resolve(output), uiDirectory: uiDirectory && resolve(uiDirectory) })));
}
