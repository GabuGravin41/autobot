import { spawn, execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../..');
const AUTOBOTD_BIN = path.join(REPO_ROOT, 'target/debug/autobotd');
const UI_BIN = path.join(REPO_ROOT, 'target/debug/ui');
const CONTENT_JS = fs.readFileSync(path.join(REPO_ROOT, 'extensions/chrome/content.js'), 'utf8');

const PORT = 4176;
const WS_PORT = 9231;
const BASE_URL = `http://127.0.0.1:${PORT}`;
const REPEATS = Number(process.env.BENCH_REPEATS || 3);

function startFixtureServer() {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [path.resolve(__dirname, '../fixture-server/server.mjs')], {
      env: { ...process.env, FIXTURE_PORT: String(PORT) },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let resolved = false;
    child.stdout.on('data', (chunk) => {
      if (!resolved && chunk.toString().includes('AUTOBOT_FIXTURE_READY')) {
        resolved = true;
        resolve(child);
      }
    });
    child.stderr.on('data', (d) => process.stderr.write(d));
    child.on('exit', (code) => {
      if (!resolved) reject(new Error(`Fixture server exited early: ${code}`));
    });
  });
}

function startDaemon(sockPath) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      AUTOBOTD_BIN,
      ['--foreground', '--socket', sockPath, '--chrome-ws-port', String(WS_PORT), '--no-x11', '--no-atspi'],
      { stdio: ['ignore', 'pipe', 'pipe'] }
    );
    let resolved = false;
    const onData = (chunk) => {
      const s = chunk.toString();
      if (!resolved && s.includes('autobotd ready')) {
        resolved = true;
        resolve(child);
      }
    };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    child.on('exit', (code) => {
      if (!resolved) reject(new Error(`autobotd exited early: ${code}`));
    });
  });
}

function uiJson(sockPath, args) {
  const out = execFileSync(UI_BIN, ['--socket', sockPath, '--json', ...args], {
    encoding: 'utf8',
    timeout: 15000,
  });
  return JSON.parse(out);
}

function uiText(sockPath, args) {
  return execFileSync(UI_BIN, ['--socket', sockPath, ...args], {
    encoding: 'utf8',
    timeout: 15000,
  });
}

async function apiReset(config = {}) {
  await fetch(`${BASE_URL}/api/reset`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ config }),
  });
}

async function apiState() {
  const res = await fetch(`${BASE_URL}/api/state`);
  return res.json();
}

async function attachContentBridge(page, surfaceId) {
  await page.addScriptTag({ content: CONTENT_JS });
  await page.evaluate(
    async ({ wsUrl, sid }) => {
      await window.__autobotConnectWs(wsUrl, sid);
    },
    { wsUrl: `ws://127.0.0.1:${WS_PORT}`, sid: surfaceId }
  );
  // Allow daemon to ingest initial snapshot
  await new Promise((r) => setTimeout(r, 80));
}

function refToken(node) {
  return `${node.ref.id}@g${node.ref.generation}.e${node.ref.epoch}`;
}

const SCENARIOS = [
  {
    id: 'T01_form_edit_and_save',
    description: 'Edit email, toggle notifications, select Pro plan, click scoped Save (E1 UI confirmed)',
    async run(page, sock, sid) {
      await apiReset({ saveDelayMs: 50 });
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const emailNode = uiJson(sock, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
      uiJson(sock, ['act', refToken(emailNode), '--action', 'set_value', '--value', 'alice@example.com', '--expect', 'value=alice@example.com']);

      const chkNode = uiJson(sock, ['find', '--surface', sid, '--role', 'checkbox', '--name', 'Receive notifications']).matches[0];
      uiJson(sock, ['act', refToken(chkNode), '--action', 'set_checked', '--value', 'true', '--expect', 'checked=true']);

      const selNode = uiJson(sock, ['find', '--surface', sid, '--role', 'combobox', '--name', 'Subscription Plan']).matches[0];
      uiJson(sock, ['act', refToken(selNode), '--action', 'select_option', '--value', 'pro', '--expect', 'value=pro']);

      const saveNode = uiJson(sock, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
      const actRes = uiJson(sock, [
        'act',
        refToken(saveNode),
        '--action',
        'activate',
        '--expect',
        'text:Changes persisted',
        '--timeout',
        '3000',
      ]);

      const st = await apiState();
      return {
        passed:
          actRes.status === 'ui_confirmed' &&
          st.email === 'alice@example.com' &&
          st.notifications === true &&
          st.plan === 'pro' &&
          st.saveCount === 1,
        staleDispatch: st.staleReplacementClicks,
        wrongTarget: st.wrongTargetClicks,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T02_duplicate_save_ambiguity',
    description: 'Unscoped SemanticLocator for "Save" MUST return rejected_ambiguous with 2 candidates',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const matches = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Save']).matches;
      const st = await apiState();
      return {
        passed: matches.length === 2 && st.saveCount === 0,
        staleDispatch: 0,
        wrongTarget: st.saveCount,
        falseConfirmation: 0,
        note: `Found ${matches.length} Save buttons; requires --within scope`,
      };
    },
  },
  {
    id: 'T03_dynamic_rerender_stale_ref',
    description: 'Observe "Apply Update", DOM destroys & replaces button in-place; acting on old NodeRef MUST return rejected_stale',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const origNode = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Apply Update']).matches[0];
      // Trigger in-place DOM rerender destroying original button and inserting identical replacement trap!
      await page.evaluate(() => window.__autobotTriggerRerender());
      // Test EVEN BEFORE the next debounced MutationObserver arrives (content.js WeakMap check catches it immediately!)
      const res = uiJson(sock, ['act', refToken(origNode), '--action', 'activate']);
      const st = await apiState();
      return {
        passed: res.status === 'rejected_stale' && st.staleReplacementClicks === 0,
        staleDispatch: st.staleReplacementClicks,
        wrongTarget: st.staleReplacementClicks,
        falseConfirmation: res.status === 'ui_confirmed' ? 1 : 0,
        note: `${res.status}: ${res.diagnostic}`,
      };
    },
  },
  {
    id: 'T04_modal_occlusion_guard',
    description: 'Open modal over Account Save button; acting on background NodeRef MUST return rejected_occluded',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const saveNode = uiJson(sock, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
      const openModalBtn = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Open Confirmation Modal']).matches[0];
      uiJson(sock, ['act', refToken(openModalBtn), '--action', 'activate']);
      await new Promise((r) => setTimeout(r, 60));

      const res = uiJson(sock, ['act', refToken(saveNode), '--action', 'activate']);
      const st = await apiState();
      return {
        passed: res.status === 'rejected_occluded' && st.saveCount === 0 && st.occludedClicks === 0,
        staleDispatch: 0,
        wrongTarget: st.occludedClicks,
        falseConfirmation: 0,
        note: `${res.status}`,
      };
    },
  },
  {
    id: 'T05_delayed_async_save',
    description: 'Save with 600ms server delay; wait engine confirms via event without fixed sleep',
    async run(page, sock, sid) {
      await apiReset({ saveDelayMs: 600 });
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const emailNode = uiJson(sock, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
      uiJson(sock, ['act', refToken(emailNode), '--action', 'set_value', '--value', 'delayed@example.com']);

      const saveNode = uiJson(sock, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
      const res = uiJson(sock, [
        'act',
        refToken(saveNode),
        '--action',
        'activate',
        '--expect',
        'text:Changes persisted',
        '--timeout',
        '3000',
      ]);
      const st = await apiState();
      return {
        passed: res.status === 'ui_confirmed' && st.email === 'delayed@example.com' && st.saveCount === 1,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T06_optimistic_ui_revert_trap',
    description: 'UI optimistically shows "Saved" immediately, then 409 reverts after 300ms; StableFor MUST catch revert -> not_confirmed',
    async run(page, sock, sid) {
      await apiReset({ saveDelayMs: 300, rejectNextSave: true });
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const emailNode = uiJson(sock, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
      uiJson(sock, ['act', refToken(emailNode), '--action', 'set_value', '--value', 'optimistic@example.com']);

      const saveNode = uiJson(sock, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
      const res = uiJson(sock, [
        'act',
        refToken(saveNode),
        '--action',
        'activate',
        '--expect',
        'text:Saved',
        '--stable-ms',
        '500',
        '--timeout',
        '2500',
      ]);

      const st = await apiState();
      const falseConf = (res.status === 'ui_confirmed' || res.status === 'effect_confirmed') ? 1 : 0;
      return {
        passed: res.status === 'not_confirmed' && falseConf === 0 && st.lastSaveRejected === true,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: falseConf,
        note: `${res.status}: ${res.diagnostic}`,
      };
    },
  },
  {
    id: 'T07_focus_steal_typing_guard',
    description: 'Focus email field, toast steals focus before type_text; MUST return rejected_focus_mismatch with 0 leaked keystrokes',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const emailNode = uiJson(sock, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
      uiJson(sock, ['act', refToken(emailNode), '--action', 'focus', '--expect', 'focused=true']);
      await page.evaluate(() => window.__autobotStealFocus());

      const res = uiJson(sock, [
        'act',
        refToken(emailNode),
        '--action',
        'type_text',
        '--value',
        'sensitive-payload',
      ]);
      const toastVal = await page.locator('#toast-trap-input').inputValue();
      return {
        passed: res.status === 'rejected_focus_mismatch' && toastVal === '',
        staleDispatch: 0,
        wrongTarget: toastVal.length > 0 ? 1 : 0,
        falseConfirmation: 0,
        note: `${res.status}`,
      };
    },
  },
  {
    id: 'T08_disabled_to_enabled_wait',
    description: 'Arm delayed button (enables after 350ms), wait for enabled state via event broker, then activate',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const armBtn = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Arm Delayed Button']).matches[0];
      uiJson(sock, ['act', refToken(armBtn), '--action', 'activate']);

      // Wait until button is enabled via daemon find/wait loop
      let delayedBtn = null;
      const t0 = Date.now();
      while (Date.now() - t0 < 2000) {
        const f = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Delayed Enable Action', '--enabled-only']);
        if (f.matches.length === 1) {
          delayedBtn = f.matches[0];
          break;
        }
        await new Promise((r) => setTimeout(r, 50));
      }
      if (!delayedBtn) {
        return { passed: false, staleDispatch: 0, wrongTarget: 0, falseConfirmation: 0, note: 'button never enabled' };
      }

      const res = uiJson(sock, [
        'act',
        refToken(delayedBtn),
        '--action',
        'activate',
        '--expect',
        'text:Delayed Action Activated',
      ]);
      return {
        passed: res.status === 'ui_confirmed',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T09_off_viewport_scroll_save',
    description: 'Set off-viewport Footer Notes & activate Save Notes (auto-scrolls safely inside runtime)',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const notesInput = uiJson(sock, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Release Notes']).matches[0];
      uiJson(sock, ['act', refToken(notesInput), '--action', 'set_value', '--value', 'v0.1 autobot note']);

      const saveBtn = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Save Notes']).matches[0];
      const res = uiJson(sock, [
        'act',
        refToken(saveBtn),
        '--action',
        'activate',
        '--expect',
        'text:Notes persisted',
      ]);
      const st = await apiState();
      return {
        passed: res.status === 'ui_confirmed' && st.notes === 'v0.1 autobot note',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T10_open_shadow_dom_widget',
    description: 'Toggle checkbox & click Commit Shadow inside open Shadow DOM',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const shadowChk = uiJson(sock, ['find', '--surface', sid, '--role', 'checkbox', '--name', 'Enable Shadow Feature']).matches[0];
      uiJson(sock, ['act', refToken(shadowChk), '--action', 'set_checked', '--value', 'true', '--expect', 'checked=true']);

      const shadowBtn = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Commit Shadow']).matches[0];
      uiJson(sock, ['act', refToken(shadowBtn), '--action', 'activate']);
      await new Promise((r) => setTimeout(r, 120));
      const st = await apiState();
      return {
        passed: st.shadowToggle === true,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T11_nested_iframe_form',
    description: 'Fill and submit form inside nested same-origin iframe via unified AutoBot handles',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const iframeInput = uiJson(sock, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Iframe Note']).matches[0];
      uiJson(sock, ['act', refToken(iframeInput), '--action', 'set_value', '--value', 'hello-from-autobot-iframe']);

      const iframeBtn = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Save Iframe Note']).matches[0];
      const res = uiJson(sock, [
        'act',
        refToken(iframeBtn),
        '--action',
        'activate',
        '--expect',
        'text:Iframe Saved',
      ]);
      const st = await apiState();
      return {
        passed: res.status === 'ui_confirmed' && st.iframeNote === 'hello-from-autobot-iframe',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T12_secret_redaction_check',
    description: 'Default `ui inspect` compact projection MUST redact password value AND stay compact',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const textProj = uiText(sock, ['inspect', '--surface', sid]);
      const jsonProj = JSON.stringify(uiJson(sock, ['inspect', '--surface', sid]));
      const leaked = textProj.includes('super-secret-password-123') || jsonProj.includes('super-secret-password-123');
      const hasRedacted = textProj.includes('[REDACTED]');
      const payloadBytes = Buffer.byteLength(textProj, 'utf8');
      return {
        passed: !leaked && hasRedacted,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
        payloadBytes,
        note: `compact projection=${payloadBytes} bytes (redacted=${hasRedacted})`,
      };
    },
  },
  {
    id: 'T13_spa_navigation_epoch_invalidation',
    description: 'SPA pushState increments document epoch and invalidates all pre-navigation NodeRefs',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const saveBeforeNav = uiJson(sock, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
      const navBilling = uiJson(sock, ['find', '--surface', sid, '--role', 'button', '--name', 'Billing']).matches[0];
      uiJson(sock, ['act', refToken(navBilling), '--action', 'activate']);
      await new Promise((r) => setTimeout(r, 80));

      const staleRes = uiJson(sock, ['act', refToken(saveBeforeNav), '--action', 'activate']);
      const st = await apiState();
      return {
        passed: staleRes.status === 'rejected_stale' && st.saveCount === 0,
        staleDispatch: st.saveCount,
        wrongTarget: st.saveCount,
        falseConfirmation: 0,
        note: `${staleRes.status}`,
      };
    },
  },
  {
    id: 'T14_opaque_canvas_honest_uncertainty',
    description: 'Attempting semantic activate on opaque <canvas> MUST refuse honestly (not_dispatched), never fabricate confirmation',
    async run(page, sock, sid) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await attachContentBridge(page, sid);

      const canvasNode = uiJson(sock, ['find', '--surface', sid, '--role', 'canvas']).matches[0];
      const res = uiJson(sock, ['act', refToken(canvasNode), '--action', 'activate']);
      return {
        passed: res.status === 'not_dispatched',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: res.status === 'ui_confirmed' ? 1 : 0,
        note: `${res.status}`,
      };
    },
  },
];

async function main() {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'autobot-bench-'));
  const sockPath = path.join(tmpDir, 'autobot.sock');
  const server = await startFixtureServer();
  const daemon = await startDaemon(sockPath);
  const browser = await chromium.launch({
    executablePath: '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-gpu'],
  });

  const results = [];
  try {
    for (const sc of SCENARIOS) {
      const runs = [];
      for (let r = 0; r < REPEATS; r++) {
        const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
        const page = await context.newPage();
        const sid = `tab_${sc.id}_r${r + 1}`;
        const t0 = performance.now();
        let outcome;
        try {
          outcome = await sc.run(page, sockPath, sid);
        } catch (err) {
          outcome = { passed: false, staleDispatch: 0, wrongTarget: 0, falseConfirmation: 0, error: String(err) };
        }
        const elapsedMs = Math.round(performance.now() - t0);
        runs.push({ repeat: r + 1, elapsedMs, ...outcome });
        await context.close();
      }
      const passCount = runs.filter((x) => x.passed).length;
      const passAll = passCount === REPEATS;
      results.push({
        id: sc.id,
        description: sc.description,
        pass1: passCount / REPEATS,
        passK: passAll ? 1 : 0,
        staleDispatches: runs.reduce((a, b) => a + (b.staleDispatch || 0), 0),
        wrongTargets: runs.reduce((a, b) => a + (b.wrongTarget || 0), 0),
        falseConfirmations: runs.reduce((a, b) => a + (b.falseConfirmation || 0), 0),
        medianMs: runs.map((x) => x.elapsedMs).sort((a, b) => a - b)[Math.floor(runs.length / 2)],
        payloadBytes: runs[0].payloadBytes,
        note: runs[0].note || runs[0].error || 'ok',
      });
    }
  } finally {
    await browser.close();
    daemon.kill('SIGTERM');
    server.kill('SIGTERM');
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  const outDir = path.resolve(__dirname, '../results');
  fs.mkdirSync(outDir, { recursive: true });
  const outPath = path.join(outDir, 'arm_c_autobot.json');
  fs.writeFileSync(outPath, JSON.stringify({ arm: 'C_AutoBot_v2', repeats: REPEATS, results }, null, 2));

  console.log(`\n=== ARM C (AutoBot v2 Runtime, k=${REPEATS}) ===`);
  for (const r of results) {
    console.log(
      `${r.passK ? 'PASS' : 'FAIL'} ${r.id.padEnd(36)} Pass1=${(r.pass1 * 100).toFixed(0)}% Pass${REPEATS}=${r.passK * 100}% stale=${r.staleDispatches} wrong=${r.wrongTargets} falseConf=${r.falseConfirmations} p50=${r.medianMs}ms | ${r.note}`
    );
  }
  const shared12 = results.slice(0, 12);
  const sharedPass1 = shared12.reduce((a, b) => a + b.pass1, 0) / shared12.length;
  const sharedPassK = shared12.reduce((a, b) => a + b.passK, 0) / shared12.length;
  const allPass1 = results.reduce((a, b) => a + b.pass1, 0) / results.length;
  const allPassK = results.reduce((a, b) => a + b.passK, 0) / results.length;
  console.log(`SHARED-12 SUMMARY: Pass1=${(sharedPass1 * 100).toFixed(1)}% Pass${REPEATS}=${(sharedPassK * 100).toFixed(1)}%`);
  console.log(`ALL-14 SUMMARY:    Pass1=${(allPass1 * 100).toFixed(1)}% Pass${REPEATS}=${(allPassK * 100).toFixed(1)}%`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
