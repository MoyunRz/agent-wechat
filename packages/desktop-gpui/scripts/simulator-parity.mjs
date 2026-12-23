#!/usr/bin/env node
// Parallel Phase 3 parity check: drive the GPUI PoC and the React UI against
// the same isolated simulator hub and verify shared login, inbound, send and
// inbound media behavior. Everything runs against a temporary synthetic data
// directory.

import { spawn, spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const packageDir = path.resolve(__dirname, '..');
const repoRoot = path.resolve(packageDir, '..', '..');
const wechatUiDir = path.join(repoRoot, 'wechat-ui');
const wxDevBin =
  process.env.WX_DEV_BIN ??
  path.join(repoRoot, 'packages', 'native-client-rust', 'target', 'debug', 'wx-dev');
const gpuiBin =
  process.env.GPUI_PARITY_BIN ??
  path.join(packageDir, 'target', 'debug', 'agent-wechat-desktop-gpui');
const keepTemp = process.env.PARITY_KEEP === '1';
const artifactsDir = process.env.PARITY_ARTIFACTS_DIR;
const isWindows = process.platform === 'win32';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function requireFile(file, hint) {
  if (!fs.existsSync(file)) {
    throw new Error(`missing ${file}${hint ? `\n${hint}` : ''}`);
  }
}

function readTrimmed(file) {
  return fs.readFileSync(file, 'utf8').trim();
}

async function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = typeof address === 'object' && address ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

function spawnManaged(command, args, options = {}) {
  return spawn(command, args, {
    ...options,
    detached: !isWindows,
  });
}

function signalTree(child, signal) {
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    return;
  }
  try {
    if (!isWindows && child.pid) {
      process.kill(-child.pid, signal);
    } else {
      child.kill(signal);
    }
  } catch {
    try {
      child.kill(signal);
    } catch {
      // The process already exited.
    }
  }
}

async function stopChild(child, signal = 'SIGTERM', timeoutMs = 5000) {
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    return;
  }
  const exited = new Promise((resolve) => child.once('exit', resolve));
  signalTree(child, signal);
  const timedOut = await Promise.race([
    exited.then(() => false),
    sleep(timeoutMs).then(() => true),
  ]);
  if (timedOut) {
    signalTree(child, 'SIGKILL');
    await Promise.race([exited, sleep(1000)]);
  }
}

async function waitUntil(description, predicate, timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const value = await predicate();
      if (value) {
        return value;
      }
    } catch (error) {
      lastError = error;
    }
    await sleep(100);
  }
  const suffix = lastError ? ` (last error: ${lastError.message})` : '';
  throw new Error(`timed out waiting for ${description}${suffix}`);
}

async function postJson(url, token, body) {
  const response = await fetch(url, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${token}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`POST ${url} returned ${response.status}: ${text}`);
  }
  if (!text) {
    return null;
  }
  return JSON.parse(text);
}

function attachLines(stream, onLine) {
  const reader = readline.createInterface({ input: stream });
  reader.on('line', onLine);
  return reader;
}

async function main() {
  if (process.platform !== 'linux') {
    throw new Error('simulator-parity.mjs uses Xvfb and xdotool and runs on Linux only');
  }
  requireFile(
    wxDevBin,
    'Build it with: cargo +1.93.1 build --locked --manifest-path packages/native-client-rust/Cargo.toml -p wechat-simulator --bin wx-dev',
  );
  requireFile(
    gpuiBin,
    'Build it with: cargo +1.100.1 build --locked --manifest-path packages/desktop-gpui/Cargo.toml',
  );
  requireFile(
    path.join(wechatUiDir, 'node_modules', 'vite', 'bin', 'vite.js'),
    'Run: cd wechat-ui && npm ci',
  );
  requireFile(
    path.join(wechatUiDir, 'node_modules', 'playwright', 'package.json'),
    'Run: cd wechat-ui && npm ci',
  );
  if (!isWindows && !fs.existsSync('/usr/bin/xdotool')) {
    throw new Error('missing /usr/bin/xdotool for driving the GPUI window');
  }

  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'wechat-gpui-parity-'));
  const simDataDir = path.join(tempRoot, 'simulator');
  const configPath = path.join(tempRoot, 'desktop.json');
  const xdgData = path.join(tempRoot, 'xdg-data');
  fs.mkdirSync(simDataDir, { recursive: true, mode: 0o700 });
  fs.chmodSync(simDataDir, 0o700);
  fs.mkdirSync(xdgData, { recursive: true });

  const cleanups = [];
  const gpuiLogs = [];
  const gpuiTraces = [];
  const gpuiState = { exited: null };
  const simLogs = [];
  const viteLogs = [];
  const reactErrors = [];
  const viteState = { exited: null };
  const xvfbState = { exited: null };

  try {
    const stamp = Date.now().toString(36);
    const accountId = 'parity';
    const inboundText = `Inbound parity ${stamp}`;
    const reactSendText = `React send parity ${stamp}`;
    const gpuiSendText = `GPUI send parity ${stamp}`;

    // 1. Start the isolated simulator and real hub.
    const simulator = spawnManaged(
      wxDevBin,
      ['dev', '--data-dir', simDataDir, '--reset', '--scenario', 'basic'],
      { stdio: ['ignore', 'pipe', 'pipe'] },
    );
    cleanups.push(() => stopChild(simulator, 'SIGINT', 5000));
    simulator.stderr.on('data', (data) => {
      simLogs.push(data.toString());
    });
    let simReadyResolve;
    let simReadyReject;
    const simReady = new Promise((resolve, reject) => {
      simReadyResolve = resolve;
      simReadyReject = reject;
    });
    let simSettled = false;
    attachLines(simulator.stdout, (line) => {
      if (!simSettled) {
        try {
          const parsed = JSON.parse(line);
          if (parsed.state === 'ready') {
            simSettled = true;
            simReadyResolve(parsed);
            return;
          }
        } catch {
          // Keep non-JSON lines as logs.
        }
      }
      simLogs.push(`${line}\n`);
    });
    simulator.once('error', (error) => {
      if (!simSettled) {
        simSettled = true;
        simReadyReject(error);
      }
    });
    simulator.once('exit', (code, signal) => {
      if (!simSettled) {
        simSettled = true;
        simReadyReject(
          new Error(
            `wx-dev exited before ready (code=${code}, signal=${signal})\n${simLogs.join('')}`,
          ),
        );
      }
    });
    let readyTimer;
    let simInfo;
    try {
      simInfo = await Promise.race([
        simReady,
        new Promise((_, reject) => {
          readyTimer = setTimeout(
            () => reject(new Error(`wx-dev ready timeout\n${simLogs.join('')}`)),
            30000,
          );
        }),
      ]);
    } finally {
      clearTimeout(readyTimer);
    }
    const hubToken = readTrimmed(simInfo.tokenFile);
    const controlToken = readTrimmed(simInfo.controlTokenFile);
    const endpoint = simInfo.endpoint;
    const controlUrl = `http://${simInfo.upstream}/control`;
    const control = (body) => postJson(controlUrl, controlToken, body);

    await postJson(`${endpoint}/v1/accounts`, hubToken, { id: accountId });
    console.log(`simulator hub ready at ${endpoint}`);

    // 2. Start a dedicated virtual display for the GPUI window.
    let display = process.env.DISPLAY;
    if (!isWindows) {
      requireFile('/usr/bin/Xvfb', 'Install Xvfb to run the Linux parity check.');
      const displayNumber = await waitUntil(
        'a free Xvfb display',
        () => {
          for (let number = 120; number < 220; number += 1) {
            if (
              !fs.existsSync(`/tmp/.X${number}-lock`) &&
              !fs.existsSync(`/tmp/.X11-unix/X${number}`)
            ) {
              return number;
            }
          }
          return null;
        },
        1000,
      );
      display = `:${displayNumber}`;
      const xvfb = spawnManaged(
        'Xvfb',
        [display, '-screen', '0', '1280x900x24', '-nolisten', 'tcp', '-ac'],
        { stdio: 'ignore' },
      );
      cleanups.push(() => stopChild(xvfb, 'SIGTERM', 3000));
      xvfb.once('exit', (code, signal) => {
        xvfbState.exited = { code, signal };
      });
      await waitUntil(
        `Xvfb display ${display}`,
        () => {
          if (xvfbState.exited) {
            throw new Error(`Xvfb exited: ${JSON.stringify(xvfbState.exited)}`);
          }
          return fs.existsSync(`/tmp/.X11-unix/X${display.slice(1)}`);
        },
        10000,
      );
    }

    fs.writeFileSync(
      configPath,
      JSON.stringify(
        {
          installationId: 'gpui-parity',
          active: 'local',
          connections: [{ id: 'local', endpoint: `${endpoint}/` }],
        },
        null,
        2,
      ),
    );

    // 3. Launch the GPUI PoC with synthetic trace logging and QR auto-login.
    const gpuiEnv = {
      ...process.env,
      DISPLAY: display,
      AGENT_WECHAT_DESKTOP_CONFIG: configPath,
      GPUI_POC_HUB_TOKEN: hubToken,
      GPUI_POC_QR: '1',
      GPUI_POC_SEND: '1',
      GPUI_POC_VOICE: '1',
      GPUI_POC_TRACE: '1',
      GPUI_POC_NO_TRAY: '1',
      XDG_DATA_HOME: xdgData,
      RUST_BACKTRACE: '1',
    };
    const gpui = spawnManaged(gpuiBin, [], {
      env: gpuiEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    cleanups.push(() => stopChild(gpui, 'SIGTERM', 3000));
    const recordGpuiLine = (line) => {
      if (!line) {
        return;
      }
      gpuiLogs.push(line);
      if (gpuiLogs.length > 4000) {
        gpuiLogs.shift();
      }
      const marker = '[gpui-trace] ';
      const index = line.indexOf(marker);
      if (index >= 0) {
        try {
          gpuiTraces.push(JSON.parse(line.slice(index + marker.length)));
          if (gpuiTraces.length > 2000) {
            gpuiTraces.shift();
          }
        } catch {
          // Ignore malformed trace lines.
        }
      }
    };
    attachLines(gpui.stdout, recordGpuiLine);
    attachLines(gpui.stderr, recordGpuiLine);
    gpui.once('exit', (code, signal) => {
      gpuiState.exited = { code, signal };
    });

    const waitForTrace = async (description, predicate, timeoutMs = 30000) => {
      return waitUntil(
        `GPUI trace: ${description}`,
        () => {
          if (gpuiState.exited) {
            throw new Error(`GPUI exited early: ${JSON.stringify(gpuiState.exited)}`);
          }
          return gpuiTraces.find(predicate) ?? null;
        },
        timeoutMs,
      );
    };

    await waitForTrace(
      'unauthenticated account selected',
      (event) =>
        event.event === 'account' &&
        event.id === accountId &&
        event.authenticated === false,
    );
    const qrUpdate = await waitForTrace(
      'QR image available',
      (event) =>
        event.event === 'login.update' &&
        event.attempt &&
        typeof event.qrBytes === 'number' &&
        event.qrBytes > 0 &&
        event.succeeded === false,
    );
    if (qrUpdate.stage !== 'Waiting for QR scan') {
      throw new Error(`unexpected first QR stage: ${qrUpdate.stage}`);
    }
    await control({ op: 'login', account: accountId, status: 'scanned' });
    await waitForTrace(
      'QR scanned and awaiting approval',
      (event) =>
        event.event === 'login.update' && event.stage === 'Scanned — approve on phone',
    );
    await control({ op: 'login', account: accountId, status: 'approved' });
    await waitForTrace(
      'login succeeded',
      (event) => event.event === 'login.update' && event.succeeded === true,
    );
    await waitForTrace(
      'authenticated account selected',
      (event) =>
        event.event === 'account' &&
        event.id === accountId &&
        event.authenticated === true,
    );
    await waitForTrace(
      'initial thread and message snapshot',
      (event) =>
        event.event === 'snapshot' &&
        event.account === accountId &&
        Array.isArray(event.threads) &&
        event.threads.length > 0 &&
        Array.isArray(event.messages) &&
        event.messages.some((message) => message.body === 'Synthetic conversation ready.'),
      30000,
    );
    await waitForTrace(
      'event stream connected',
      (event) => event.event === 'stream.connected',
    );

    // 4. Start the React Vite dev server against the same hub.
    const vitePort = await freePort();
    const vite = spawnManaged(
      process.execPath,
      [
        path.join(wechatUiDir, 'node_modules', 'vite', 'bin', 'vite.js'),
        '--host',
        '127.0.0.1',
        '--port',
        String(vitePort),
        '--strictPort',
      ],
      {
        cwd: wechatUiDir,
        env: {
          ...process.env,
          WECHAT_UI_HUB_BASE: endpoint,
          WECHAT_UI_HUB_TOKEN: hubToken,
          NO_COLOR: '1',
        },
        stdio: ['ignore', 'pipe', 'pipe'],
      },
    );
    cleanups.push(() => stopChild(vite, 'SIGTERM', 3000));
    attachLines(vite.stdout, (line) => viteLogs.push(line));
    attachLines(vite.stderr, (line) => viteLogs.push(line));
    vite.once('exit', (code, signal) => {
      viteState.exited = { code, signal };
    });
    const viteUrl = `http://127.0.0.1:${vitePort}`;
    await waitUntil(
      'Vite dev server',
      async () => {
        if (viteState.exited) {
          throw new Error(`Vite exited early: ${JSON.stringify(viteState.exited)}`);
        }
        try {
          const response = await fetch(viteUrl);
          return response.ok;
        } catch {
          return false;
        }
      },
      30000,
    );

    // 5. Open the React UI with hub auth and open the synthetic conversation.
    const requireUi = createRequire(path.join(wechatUiDir, 'package.json'));
    const { chromium } = requireUi('playwright');
    const browser = await chromium.launch({
      headless: true,
      args: ['--no-sandbox', '--disable-dev-shm-usage'],
    });
    cleanups.push(async () => {
      try {
        await browser.close();
      } catch {
        // Already closed.
      }
    });
    const context = await browser.newContext({
      viewport: { width: 1280, height: 900 },
    });
    const page = await context.newPage();
    page.on('pageerror', (error) => reactErrors.push(`pageerror: ${error.message}`));
    page.on('console', (message) => {
      if (message.type() === 'error') {
        reactErrors.push(`console: ${message.text()}`);
      }
    });
    await page.goto(`${viteUrl}/?auth=dev`, { waitUntil: 'domcontentloaded' });
    const threadItem = page.locator('button.thread-item', { hasText: 'Mei Chen' }).first();
    await threadItem.waitFor({ state: 'visible', timeout: 30000 });
    await threadItem.click();
    const composer = page.locator('footer.composer textarea');
    await composer.waitFor({ state: 'visible', timeout: 15000 });
    const reactBubble = (text) =>
      page.locator('.message-inner .bubble', { hasText: text }).first();
    await reactBubble('Synthetic conversation ready.').waitFor({
      state: 'visible',
      timeout: 20000,
    });

    // 6. Inbound from the simulator reaches both clients.
    await control({
      op: 'inbound',
      account: accountId,
      peer: 'sim_mei',
      body: inboundText,
    });
    await waitForTrace(
      'GPUI snapshot with simulator inbound message',
      (event) =>
        event.event === 'snapshot' &&
        event.account === accountId &&
        Array.isArray(event.messages) &&
        event.messages.some((message) => message.body === inboundText),
    );
    await reactBubble(inboundText).waitFor({ state: 'visible', timeout: 30000 });

    // 7. Send from React and observe it in GPUI.
    const reactSendAt = Date.now();
    await composer.fill(reactSendText);
    await composer.press('Enter');
    await reactBubble(reactSendText).waitFor({ state: 'visible', timeout: 30000 });
    await waitForTrace(
      'GPUI snapshot with React-sent message',
      (event) =>
        event.event === 'snapshot' &&
        event.account === accountId &&
        Array.isArray(event.messages) &&
        event.messages.some((message) => message.body === reactSendText),
      30000,
    );

    // 8. Inbound media from the simulator renders in both clients.
    await control({
      op: 'receive_media',
      account: accountId,
      peer: 'sim_mei',
      kind: 'image',
    });
    await waitForTrace(
      'GPUI image media ready',
      (event) =>
        event.event === 'media.ready' &&
        event.kind === 'image' &&
        event.slot === 'image' &&
        typeof event.bytes === 'number' &&
        event.bytes > 0,
      30000,
    );
    await page.locator('img.image-content').first().waitFor({
      state: 'visible',
      timeout: 30000,
    });

    await control({
      op: 'receive_media',
      account: accountId,
      peer: 'sim_mei',
      kind: 'file',
    });
    await waitForTrace(
      'GPUI file metadata lookup',
      (event) =>
        event.event === 'media.lookup' &&
        event.slot === 'file' &&
        event.filename === 'simulator-note.txt',
      30000,
    );
    await page
      .locator('.local-file-name', { hasText: 'simulator-note.txt' })
      .first()
      .waitFor({ state: 'visible', timeout: 30000 });

    await control({
      op: 'receive_media',
      account: accountId,
      peer: 'sim_mei',
      kind: 'video',
    });
    await waitForTrace(
      'GPUI video poster ready',
      (event) =>
        event.event === 'media.ready' &&
        event.kind === 'video_poster' &&
        event.slot === 'poster' &&
        typeof event.bytes === 'number' &&
        event.bytes > 0,
      30000,
    );
    // The hub may have proactively cached the full video, in which case React
    // renders a video element instead of the poster button.
    await page
      .locator('[data-mid] video, [data-mid] button.video-poster img')
      .first()
      .waitFor({ state: 'visible', timeout: 30000 });

    await control({
      op: 'receive_media',
      account: accountId,
      peer: 'sim_mei',
      kind: 'voice',
    });
    await waitForTrace(
      'GPUI voice WAV loaded',
      (event) =>
        event.event === 'voice.loaded' &&
        event.contentType === 'audio/wav' &&
        typeof event.bytes === 'number' &&
        event.bytes > 0,
      30000,
    );
    await page.locator('.voice-bubble').first().waitFor({
      state: 'visible',
      timeout: 30000,
    });

    // The hub paces human sends per conversation: a second submission to the
    // same thread within 30 seconds is refused. Wait for the pacing window
    // before sending from GPUI so both clients target the same conversation.
    const remaining = Math.max(0, 31_000 - (Date.now() - reactSendAt));
    if (remaining > 0) {
      console.log(
        `waiting ${(remaining / 1000).toFixed(1)}s for the hub conversation send pacing window`,
      );
      await sleep(remaining);
    }

    // 9. Send from GPUI with real keyboard input and observe it in React.
    const xenv = { ...process.env, DISPLAY: display };
    const xdotool = (args) => {
      const result = spawnSync('xdotool', args, { env: xenv, encoding: 'utf8' });
      if (result.status !== 0) {
        throw new Error(
          `xdotool ${args.join(' ')} failed (${result.status}): ${result.stderr}`,
        );
      }
      return result.stdout;
    };
    let windowId = null;
    await waitUntil(
      'GPUI window',
      () => {
        if (gpuiState.exited) {
          throw new Error(`GPUI exited early: ${JSON.stringify(gpuiState.exited)}`);
        }
        const result = spawnSync(
          'xdotool',
          ['search', '--onlyvisible', '--name', 'Agent WeChat'],
          { env: xenv, encoding: 'utf8' },
        );
        if (result.status !== 0) {
          return null;
        }
        const ids = result.stdout
          .split('\n')
          .map((value) => value.trim())
          .filter(Boolean);
        return ids.length > 0 ? ids[ids.length - 1] : null;
      },
      15000,
    ).then((id) => {
      windowId = id;
    });
    const geometryText = xdotool(['getwindowgeometry', '--shell', windowId]);
    const geometry = Object.fromEntries(
      geometryText
        .split('\n')
        .map((line) => line.trim())
        .filter((line) => line.includes('='))
        .map((line) => {
          const [key, value] = line.split('=');
          return [key, value];
        }),
    );
    const width = Number(geometry.WIDTH ?? 1120);
    const height = Number(geometry.HEIGHT ?? 800);
    if (!Number.isFinite(width) || !Number.isFinite(height) || width < 400 || height < 300) {
      throw new Error(`unexpected GPUI window geometry: ${geometryText}`);
    }
    xdotool(['windowfocus', '--sync', windowId]);
    const clickX = Math.floor(width * 0.45);
    const clickY = height - 28;
    xdotool([
      'mousemove',
      '--sync',
      '--window',
      windowId,
      String(clickX),
      String(clickY),
      'click',
      '1',
    ]);
    await sleep(250);
    xdotool(['type', '--delay', '20', '--', gpuiSendText]);
    await sleep(150);
    xdotool(['key', 'Return']);
    await waitForTrace(
      'GPUI send receipt',
      (event) => event.event === 'send.result' && event.text === gpuiSendText,
      30000,
    );
    await waitForTrace(
      'GPUI snapshot with GPUI-sent message',
      (event) =>
        event.event === 'snapshot' &&
        event.account === accountId &&
        Array.isArray(event.messages) &&
        event.messages.some((message) => message.body === gpuiSendText),
      30000,
    );
    await reactBubble(gpuiSendText).waitFor({ state: 'visible', timeout: 30000 });

    const unexpectedErrors = reactErrors.filter(
      (message) =>
        !message.includes('favicon') &&
        !message.includes('Download the React DevTools') &&
        // The UI probes optional routes (calls, AI settings and similar) that
        // this synthetic hub does not implement and logs the HTTP status.
        !/Failed to load resource: the server responded with a status of (404|409|501)/.test(
          message,
        ),
    );
    if (unexpectedErrors.length > 0) {
      throw new Error(`React page errors:\n${unexpectedErrors.join('\n')}`);
    }

    if (artifactsDir) {
      fs.mkdirSync(artifactsDir, { recursive: true });
      await page.screenshot({
        path: path.join(artifactsDir, 'react-after-parity.png'),
        fullPage: true,
      });
      spawnSync(
        'xwd',
        ['-display', display, '-root', '-out', path.join(artifactsDir, 'gpui-after-parity.xwd')],
        { stdio: 'ignore' },
      );
      fs.writeFileSync(
        path.join(artifactsDir, 'gpui-trace.jsonl'),
        `${gpuiTraces.map((event) => JSON.stringify(event)).join('\n')}\n`,
      );
    }

    console.log(
      JSON.stringify(
        {
          state: 'ok',
          account: accountId,
          checks: {
            qrLogin: true,
            initialConversation: true,
            inboundToBoth: inboundText,
            reactSendToBoth: reactSendText,
            gpuiSendToBoth: gpuiSendText,
            media: {
              image: true,
              fileMetadata: 'simulator-note.txt',
              videoPoster: true,
              voiceWav: true,
            },
          },
        },
        null,
        2,
      ),
    );
  } catch (error) {
    console.error(`Parity check failed: ${error.stack ?? error}`);
    console.error(
      `GPUI trace tail:\n${gpuiTraces
        .slice(-20)
        .map((event) => JSON.stringify(event))
        .join('\n')}`,
    );
    console.error(`GPUI log tail:\n${gpuiLogs.slice(-30).join('\n')}`);
    console.error(`React errors:\n${reactErrors.join('\n')}`);
    console.error(`Vite log tail:\n${viteLogs.slice(-20).join('\n')}`);
    console.error(`Simulator log tail:\n${simLogs.slice(-20).join('')}`);
    console.error(`Temporary data directory: ${tempRoot}`);
    process.exitCode = 1;
  } finally {
    for (const cleanup of cleanups.reverse()) {
      try {
        await cleanup();
      } catch {
        // Best effort cleanup.
      }
    }
    if (!keepTemp && process.exitCode !== 1) {
      fs.rmSync(tempRoot, { recursive: true, force: true });
    } else if (keepTemp || process.exitCode === 1) {
      console.error(`Kept temporary data directory: ${tempRoot}`);
    }
  }
}

main().catch(async (error) => {
  console.error(error.stack ?? error);
  process.exitCode = 1;
});
