/**
 * Cross-Application Multi-Domain Workflow Test (Browser <-> Native Linux Mint GTK3 Desktop)
 *
 * Proves ONE unified AutoBot v2 runtime (`autobotd` + `ui` CLI) operating:
 *   App 1: Real Chrome web portal (with modal occlusion -> 1-turn RepairHint recovery -> form save)
 *   App 2: Real Native Linux Mint GTK3 desktop app (strictly Option B per-process AT-SPI2)
 *          transferring verified data from Chrome into native GTK3 `EditableText`, toggling checkbox,
 *          activating button, and confirming 450ms async save — ALL with ZERO pixel coordinates
 *          and ZERO mouse movement!
 */
import { spawn, execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../..');
const AUTOBOTD_BIN = path.join(REPO_ROOT, 'target/debug/autobotd');
const UI_BIN = path.join(REPO_ROOT, 'target/debug/ui');
const GTK_APP = path.join(REPO_ROOT, 'fixtures/native-gtk-app/app.py');
const CONTENT_JS = fs.readFileSync(path.join(REPO_ROOT, 'extensions/chrome/content.js'), 'utf8');

const PORT = 4179;
const WS_PORT = 9238;
const BASE_URL = `http://127.0.0.1:${PORT}`;

function getGlobalA11y() {
  return execFileSync('gsettings', ['get', 'org.gnome.desktop.interface', 'toolkit-accessibility'], {
    encoding: 'utf8',
  }).trim();
}

function uiJson(sock, args) {
  return JSON.parse(execFileSync(UI_BIN, ['--socket', sock, '--json', ...args], { encoding: 'utf8', timeout: 15000 }));
}

function refTok(n) {
  return `${n.ref.id}@g${n.ref.generation}.e${n.ref.epoch}`;
}

async function main() {
  if (getGlobalA11y() !== 'false') {
    throw new Error('PRECHECK FAILED: global toolkit-accessibility must be false');
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'autobot-crossapp-'));
  const sockPath = path.join(tmpDir, 'autobot.sock');

  // 1. Start local web fixture server
  const webSrv = await new Promise((resolve, reject) => {
    const c = spawn(process.execPath, [path.resolve(__dirname, '../fixture-server/server.mjs')], {
      env: { ...process.env, FIXTURE_PORT: String(PORT) },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    c.stdout.on('data', (d) => {
      if (d.toString().includes('AUTOBOT_FIXTURE_READY')) resolve(c);
    });
    c.on('exit', (code) => reject(new Error(`web server exited ${code}`)));
  });

  // 2. Start Option-B GTK3 native app (unsetting NO_AT_BRIDGE only for this process)
  const gtkEnv = { ...process.env, ACCESSIBILITY_ENABLED: '1', GTK_MODULES: 'gail:atk-bridge' };
  delete gtkEnv.NO_AT_BRIDGE;
  const gtkApp = await new Promise((resolve, reject) => {
    const c = spawn('python3', [GTK_APP], { env: gtkEnv, stdio: ['ignore', 'pipe', 'pipe'] });
    c.stdout.on('data', (d) => {
      if (d.toString().includes('AUTOBOT_GTK_FIXTURE_READY')) resolve(c);
    });
    c.on('exit', (code) => reject(new Error(`GTK app exited ${code}`)));
  });
  await new Promise((r) => setTimeout(r, 500));

  // 3. Start unified autobotd (X11 + AT-SPI2 + Chrome WS bridge ALL active!)
  const daemon = await new Promise((resolve, reject) => {
    const c = spawn(
      AUTOBOTD_BIN,
      ['--foreground', '--socket', sockPath, '--chrome-ws-port', String(WS_PORT)],
      { stdio: ['ignore', 'pipe', 'pipe'] }
    );
    const onD = (d) => {
      if (d.toString().includes('autobotd ready')) resolve(c);
    };
    c.stdout.on('data', onD);
    c.stderr.on('data', onD);
    c.on('exit', (code) => reject(new Error(`autobotd exited ${code}`)));
  });

  const browser = await chromium.launch({
    executablePath: '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-gpu'],
  });

  try {
    // Check `ui doctor`
    const doc = uiJson(sockPath, ['doctor']);
    if (!doc.daemon_reachable) throw new Error('ui doctor reported daemon unreachable');

    // Reset web portal & open with modal trap active!
    await fetch(`${BASE_URL}/api/reset`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ config: { saveDelayMs: 120 } }),
    });
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    await page.goto(BASE_URL, { waitUntil: 'networkidle' });
    await page.addScriptTag({ content: CONTENT_JS });
    await page.evaluate(
      async ({ wsUrl }) => {
        await window.__autobotConnectWs(wsUrl, 'tab_cross');
      },
      { wsUrl: `ws://127.0.0.1:${WS_PORT}` }
    );
    await new Promise((r) => setTimeout(r, 100));

    // Trigger modal occlusion in browser first
    const openModal = uiJson(sockPath, ['find', '--surface', 'tab_cross', '--role', 'button', '--name', 'Open Confirmation Modal']).matches[0];
    uiJson(sockPath, ['act', refTok(openModal), '--action', 'activate']);
    await new Promise((r) => setTimeout(r, 80));

    // Step A: Attempt web Save -> blocked by modal -> recover in 1 turn via RepairHint!
    const webSave = uiJson(sockPath, ['find', '--surface', 'tab_cross', '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
    const blocked = uiJson(sockPath, ['act', refTok(webSave), '--action', 'activate']);
    if (blocked.status !== 'rejected_occluded') throw new Error(`Expected occluded, got ${blocked.status}`);
    const modalHint = blocked.repair_hints.find((h) => h.code === 'RESOLVE_OCCLUDING_MODAL');
    if (!modalHint?.suggested_command) throw new Error('Missing modal RepairHint');
    const dismissCmd = modalHint.suggested_command.replace(/^ui /, `"${UI_BIN}" --socket "${sockPath}" `);
    if (spawnSync('bash', ['-c', dismissCmd]).status !== 0) throw new Error('RepairHint modal dismiss failed');
    await new Promise((r) => setTimeout(r, 80));

    // Step B: Update Chrome form & verify persistence
    const projectEmail = 'crossapp-proj-42@example.com';
    const webEmail = uiJson(sockPath, ['find', '--surface', 'tab_cross', '--role', 'textbox', '--name', 'Email']).matches[0];
    const webChk = uiJson(sockPath, ['find', '--surface', 'tab_cross', '--role', 'checkbox', '--name', 'Receive notifications']).matches[0];
    const webChain = `"${UI_BIN}" --socket "${sockPath}" act "${refTok(webEmail)}" --action set_value --value "${projectEmail}" --expect "value=${projectEmail}" && "${UI_BIN}" --socket "${sockPath}" act "${refTok(webChk)}" --action set_checked --value true --expect "checked=true" && "${UI_BIN}" --socket "${sockPath}" act "${refTok(webSave)}" --action activate --expect "text:Changes persisted" --timeout 3000`;
    const webRun = spawnSync('bash', ['-c', webChain], { encoding: 'utf8' });
    if (webRun.status !== 0) throw new Error(`Web chain failed: ${webRun.stdout} ${webRun.stderr}`);

    // Read back verified email from AutoBot's ledger (not from server API!)
    const verifiedWebEmail = uiJson(sockPath, ['find', '--surface', 'tab_cross', '--role', 'textbox', '--name', 'Email']).matches[0].value.value;
    if (verifiedWebEmail !== projectEmail) throw new Error(`Ledger email mismatch: ${verifiedWebEmail}`);
    console.log(`[PASS] App 1 (Chrome): modal recovered via RepairHint, saved & read back "${verifiedWebEmail}"`);

    // Step C: Transfer value into Native Linux Mint GTK3 App via AT-SPI2 EditableText + Action!
    const gtkEntry = uiJson(sockPath, ['find', '--role', 'textbox', '--name', 'Project Name']).matches[0];
    if (!gtkEntry) throw new Error('Could not find native GTK3 textbox "Project Name" via AT-SPI2');
    const setGtkRes = uiJson(sockPath, [
      'act',
      refTok(gtkEntry),
      '--action',
      'set_value',
      '--value',
      verifiedWebEmail,
      '--expect',
      `value=${verifiedWebEmail}`,
      '--timeout',
      '3000',
    ]);
    if (setGtkRes.status !== 'ui_confirmed' || setGtkRes.executor !== 'at_spi') {
      throw new Error(`Native GTK3 EditableText set_value failed: ${JSON.stringify(setGtkRes)}`);
    }
    console.log(`[PASS] App 2 (GTK3 EditableText): set "Project Name" = "${verifiedWebEmail}" via ${setGtkRes.executor} (zero keystrokes, ${setGtkRes.duration_ms}ms)`);

    // Step D: Chain GTK3 checkbox + Apply button + Delayed Save button in bash `&&`!
    const gtkChk = uiJson(sockPath, ['find', '--role', 'checkbox', '--name', 'Enable Native Telemetry']).matches[0];
    const gtkApply = uiJson(sockPath, ['find', '--role', 'button', '--name', 'Apply Native Action']).matches[0];
    const gtkDelay = uiJson(sockPath, ['find', '--role', 'button', '--name', 'Trigger Delayed Save']).matches[0];
    const gtkChain = `"${UI_BIN}" --socket "${sockPath}" act "${refTok(gtkChk)}" --action set_checked --value true --expect "text:Telemetry ON" && "${UI_BIN}" --socket "${sockPath}" act "${refTok(gtkApply)}" --action activate --expect "text:Applied #1" && "${UI_BIN}" --socket "${sockPath}" act "${refTok(gtkDelay)}" --action activate --expect "text:Delayed Save Complete"`;
    const gtkRun = spawnSync('bash', ['-c', gtkChain], { encoding: 'utf8' });
    if (gtkRun.status !== 0) throw new Error(`GTK3 bash && chain failed: ${gtkRun.stdout} ${gtkRun.stderr}`);
    console.log('[PASS] App 2 (GTK3 Action chain): checkbox ON -> Applied #1 -> Delayed Save Complete via bash `&&`');

    // Step E: Independent verification of both apps + Option B invariant
    const srvState = await (await fetch(`${BASE_URL}/api/state`)).json();
    if (srvState.email !== projectEmail || srvState.notifications !== true || srvState.saveCount !== 1) {
      throw new Error(`Web server ground truth mismatch: ${JSON.stringify(srvState)}`);
    }
    const gtkEntryAfter = uiJson(sockPath, ['find', '--role', 'textbox', '--name', 'Project Name']).matches[0];
    if (gtkEntryAfter.value.value !== projectEmail) {
      throw new Error(`GTK3 readback mismatch: ${JSON.stringify(gtkEntryAfter)}`);
    }
    if (getGlobalA11y() !== 'false') {
      throw new Error('VIOLATION: global toolkit-accessibility was modified!');
    }
    console.log('[PASS] Independent cross-app ground truth verified (Chrome server + GTK3 AT-SPI readback + Option B false)');
    console.log('\nCROSS-APP MULTI-DOMAIN WORKFLOW (CHROME <-> LINUX MINT GTK3) PASSED 100%!');
  } finally {
    await browser.close();
    daemon.kill('SIGTERM');
    gtkApp.kill('SIGTERM');
    webSrv.kill('SIGTERM');
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
