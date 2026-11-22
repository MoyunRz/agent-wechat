import { createReadStream } from 'node:fs';
import { chmod, lstat, mkdir, rm } from 'node:fs/promises';
import { isAbsolute, join } from 'node:path';
import { Transform } from 'node:stream';
import { createGunzip } from 'node:zlib';
import { Parser, extract } from 'tar';

const maxBinaryBytes = 256 * 1024 * 1024;
const maxUiBytes = 128 * 1024 * 1024;
const maxEntries = 20_002;
const maxTarBytes = maxBinaryBytes + maxUiBytes + 32 * 1024 * 1024;

function entryPath(entry) {
  if (entry.header.path?.includes('\\')) throw new Error('Native UI bundle contains an unsafe path');
  const path = entry.type === 'Directory' ? entry.path.replace(/\/$/, '') : entry.path;
  const segments = path.split('/');
  if (!path || path.length > 1024 || segments.length > 32 || /[\\\x00-\x1f\x7f<>:"|?*]/.test(path)
    || segments.some(segment => !segment || segment === '.' || segment === '..' || /[. ]$/.test(segment)
      || /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i.test(segment))) {
    throw new Error('Native UI bundle contains an unsafe path');
  }
  return path;
}

async function inspectArchive(archive, executable) {
  const paths = new Map();
  const parents = new Set();
  let uiBytes = 0;
  let count = 0;
  let hasBinary = false;
  let hasIndex = false;
  let total = 0;
  const source = createReadStream(archive);
  const gzip = createGunzip();
  const limit = new Transform({
    transform(chunk, _encoding, callback) {
      total += chunk.length;
      callback(total > maxTarBytes ? new Error('Native UI bundle exceeds its unpacked size bound') : null, chunk);
    },
  });
  const parser = new Parser({ strict: true, maxMetaEntrySize: 65_536 });
  await new Promise((resolve, reject) => {
    let done = false;
    function fail(error) {
      if (done) return;
      done = true;
      source.destroy();
      gzip.destroy();
      limit.destroy();
      parser.abort(error);
      reject(error);
    }
    for (const stream of [source, gzip, limit, parser]) stream.on('error', fail);
    parser.on('ignoredEntry', () => fail(new Error('Native UI bundle contains unsupported entries')));
    parser.on('entry', entry => {
      try {
        if (!['File', 'OldFile', 'Directory'].includes(entry.type)) throw new Error('Native UI bundle cannot contain links or special files');
        const path = entryPath(entry);
        const key = path.normalize('NFKD').toLowerCase();
        if (paths.has(key)) throw new Error('Native UI bundle contains duplicate paths');
        if (++count > maxEntries) throw new Error('Native UI bundle exceeds its entry bound');
        if (!Number.isSafeInteger(entry.size) || entry.size < 0) throw new Error('Native UI bundle contains an invalid entry size');
        if (entry.type === 'Directory') {
          if (entry.size !== 0 || (path !== 'wechat-ui' && !path.startsWith('wechat-ui/'))) {
            throw new Error('Native UI bundle has an unexpected directory');
          }
        } else if (path === executable) {
          if (entry.size < 1 || entry.size > maxBinaryBytes) throw new Error('Native UI bundle has an invalid executable size');
          hasBinary = true;
        } else if (path.startsWith('wechat-ui/')) {
          uiBytes += entry.size;
          if (uiBytes > maxUiBytes) throw new Error('Native UI bundle exceeds its UI size bound');
          if (path === 'wechat-ui/index.html') hasIndex = entry.size > 0;
        } else throw new Error('Native UI bundle contains an unexpected file');
        for (let parent = key.lastIndexOf('/'); parent !== -1; parent = key.lastIndexOf('/', parent - 1)) {
          const name = key.slice(0, parent);
          if (paths.has(name) && paths.get(name) !== 'Directory') {
            throw new Error('Native UI bundle places a file inside another file');
          }
          parents.add(name);
        }
        if (entry.type !== 'Directory' && parents.has(key)) {
          throw new Error('Native UI bundle replaces a directory with a file');
        }
        paths.set(key, entry.type);
      } catch (error) { fail(error); }
      entry.resume();
    });
    parser.once('end', () => { if (!done) { done = true; resolve(); } });
    source.pipe(gzip).pipe(limit).pipe(parser);
  });
  if (!hasBinary || !hasIndex) throw new Error('Native UI bundle requires its executable and a nonempty wechat-ui/index.html');
}

/** Extract a verified release bundle into a new private directory only. */
export async function extractNativeBundle({ archive, directory, target = { platform: process.platform } }) {
  if (!isAbsolute(archive) || !isAbsolute(directory)) throw new Error('Native UI bundle paths must be absolute');
  const info = await lstat(archive);
  if (!info.isFile() || info.isSymbolicLink() || info.size < 1 || info.size > 512 * 1024 * 1024) {
    throw new Error('Native UI bundle must be a bounded regular archive');
  }
  const executable = target.platform === 'win32' ? 'wx.exe' : 'wx';
  await inspectArchive(archive, executable);
  await mkdir(directory, { mode: 0o700 });
  try {
    await extract({ file: archive, cwd: directory, strict: true, preserveOwner: false,
      noMtime: true, maxDepth: 32, maxMetaEntrySize: 65_536, dmode: 0o755, fmode: 0o644,
      filter(_path, entry) { entry.mode = entry.type === 'Directory' ? 0o755 : 0o644; return true; } });
    await chmod(join(directory, executable), 0o755);
  } catch (error) {
    await rm(directory, { recursive: true, force: true });
    throw error;
  }
  return directory;
}
