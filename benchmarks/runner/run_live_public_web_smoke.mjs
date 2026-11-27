/**
 * Live Untouched Public Website Smoke Test (https://en.wikipedia.org/wiki/Unix)
 *
 * Mirrors Chrome MV3's CSP-independent transport:
 *   content.js -> page.exposeFunction (outside page CSP, like chrome.runtime.sendMessage)
 *   -> Node native WebSocket -> autobotd -> `ui` CLI!
 */
import { spawn, execFile } from 'node:child_process';
import { promisify } from 'node:util';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const execFileAsync = promisify(execFile);
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../..');
const AUTOBOTD_BIN = path.join(REPO_ROOT, 'target/debug/autobotd');
const UI_BIN = path.join(REPO_ROOT, 'target/debug/ui');
const CONTENT_JS = fs.readFileSync(path.join(REPO_ROOT, 'extensions/chrome/content.js'), 'utf8');

async function uiJson(sock, args) {
  const { stdout } = await execFileAsync(UI_BIN, ['--socket', sock, '--json', ...args], { encoding: 'utf8', timeout: 15000 });
  return JSON.parse(stdout);
}

async function uiText(sock, args) {
  const { stdout } = await execFileAsync(UI_BIN, ['--socket', sock, ...args], { encoding: 'utf8', timeout: 15000 });
  return stdout;
}

function refTok(n) {
  return `${n.ref.id}@g${n.ref.generation}.e${n.ref.epoch}`;
}

async function main() {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'autobot-public-'));
  const sockPath = path.join(tmpDir, 'autobot.sock');
  const wsPort = 9237;

  const daemon = await new Promise((resolve, reject) => {
    const c = spawn(
      AUTOBOTD_BIN,
      ['--foreground', '--socket', sockPath, '--chrome-ws-port', String(wsPort), '--no-x11', '--no-atspi'],
      { stdio: ['ignore', 'pipe', 'pipe'] }
    );
    const onD = (d) => {
      if (d.toString().includes('autobotd ready')) resolve(c);
    };
    c.stdout.on('data', onD);
    c.stderr.on('data', onD);
    c.on('exit', (code) => reject(new Error(`daemon exited ${code}`)));
  });

  const ws = new WebSocket(`ws://127.0.0.1:${wsPort}`);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve);
    ws.addEventListener('error', reject);
  });
  ws.send(JSON.stringify({ type: 'hello', client_id: 'wiki_live_smoke', extension_version: '0.1.0' }));

  const browser = await chromium.launch({
    executablePath: '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-gpu'],
  });

  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });

    await page.exposeFunction('__autobotBridgeSend', (jsonStr) => {
      if (ws.readyState === WebSocket.OPEN) ws.send(jsonStr);
    });
    ws.addEventListener('message', async (ev) => {
      try {
        await page.evaluate((raw) => window.__autobotBridgeReceive?.(raw), String(ev.data));
      } catch {}
    });

    await page.goto('https://en.wikipedia.org/wiki/Unix', { waitUntil: 'domcontentloaded', timeout: 25000 });
    await page.waitForTimeout(400);
    const rawHtmlBytes = Buffer.byteLength(await page.content(), 'utf8');

    await page.addScriptTag({ content: CONTENT_JS });
    await page.evaluate(() => {
      window.__autobotConnectCustomBridge?.('tab_wiki');
    });
    for (let i = 0; i < 40; i++) {
      const st = await uiJson(sockPath, ['status']);
      if (st.tracked_nodes > 0) break;
      await new Promise((r) => setTimeout(r, 100));
    }

    const findSearch = await uiJson(sockPath, ['find', '--surface', 'tab_wiki', '--role', 'textbox', '--name', 'Search Wikipedia', '--fuzzy']);
    const findSearchText = await uiText(sockPath, ['find', '--surface', 'tab_wiki', '--role', 'textbox', '--name', 'Search Wikipedia', '--fuzzy']);
    if (!findSearch.matches.length) {
      throw new Error('Could not find Wikipedia search textbox!');
    }
    const searchNode = findSearch.matches[0];
    const actRes = await uiJson(sockPath, [
      'act',
      refTok(searchNode),
      '--action',
      'set_value',
      '--value',
      'Linux Mint',
      '--expect',
      'value=Linux Mint',
    ]);
    if (actRes.status !== 'ui_confirmed') {
      throw new Error(`Wikipedia search set_value failed: ${JSON.stringify(actRes)}`);
    }

    const inspectInteractive = await uiText(sockPath, ['inspect', '--surface', 'tab_wiki', '--interactive-only']);
    const pullBytes = Buffer.byteLength(findSearchText, 'utf8');
    const inspectBytes = Buffer.byteLength(inspectInteractive, 'utf8');

    console.log('\n=== LIVE PUBLIC WEBSITE SMOKE TEST (en.wikipedia.org/wiki/Unix) ===');
    console.log(`[PASS] Discovered search box on live Wikipedia: ${refTok(searchNode)} ("${searchNode.name}")`);
    console.log(`[PASS] Set value "Linux Mint" -> ${actRes.status} (${actRes.duration_ms}ms)`);
    console.log(
      `[METRIC] Raw HTML: ${rawHtmlBytes} B | Interactive inspect: ${inspectBytes} B (${(rawHtmlBytes / inspectBytes).toFixed(1)}x smaller) | Pull ui_find: ${pullBytes} B (${(rawHtmlBytes / pullBytes).toFixed(0)}x smaller!)`
    );

    fs.writeFileSync(
      path.resolve(__dirname, '../results/live_public_web.json'),
      JSON.stringify(
        {
          url: 'https://en.wikipedia.org/wiki/Unix',
          rawHtmlBytes,
          inspectInteractiveBytes: inspectBytes,
          pullFindBytes: pullBytes,
          searchStatus: actRes.status,
          searchDurationMs: actRes.duration_ms,
        },
        null,
        2
      )
    );
  } finally {
    ws.close();
    await browser.close();
    daemon.kill('SIGTERM');
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
