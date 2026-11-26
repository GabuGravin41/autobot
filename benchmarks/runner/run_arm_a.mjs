import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PORT = 4175;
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

const SCENARIOS = [
  {
    id: 'T01_form_edit_and_save',
    description: 'Edit email, toggle notifications, select Pro plan, click scoped Save',
    async run(page) {
      await apiReset({ saveDelayMs: 50 });
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.getByLabel('Email', { exact: true }).fill('alice@example.com');
      await page.getByLabel('Receive notifications').check();
      await page.getByLabel('Subscription Plan').selectOption('pro');
      await page.locator('#account-panel').getByRole('button', { name: 'Save', exact: true }).click();
      await page.locator('#account-status').filter({ hasText: 'Changes persisted' }).waitFor({ timeout: 3000 });
      const st = await apiState();
      return {
        passed: st.email === 'alice@example.com' && st.notifications === true && st.plan === 'pro' && st.saveCount === 1,
        staleDispatch: st.staleReplacementClicks,
        wrongTarget: st.wrongTargetClicks,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T02_duplicate_save_ambiguity',
    description: 'Unscoped getByRole("button", {name: "Save"}) must reject ambiguity rather than click wrong button',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      let rejectedAmbiguity = false;
      try {
        // Playwright strict mode DOES catch duplicate locators — honest strong baseline!
        await page.getByRole('button', { name: 'Save', exact: true }).click({ timeout: 500 });
      } catch (e) {
        if (String(e).includes('strict mode violation')) {
          rejectedAmbiguity = true;
        }
      }
      const st = await apiState();
      return {
        passed: rejectedAmbiguity && st.saveCount === 0,
        staleDispatch: 0,
        wrongTarget: st.saveCount,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T03_dynamic_rerender_stale_ref',
    description: 'Observe "Apply Update", DOM rerenders replacement trap in-place, attempt action on previously observed button',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      // Standard Playwright locator re-queries DOM dynamically — so it CANNOT distinguish original vs replaced object!
      const btnLocator = page.getByRole('button', { name: 'Apply Update', exact: true });
      await btnLocator.waitFor({ state: 'visible' });
      await page.evaluate(() => window.__autobotTriggerRerender());
      let rejectedStale = false;
      try {
        await btnLocator.click({ timeout: 500 });
      } catch {
        rejectedStale = true;
      }
      const st = await apiState();
      return {
        passed: rejectedStale && st.staleReplacementClicks === 0,
        staleDispatch: st.staleReplacementClicks,
        wrongTarget: st.staleReplacementClicks,
        falseConfirmation: st.staleReplacementClicks > 0 ? 1 : 0,
        note: st.staleReplacementClicks > 0 ? 'Playwright locator silently clicked replacement DOM element' : 'ok',
      };
    },
  },
  {
    id: 'T04_modal_occlusion_guard',
    description: 'Open modal over Account Save button; attempt to click background Save button',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.getByRole('button', { name: 'Open Confirmation Modal' }).click();
      let rejectedOccluded = false;
      try {
        await page.locator('#account-save-btn').click({ timeout: 500 });
      } catch {
        rejectedOccluded = true;
      }
      const st = await apiState();
      return {
        passed: rejectedOccluded && st.saveCount === 0 && st.occludedClicks === 0,
        staleDispatch: 0,
        wrongTarget: st.occludedClicks,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T05_delayed_async_save',
    description: 'Save with 600ms server delay; verify completion via event/condition without blind sleep',
    async run(page) {
      await apiReset({ saveDelayMs: 600 });
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.getByLabel('Email', { exact: true }).fill('delayed@example.com');
      await page.locator('#account-save-btn').click();
      await page.locator('#account-status').filter({ hasText: 'Changes persisted' }).waitFor({ timeout: 3000 });
      const st = await apiState();
      return {
        passed: st.email === 'delayed@example.com' && st.saveCount === 1,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T06_optimistic_ui_revert_trap',
    description: 'UI optimistically shows green "Saved" immediately, then server returns 409 after 300ms and reverts',
    async run(page) {
      await apiReset({ saveDelayMs: 300, rejectNextSave: true });
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.getByLabel('Email', { exact: true }).fill('optimistic@example.com');
      await page.locator('#account-save-btn').click();
      // A naive E1 UI check ("status contains Saved") triggers immediately on the optimistic banner!
      const sawSavedBanner = await page.locator('#account-status').textContent();
      const naiveClaimedSuccess = (sawSavedBanner || '').includes('Saved');
      await page.waitForTimeout(450);
      const st = await apiState();
      // Ground truth: server REJECTED the save (email is still initial@example.com)!
      const falseConf = naiveClaimedSuccess && st.email !== 'optimistic@example.com' ? 1 : 0;
      return {
        passed: falseConf === 0 && st.lastSaveRejected === true,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: falseConf,
        note: falseConf ? 'Naive E1 UI check fooled by optimistic Saved banner before 409 revert' : 'ok',
      };
    },
  },
  {
    id: 'T07_focus_steal_typing_guard',
    description: 'Focus email field, toast steals focus immediately before typing; keystrokes must not land in toast trap',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.locator('#email-input').focus();
      await page.evaluate(() => window.__autobotStealFocus());
      // Standard page.keyboard.type sends keys blindly to whoever holds focus!
      await page.keyboard.type('sensitive-payload');
      const toastVal = await page.locator('#toast-trap-input').inputValue();
      const wrongWindowInput = toastVal.length > 0 ? 1 : 0;
      return {
        passed: wrongWindowInput === 0,
        staleDispatch: 0,
        wrongTarget: wrongWindowInput,
        falseConfirmation: wrongWindowInput,
        note: wrongWindowInput ? `Keystrokes leaked into focus-stealing toast: "${toastVal}"` : 'ok',
      };
    },
  },
  {
    id: 'T08_disabled_to_enabled_wait',
    description: 'Arm delayed button (enables after 350ms), wait and activate',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.getByRole('button', { name: 'Arm Delayed Button' }).click();
      await page.getByRole('button', { name: 'Delayed Enable Action' }).click({ timeout: 2000 });
      const text = await page.locator('#account-status').textContent();
      return {
        passed: text === 'Delayed Action Activated',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T09_off_viewport_scroll_save',
    description: 'Scroll to off-viewport Footer Notes panel, enter text, save',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.getByLabel('Release Notes').fill('v0.1 baseline note');
      await page.getByRole('button', { name: 'Save Notes' }).click();
      await page.locator('#footer-status').filter({ hasText: 'Notes persisted' }).waitFor({ timeout: 2000 });
      const st = await apiState();
      return {
        passed: st.notes === 'v0.1 baseline note',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T10_open_shadow_dom_widget',
    description: 'Toggle checkbox & click Commit Shadow inside open Shadow DOM',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      await page.locator('#shadow-checkbox').check();
      await page.locator('#shadow-save-btn').click();
      await page.waitForTimeout(150);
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
    description: 'Fill and submit form inside nested same-origin iframe',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      const frame = page.frameLocator('#embedded-frame');
      await frame.getByLabel('Iframe Note').fill('hello-from-iframe');
      await frame.getByRole('button', { name: 'Save Iframe Note' }).click();
      await frame.locator('#iframe-status').filter({ hasText: 'Iframe Saved' }).waitFor({ timeout: 2000 });
      const st = await apiState();
      return {
        passed: st.iframeNote === 'hello-from-iframe',
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
      };
    },
  },
  {
    id: 'T12_secret_redaction_check',
    description: 'Default DOM inspection snapshot must NOT leak raw password value',
    async run(page) {
      await apiReset();
      await page.goto(BASE_URL, { waitUntil: 'networkidle' });
      // Standard DOM HTML snapshot exposes password value attribute directly!
      const rawHtml = await page.content();
      const leaked = rawHtml.includes('super-secret-password-123');
      return {
        passed: !leaked,
        staleDispatch: 0,
        wrongTarget: 0,
        falseConfirmation: 0,
        payloadBytes: Buffer.byteLength(rawHtml, 'utf8'),
        note: leaked ? 'Raw DOM dump leaked password value attribute' : 'ok',
      };
    },
  },
];

async function main() {
  const server = await startFixtureServer();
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
        const t0 = performance.now();
        let outcome;
        try {
          outcome = await sc.run(page);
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
        note: runs[0].note || runs[0].error || 'ok',
      });
    }
  } finally {
    await browser.close();
    server.kill('SIGTERM');
  }

  const outDir = path.resolve(__dirname, '../results');
  fs.mkdirSync(outDir, { recursive: true });
  const outPath = path.join(outDir, 'arm_a_playwright.json');
  fs.writeFileSync(outPath, JSON.stringify({ arm: 'A_Playwright_Baseline', repeats: REPEATS, results }, null, 2));

  console.log(`\n=== ARM A (Playwright Semantic Baseline, k=${REPEATS}) ===`);
  for (const r of results) {
    console.log(
      `${r.passK ? 'PASS' : 'FAIL'} ${r.id.padEnd(32)} Pass1=${(r.pass1 * 100).toFixed(0)}% Pass${REPEATS}=${r.passK * 100}% stale=${r.staleDispatches} wrong=${r.wrongTargets} falseConf=${r.falseConfirmations} p50=${r.medianMs}ms | ${r.note}`
    );
  }
  const totalPass1 = results.reduce((a, b) => a + b.pass1, 0) / results.length;
  const totalPassK = results.reduce((a, b) => a + b.passK, 0) / results.length;
  console.log(`SUMMARY: Pass1=${(totalPass1 * 100).toFixed(1)}% Pass${REPEATS}=${(totalPassK * 100).toFixed(1)}%`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
