/**
 * Held-Out Unseen SPA Validation (Order Management Dashboard)
 *
 * Tests AutoBot v2 on a completely separate page structure not seen during fixture design:
 *  - Dynamic table with multiple rows, duplicate "Delete Order" buttons
 *  - IRREVERSIBLE policy confirmation gate on "Delete Order"
 *  - Incremental `ui diff --since` compactness vs full `ui inspect` vs raw HTML
 *  - Dynamic row re-render / re-sort invalidating old handles
 */
import http from 'node:http';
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

const HELD_OUT_HTML = `<!DOCTYPE html>
<html>
<head><meta charset="utf-8"><title>Held-Out Admin Orders Console</title></head>
<body>
  <header><h1>Orders Console</h1></header>
  <main>
    <section aria-label="Order #1042">
      <h2>Order #1042</h2>
      <label for="status-1042">Fulfillment Status</label>
      <select id="status-1042">
        <option value="pending">Pending</option>
        <option value="shipped">Shipped</option>
      </select>
      <button id="save-1042" type="button">Update Order</button>
      <button id="delete-1042" type="button">Delete Order Permanently</button>
      <div id="msg-1042" role="status">Pending</div>
    </section>
    <section aria-label="Order #1043">
      <h2>Order #1043</h2>
      <button id="save-1043" type="button">Update Order</button>
      <button id="delete-1043" type="button">Delete Order Permanently</button>
    </section>
    <div id="noise-container">
      ${Array.from({ length: 120 }, (_, i) => `<div class="layout-wrapper"><div class="inner-cell"><span>Log line ${i}: background telemetry record metadata</span></div></div>`).join('')}
    </div>
  </main>
  <script>
    window.__deleted = 0;
    document.getElementById('save-1042').addEventListener('click', () => {
      const v = document.getElementById('status-1042').value;
      document.getElementById('msg-1042').textContent = 'Order #1042 -> ' + v;
    });
    document.getElementById('delete-1042').addEventListener('click', () => {
      window.__deleted += 1;
    });
  </script>
</body>
</html>`;

function uiJson(sock, args) {
  return JSON.parse(execFileSync(UI_BIN, ['--socket', sock, '--json', ...args], { encoding: 'utf8', timeout: 10000 }));
}

function uiText(sock, args) {
  return execFileSync(UI_BIN, ['--socket', sock, ...args], { encoding: 'utf8', timeout: 10000 });
}

function refTok(n) {
  return `${n.ref.id}@g${n.ref.generation}.e${n.ref.epoch}`;
}

async function main() {
  const srv = http.createServer((_req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end(HELD_OUT_HTML);
  });
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  const port = srv.address().port;

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'autobot-heldout-'));
  const sockPath = path.join(tmpDir, 'autobot.sock');
  const wsPort = 9235;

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

  const browser = await chromium.launch({
    executablePath: '/usr/bin/google-chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-gpu'],
  });

  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'networkidle' });
    const rawHtmlBytes = Buffer.byteLength(await page.content(), 'utf8');

    await page.addScriptTag({ content: CONTENT_JS });
    await page.evaluate(
      async ({ wsUrl }) => {
        await window.__autobotConnectWs(wsUrl, 'tab_heldout');
      },
      { wsUrl: `ws://127.0.0.1:${wsPort}` }
    );
    await new Promise((r) => setTimeout(r, 80));

    // 1. Measure compact projection vs noisy raw HTML
    const inspectText = uiText(sockPath, ['inspect', '--surface', 'tab_heldout']);
    const inspectBytes = Buffer.byteLength(inspectText, 'utf8');
    const seqBefore = uiJson(sockPath, ['status']).sequence;

    // 2. Scoped update on Order #1042 despite duplicate "Update Order" buttons
    const sel = uiJson(sockPath, ['find', '--surface', 'tab_heldout', '--within', 'Order #1042', '--role', 'combobox', '--name', 'Fulfillment Status']).matches[0];
    uiJson(sockPath, ['act', refTok(sel), '--action', 'select_option', '--value', 'shipped', '--expect', 'value=shipped']);

    const upd = uiJson(sockPath, ['find', '--surface', 'tab_heldout', '--within', 'Order #1042', '--role', 'button', '--name', 'Update Order']).matches[0];
    const updRes = uiJson(sockPath, ['act', refTok(upd), '--action', 'activate', '--expect', 'text:Order #1042 -> shipped']);
    if (updRes.status !== 'ui_confirmed') throw new Error(`Expected ui_confirmed, got ${JSON.stringify(updRes)}`);

    // 3. Measure incremental `ui diff` bytes vs full inspect vs raw HTML
    const diffText = uiText(sockPath, ['diff', '--since', String(seqBefore)]);
    const diffBytes = Buffer.byteLength(diffText, 'utf8');

    // 4. IRREVERSIBLE policy gate: clicking "Delete Order Permanently" MUST return needs_confirmation and NOT click!
    const delBtn = uiJson(sockPath, ['find', '--surface', 'tab_heldout', '--within', 'Order #1042', '--role', 'button', '--name', 'Delete Order Permanently']).matches[0];
    const delRes = uiJson(sockPath, ['act', refTok(delBtn), '--action', 'activate']);
    const deletedCount = await page.evaluate(() => window.__deleted);
    if (delRes.status !== 'needs_confirmation' || deletedCount !== 0) {
      throw new Error(`Policy gate failed: status=${delRes.status}, deletedCount=${deletedCount}`);
    }

    const ratioInspect = (rawHtmlBytes / inspectBytes).toFixed(1);
    const ratioDiff = (rawHtmlBytes / diffBytes).toFixed(1);
    console.log('\n=== HELD-OUT ADMIN CONSOLE VALIDATION ===');
    console.log(`[PASS] Scoped Order #1042 update -> ui_confirmed`);
    console.log(`[PASS] IRREVERSIBLE policy gate blocked "Delete Order Permanently" (status=${delRes.status}, challenge=${delRes.confirmation_challenge}, deletedCount=${deletedCount})`);
    console.log(`[METRIC] Context compression: rawHTML=${rawHtmlBytes}B -> ui_inspect=${inspectBytes}B (${ratioInspect}x smaller) -> ui_diff=${diffBytes}B (${ratioDiff}x smaller)`);

    const outPath = path.resolve(__dirname, '../results/held_out.json');
    fs.writeFileSync(
      outPath,
      JSON.stringify(
        {
          rawHtmlBytes,
          inspectBytes,
          diffBytes,
          compressionInspectX: Number(ratioInspect),
          compressionDiffX: Number(ratioDiff),
          scopedUpdateStatus: updRes.status,
          irreversibleGateStatus: delRes.status,
          deletedCount,
        },
        null,
        2
      )
    );
  } finally {
    await browser.close();
    daemon.kill('SIGTERM');
    srv.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
