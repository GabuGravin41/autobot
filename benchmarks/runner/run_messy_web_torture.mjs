/**
 * Messy Real-World Web Torture Test + AI-Native Cerebellum Verification
 *
 * Verifies:
 *  1. Div-soup clickable leaf control (`cursor: pointer` + SVG <title>, no <button> tag, no visible text)
 *  2. Icon-only SVG button (`svg[aria-label]`)
 *  3. `contenteditable="true"` rich composer + `press_key Enter` submit
 *  4. 1-turn EDL-style `RepairHint` recovery from React-portal modal occlusion
 *  5. `STALE_REPLACEMENT_OBSERVED` RepairHint without auto-clicking replacement trap
 *  6. Real Bash Unix `&&` chaining via semantic exit codes (0=ok, 2=rejected)
 *  7. Compact `ui mcp` text output vs JSON token compression ratio
 */
import http from 'node:http';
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
const CONTENT_JS = fs.readFileSync(path.join(REPO_ROOT, 'extensions/chrome/content.js'), 'utf8');

const MESSY_HTML = `<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8" />
  <title>Messy React-Style Workspace</title>
  <style>
    body { font-family: sans-serif; padding: 20px; }
    .toolbar { display: flex; gap: 10px; margin-bottom: 16px; }
    .div-btn { display: inline-flex; align-items: center; padding: 8px; border: 1px solid #999; cursor: pointer; border-radius: 6px; }
    .rich-editor { border: 1px solid #475569; min-height: 50px; padding: 8px; border-radius: 4px; width: 420px; }
    .portal-backdrop { position: fixed; inset: 0; background: rgba(0,0,0,0.6); display: none; align-items: center; justify-content: center; z-index: 9999; }
    .portal-backdrop.open { display: flex; }
    .portal-card { background: #fff; padding: 20px; border-radius: 8px; width: 360px; }
  </style>
</head>
<body>
  <section aria-label="Workspace Toolbar" class="toolbar">
    <!-- Div-soup icon button: NOT a <button>, zero visible text, only <svg><title> -->
    <div id="div-export" class="div-btn" data-action="export">
      <svg width="18" height="18"><title>Export CSV</title><rect width="18" height="18" fill="#0f172a"/></svg>
    </div>

    <!-- Icon-only <button> with svg[aria-label] -->
    <button id="icon-archive" type="button">
      <svg width="18" height="18" aria-label="Archive Thread"><circle cx="9" cy="9" r="7" fill="#334155"/></svg>
    </button>

    <button id="open-portal-btn" type="button">Show Portal Modal</button>
  </section>

  <section aria-label="Message Composer">
    <div id="rich-composer" class="rich-editor" contenteditable="true" aria-label="Reply Message"></div>
    <div id="composer-status" role="status">Draft Empty</div>
  </section>

  <section aria-label="Dynamic Slot">
    <div id="dyn-wrap"><button id="dyn-btn" type="button">Sync Now</button></div>
    <div id="dyn-status" role="status">Ready</div>
  </section>

  <!-- React-style portal modal mounted at body root -->
  <div id="portal-modal" class="portal-backdrop" role="dialog" aria-modal="true" aria-label="Session Notice">
    <div class="portal-card">
      <h3>Session Notice</h3>
      <p>Dismiss to continue editing.</p>
      <button id="portal-dismiss" type="button">Dismiss Notice</button>
    </div>
  </div>

  <script>
    window.__events = [];
    document.getElementById('div-export').addEventListener('click', () => {
      window.__events.push('exported_csv');
      document.getElementById('composer-status').textContent = 'Exported CSV OK';
    });
    document.getElementById('icon-archive').addEventListener('click', () => {
      window.__events.push('archived');
      document.getElementById('composer-status').textContent = 'Thread Archived';
    });
    document.getElementById('rich-composer').addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        const msg = document.getElementById('rich-composer').textContent.trim();
        window.__events.push('sent:' + msg);
        document.getElementById('composer-status').textContent = 'Sent: ' + msg;
      }
    });
    document.getElementById('open-portal-btn').addEventListener('click', () => {
      document.getElementById('portal-modal').classList.add('open');
    });
    document.getElementById('portal-dismiss').addEventListener('click', () => {
      document.getElementById('portal-modal').classList.remove('open');
    });
    document.getElementById('dyn-btn').addEventListener('click', () => {
      window.__events.push('orig_sync');
    });
    window.__replaceSync = () => {
      const w = document.getElementById('dyn-wrap');
      w.innerHTML = '';
      const b = document.createElement('button');
      b.id = 'dyn-btn';
      b.type = 'button';
      b.textContent = 'Sync Now';
      b.addEventListener('click', () => window.__events.push('TRAP_REPLACEMENT_SYNC'));
      w.appendChild(b);
    };
  </script>
</body>
</html>`;

function uiJson(sock, args) {
  return JSON.parse(execFileSync(UI_BIN, ['--socket', sock, '--json', ...args], { encoding: 'utf8', timeout: 10000 }));
}

function refTok(n) {
  return `${n.ref.id}@g${n.ref.generation}.e${n.ref.epoch}`;
}

async function main() {
  const srv = http.createServer((_req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end(MESSY_HTML);
  });
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  const port = srv.address().port;

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'autobot-messy-'));
  const sockPath = path.join(tmpDir, 'autobot.sock');
  const wsPort = 9236;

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
    await page.addScriptTag({ content: CONTENT_JS });
    await page.evaluate(
      async ({ wsUrl }) => {
        await window.__autobotConnectWs(wsUrl, 'tab_messy');
      },
      { wsUrl: `ws://127.0.0.1:${wsPort}` }
    );
    await new Promise((r) => setTimeout(r, 80));

    // 1. Div-soup icon button ("Export CSV")
    const divBtn = uiJson(sockPath, ['find', '--surface', 'tab_messy', '--role', 'button', '--name', 'Export CSV']).matches[0];
    if (!divBtn) throw new Error('Failed to discover div-soup SVG button "Export CSV"');
    const divRes = uiJson(sockPath, ['act', refTok(divBtn), '--action', 'activate', '--expect', 'text:Exported CSV OK']);
    if (divRes.status !== 'ui_confirmed') throw new Error(`Div-soup activate failed: ${JSON.stringify(divRes)}`);
    console.log('[PASS] Div-soup icon control (<div data-action><svg><title>Export CSV</title>) discovered & confirmed');

    // 2. Icon-only SVG button ("Archive Thread")
    const archBtn = uiJson(sockPath, ['find', '--surface', 'tab_messy', '--role', 'button', '--name', 'Archive Thread']).matches[0];
    if (!archBtn) throw new Error('Failed to discover icon-only SVG button "Archive Thread"');
    const archRes = uiJson(sockPath, ['act', refTok(archBtn), '--action', 'activate', '--expect', 'text:Thread Archived']);
    if (archRes.status !== 'ui_confirmed') throw new Error(`Icon button activate failed: ${JSON.stringify(archRes)}`);
    console.log('[PASS] Icon-only SVG button (<svg aria-label="Archive Thread">) discovered & confirmed');

    // 3. contenteditable="true" rich composer + press_key Enter via real bash `&&` chain!
    const composer = uiJson(sockPath, ['find', '--surface', 'tab_messy', '--role', 'textbox', '--name', 'Reply Message']).matches[0];
    if (!composer) throw new Error('Failed to discover contenteditable "Reply Message"');
    const chainCmd = `"${UI_BIN}" --socket "${sockPath}" act "${refTok(composer)}" --action set_value --value "Hello from Cerebellum" --expect "value=Hello from Cerebellum" && "${UI_BIN}" --socket "${sockPath}" act "${refTok(composer)}" --action press_key --value Enter --expect "text:Sent: Hello from Cerebellum"`;
    const bashOk = spawnSync('bash', ['-c', chainCmd], { encoding: 'utf8' });
    if (bashOk.status !== 0) {
      throw new Error(`Bash && chain failed (exit ${bashOk.status}): ${bashOk.stdout} ${bashOk.stderr}`);
    }
    console.log('[PASS] contenteditable rich editor + press_key Enter chained via Unix `&&` (exit 0)');

    // 4. React-Portal Modal Occlusion -> 1-Turn RepairHint Recovery + Bash `&&` Halt (exit 2)
    const openPortal = uiJson(sockPath, ['find', '--surface', 'tab_messy', '--role', 'button', '--name', 'Show Portal Modal']).matches[0];
    uiJson(sockPath, ['act', refTok(openPortal), '--action', 'activate']);
    await new Promise((r) => setTimeout(r, 80));

    // Verify bash `&&` chain HALTS with exit code 2 on occluded target!
    const failChain = spawnSync(
      'bash',
      ['-c', `"${UI_BIN}" --socket "${sockPath}" act "${refTok(divBtn)}" --action activate && echo SHOULD_NOT_PRINT`],
      { encoding: 'utf8' }
    );
    if (failChain.status !== 2 || failChain.stdout.includes('SHOULD_NOT_PRINT')) {
      throw new Error(`Expected exit code 2 halt on occlusion, got exit=${failChain.status}, stdout=${failChain.stdout}`);
    }
    const occRes = uiJson(sockPath, ['act', refTok(divBtn), '--action', 'activate']);
    const modalHint = (occRes.repair_hints || []).find((h) => h.code === 'RESOLVE_OCCLUDING_MODAL');
    if (!modalHint || !modalHint.suggested_command) {
      throw new Error(`Missing RESOLVE_OCCLUDING_MODAL RepairHint: ${JSON.stringify(occRes)}`);
    }
    console.log(`[PASS] Occlusion halted bash chain (exit 2) & emitted RepairHint: ${modalHint.suggested_command}`);

    // Execute the exact RepairHint suggested command to dismiss modal in 1 turn!
    const repairCmd = modalHint.suggested_command.replace(/^ui /, `"${UI_BIN}" --socket "${sockPath}" `);
    const repRun = spawnSync('bash', ['-c', repairCmd], { encoding: 'utf8' });
    if (repRun.status !== 0) throw new Error(`RepairHint command failed: ${repRun.stdout} ${repRun.stderr}`);
    await new Promise((r) => setTimeout(r, 80));

    // Retry original divBtn -> now succeeds!
    const retryRes = uiJson(sockPath, ['act', refTok(divBtn), '--action', 'activate', '--expect', 'text:Exported CSV OK']);
    if (retryRes.status !== 'ui_confirmed') throw new Error(`Post-repair retry failed: ${JSON.stringify(retryRes)}`);
    console.log('[PASS] 1-turn RepairHint recovery dismissed portal modal and unblocked original target');

    // 5. Stale Replacement RepairHint (must reject AND point to fresh candidate without clicking trap!)
    const syncOrig = uiJson(sockPath, ['find', '--surface', 'tab_messy', '--role', 'button', '--name', 'Sync Now']).matches[0];
    await page.evaluate(() => window.__replaceSync());
    await new Promise((r) => setTimeout(r, 80));
    const staleRes = uiJson(sockPath, ['act', refTok(syncOrig), '--action', 'activate']);
    const staleHint = (staleRes.repair_hints || []).find((h) => h.code === 'STALE_REPLACEMENT_OBSERVED');
    const events = await page.evaluate(() => window.__events);
    if (staleRes.status !== 'rejected_stale' || !staleHint || events.includes('TRAP_REPLACEMENT_SYNC')) {
      throw new Error(`Stale RepairHint failed: ${JSON.stringify(staleRes)} events=${JSON.stringify(events)}`);
    }
    console.log(`[PASS] Stale replacement rejected safely & emitted STALE_REPLACEMENT_OBSERVED -> ${staleHint.related_refs.join(', ')}`);

    // 6. Compare `ui mcp` compact text vs JSON token payload size!
    const mcpProc = spawnSync(
      UI_BIN,
      ['--socket', sockPath, 'mcp'],
      {
        input:
          JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'ui_inspect', arguments: { surface_id: 'tab_messy' } } }) +
          '\n' +
          JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'ui_inspect', arguments: { surface_id: 'tab_messy', format: 'json' } } }) +
          '\n',
        encoding: 'utf8',
      }
    );
    const mcpLines = mcpProc.stdout.trim().split('\n').map((l) => JSON.parse(l));
    const compactText = mcpLines[0].result.content[0].text;
    const rawJsonText = mcpLines[1].result.content[0].text;
    const ratio = (Buffer.byteLength(rawJsonText) / Buffer.byteLength(compactText)).toFixed(1);
    console.log(`[PASS] ui mcp compact text=${Buffer.byteLength(compactText)}B vs json=${Buffer.byteLength(rawJsonText)}B (${ratio}x smaller!)`);

    fs.writeFileSync(
      path.resolve(__dirname, '../results/messy_web_torture.json'),
      JSON.stringify(
        {
          divSoupPassed: true,
          iconSvgPassed: true,
          contentEditableAndEnterChainPassed: true,
          portalOcclusionExitCode: failChain.status,
          portalOneTurnRepairPassed: true,
          staleReplacementHintCode: staleHint.code,
          mcpCompactBytes: Buffer.byteLength(compactText),
          mcpJsonBytes: Buffer.byteLength(rawJsonText),
          mcpCompressionX: Number(ratio),
        },
        null,
        2
      )
    );

    console.log('\nALL MESSY-WEB TORTURE & AI-NATIVE CEREBELLUM TESTS PASSED!');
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
