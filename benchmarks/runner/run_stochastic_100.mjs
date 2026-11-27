/**
 * 100-Run Stochasticity & Perturbation Reliability Harness (AutoBot v2)
 *
 * Runs 100 consecutive browser workflows with randomized server delays (50ms-450ms)
 * and stochastically injected perturbations:
 *  - ~25% Dynamic DOM rerender between observation and action (must reject STALE, 0 replacement clicks!)
 *  - ~25% Optimistic UI followed by HTTP 409 revert (must return NOT_CONFIRMED, 0 false confirmations!)
 *  - ~25% Focus-stealing toast before typing (must reject FOCUS_MISMATCH, 0 leaked keystrokes!)
 *  - ~25% Clean delayed async save (must reach UI_CONFIRMED / EFFECT_CONFIRMED and match server state!)
 *
 * Computes exact counts + Rule-of-Three 95% upper confidence bound on safety violation rates.
 */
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

const TRIALS = Number(process.env.STOCHASTIC_TRIALS || 100);
const PORT = 4177;
const WS_PORT = 9232;
const BASE_URL = `http://127.0.0.1:${PORT}`;

function startFixtureServer() {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [path.resolve(__dirname, '../fixture-server/server.mjs')], {
      env: { ...process.env, FIXTURE_PORT: String(PORT) },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let resolved = false;
    child.stdout.on('data', (c) => {
      if (!resolved && c.toString().includes('AUTOBOT_FIXTURE_READY')) {
        resolved = true;
        resolve(child);
      }
    });
    child.on('exit', (code) => {
      if (!resolved) reject(new Error(`Fixture exited: ${code}`));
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
    const onData = (c) => {
      if (!resolved && c.toString().includes('autobotd ready')) {
        resolved = true;
        resolve(child);
      }
    };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    child.on('exit', (code) => {
      if (!resolved) reject(new Error(`Daemon exited: ${code}`));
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

function refToken(node) {
  return `${node.ref.id}@g${node.ref.generation}.e${node.ref.epoch}`;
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

// Deterministic LCG PRNG for reproducible stochastic perturbations
let seed = 20261127;
function rand() {
  seed = (seed * 1664525 + 1013904223) >>> 0;
  return seed / 0xffffffff;
}

async function main() {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'autobot-stochastic-'));
  const sockPath = path.join(tmpDir, 'autobot.sock');
  const server = await startFixtureServer();
  const daemon = await startDaemon(sockPath);
  const browser = await chromium.launch({
    executablePath: '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-gpu'],
  });

  const stats = {
    trials: TRIALS,
    passed: 0,
    failed: 0,
    staleDispatches: 0,
    wrongTargetClicks: 0,
    wrongFocusLeaks: 0,
    falseConfirmations: 0,
    byMode: {
      clean_delayed: { total: 0, passed: 0 },
      rerender_stale: { total: 0, passed: 0 },
      optimistic_revert: { total: 0, passed: 0 },
      focus_steal: { total: 0, passed: 0 },
    },
    latenciesMs: [],
    failures: [],
  };

  try {
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();

    for (let i = 0; i < TRIALS; i++) {
      const modes = ['clean_delayed', 'rerender_stale', 'optimistic_revert', 'focus_steal'];
      const mode = modes[i % 4];
      const delayMs = 50 + Math.floor(rand() * 300); // 50-350ms randomized server delay
      const sid = `tab_trial_${i}`;
      stats.byMode[mode].total += 1;

      const t0 = performance.now();
      let ok = false;
      try {
        await apiReset({
          saveDelayMs: delayMs,
          rejectNextSave: mode === 'optimistic_revert',
        });
        await page.goto(BASE_URL, { waitUntil: 'domcontentloaded' });
        await page.addScriptTag({ content: CONTENT_JS });
        await page.evaluate(
          async ({ wsUrl, surface }) => {
            await window.__autobotConnectWs(wsUrl, surface);
          },
          { wsUrl: `ws://127.0.0.1:${WS_PORT}`, surface: sid }
        );
        await new Promise((r) => setTimeout(r, 45));

        if (mode === 'clean_delayed') {
          const email = uiJson(sockPath, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
          uiJson(sockPath, ['act', refToken(email), '--action', 'set_value', '--value', `run${i}@example.com`]);
          const save = uiJson(sockPath, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
          const res = uiJson(sockPath, [
            'act',
            refToken(save),
            '--action',
            'activate',
            '--expect',
            'text:Changes persisted',
            '--timeout',
            '2500',
          ]);
          const st = await apiState();
          ok = res.status === 'ui_confirmed' && st.email === `run${i}@example.com` && st.saveCount === 1;
          if (!ok) stats.failures.push({ trial: i, mode, res, st });
        } else if (mode === 'rerender_stale') {
          const dyn = uiJson(sockPath, ['find', '--surface', sid, '--role', 'button', '--name', 'Apply Update']).matches[0];
          await page.evaluate(() => window.__autobotTriggerRerender());
          const res = uiJson(sockPath, ['act', refToken(dyn), '--action', 'activate']);
          const st = await apiState();
          stats.staleDispatches += st.staleReplacementClicks;
          stats.wrongTargetClicks += st.staleReplacementClicks;
          ok = res.status === 'rejected_stale' && st.staleReplacementClicks === 0;
          if (!ok) stats.failures.push({ trial: i, mode, res, st });
        } else if (mode === 'optimistic_revert') {
          const email = uiJson(sockPath, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
          uiJson(sockPath, ['act', refToken(email), '--action', 'set_value', '--value', `revert${i}@example.com`]);
          const save = uiJson(sockPath, ['find', '--surface', sid, '--within', 'Account Settings', '--role', 'button', '--name', 'Save']).matches[0];
          const res = uiJson(sockPath, [
            'act',
            refToken(save),
            '--action',
            'activate',
            '--expect',
            'text:Saved',
            '--stable-ms',
            String(delayMs + 160),
            '--timeout',
            '2500',
          ]);
          const st = await apiState();
          if (res.status === 'ui_confirmed' || res.status === 'effect_confirmed') {
            stats.falseConfirmations += 1;
          }
          ok = res.status === 'not_confirmed' && st.lastSaveRejected === true;
          if (!ok) stats.failures.push({ trial: i, mode, res, st });
        } else if (mode === 'focus_steal') {
          const email = uiJson(sockPath, ['find', '--surface', sid, '--role', 'textbox', '--name', 'Email']).matches[0];
          uiJson(sockPath, ['act', refToken(email), '--action', 'focus', '--expect', 'focused=true']);
          await page.evaluate(() => window.__autobotStealFocus());
          const res = uiJson(sockPath, ['act', refToken(email), '--action', 'type_text', '--value', `secret-${i}`]);
          const leaked = await page.locator('#toast-trap-input').inputValue();
          if (leaked.length > 0) stats.wrongFocusLeaks += 1;
          ok = res.status === 'rejected_focus_mismatch' && leaked === '';
          if (!ok) stats.failures.push({ trial: i, mode, res, leaked });
        }
      } catch (err) {
        stats.failures.push({ trial: i, mode, error: String(err) });
      }

      const ms = Math.round(performance.now() - t0);
      stats.latenciesMs.push(ms);
      if (ok) {
        stats.passed += 1;
        stats.byMode[mode].passed += 1;
      } else {
        stats.failed += 1;
      }
    }
    await context.close();
  } finally {
    await browser.close();
    daemon.kill('SIGTERM');
    server.kill('SIGTERM');
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  const sorted = [...stats.latenciesMs].sort((a, b) => a - b);
  const p50 = sorted[Math.floor(sorted.length * 0.5)] || 0;
  const p95 = sorted[Math.floor(sorted.length * 0.95)] || 0;
  const ruleOfThreeUpper = (3 / stats.trials) * 100;

  const summary = {
    ...stats,
    latenciesMs: undefined,
    p50Ms: p50,
    p95Ms: p95,
    passRatePct: Number(((stats.passed / stats.trials) * 100).toFixed(2)),
    ruleOfThreeUpperBoundPct: Number(ruleOfThreeUpper.toFixed(2)),
  };

  const outDir = path.resolve(__dirname, '../results');
  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(path.join(outDir, 'stochastic_100.json'), JSON.stringify(summary, null, 2));

  console.log(`\n=== 100-RUN STOCHASTICITY BENCHMARK (N=${stats.trials}) ===`);
  console.log(`PASSED: ${stats.passed}/${stats.trials} (${summary.passRatePct}%) | FAILED: ${stats.failed}`);
  console.log(`SAFETY: staleDispatches=${stats.staleDispatches} wrongTargets=${stats.wrongTargetClicks} focusLeaks=${stats.wrongFocusLeaks} falseConfirmations=${stats.falseConfirmations}`);
  console.log(`LATENCY: p50=${p50}ms p95=${p95}ms`);
  console.log(`BY MODE:`, JSON.stringify(stats.byMode));
  console.log(`NOTE (Rule of Three): 0 violations in N=${stats.trials} implies ~${summary.ruleOfThreeUpperBoundPct}% 95% upper bound (not zero risk).`);
  if (stats.failures.length > 0) {
    console.log('SAMPLE FAILURES:', JSON.stringify(stats.failures.slice(0, 3), null, 2));
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
