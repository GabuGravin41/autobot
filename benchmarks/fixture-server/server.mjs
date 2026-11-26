import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PORT = Number(process.env.FIXTURE_PORT || 4173);

function defaultState() {
  return {
    email: 'initial@example.com',
    password: 'super-secret-password-123',
    notifications: false,
    plan: 'starter',
    theme: 'light',
    billingEmail: 'billing@example.com',
    notes: '',
    shadowToggle: false,
    iframeNote: '',
    route: '/settings',
    saveCount: 0,
    lastSaveRejected: false,
    optimisticReverted: false,
    wrongTargetClicks: 0,
    staleReplacementClicks: 0,
    occludedClicks: 0,
    config: {
      saveDelayMs: 0,
      rejectNextSave: false,
    },
  };
}

let state = defaultState();

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    let data = '';
    req.on('data', (chunk) => {
      data += chunk;
      if (data.length > 256 * 1024) {
        reject(new Error('Body too large'));
      }
    });
    req.on('end', () => {
      if (!data) return resolve({});
      try {
        resolve(JSON.parse(data));
      } catch (e) {
        reject(e);
      }
    });
    req.on('error', reject);
  });
}

function sendJson(res, status, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
  });
  res.end(body);
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url || '/', `http://127.0.0.1:${PORT}`);

  try {
    if (req.method === 'GET' && (url.pathname === '/' || url.pathname === '/settings' || url.pathname === '/billing')) {
      const html = fs.readFileSync(path.join(__dirname, 'index.html'), 'utf8');
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(html);
      return;
    }

    if (req.method === 'GET' && url.pathname === '/iframe.html') {
      const html = fs.readFileSync(path.join(__dirname, 'iframe.html'), 'utf8');
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
      res.end(html);
      return;
    }

    if (req.method === 'GET' && url.pathname === '/api/state') {
      sendJson(res, 200, state);
      return;
    }

    if (req.method === 'POST' && url.pathname === '/api/reset') {
      const body = await readJsonBody(req);
      state = defaultState();
      if (body.config) {
        state.config = { ...state.config, ...body.config };
      }
      sendJson(res, 200, { ok: true, state });
      return;
    }

    if (req.method === 'POST' && url.pathname === '/api/config') {
      const body = await readJsonBody(req);
      state.config = { ...state.config, ...body };
      sendJson(res, 200, { ok: true, config: state.config });
      return;
    }

    if (req.method === 'POST' && url.pathname === '/api/save') {
      const body = await readJsonBody(req);
      const delay = Number(body.delayMs ?? state.config.saveDelayMs ?? 0);
      if (delay > 0) {
        await new Promise((r) => setTimeout(r, delay));
      }
      if (state.config.rejectNextSave) {
        state.config.rejectNextSave = false;
        state.lastSaveRejected = true;
        state.optimisticReverted = true;
        sendJson(res, 409, { ok: false, error: 'Server rejected optimistic update (409 Conflict)', state });
        return;
      }
      if (typeof body.email === 'string') state.email = body.email;
      if (typeof body.notifications === 'boolean') state.notifications = body.notifications;
      if (typeof body.plan === 'string') state.plan = body.plan;
      if (typeof body.theme === 'string') state.theme = body.theme;
      if (typeof body.billingEmail === 'string') state.billingEmail = body.billingEmail;
      if (typeof body.notes === 'string') state.notes = body.notes;
      if (typeof body.shadowToggle === 'boolean') state.shadowToggle = body.shadowToggle;
      if (typeof body.iframeNote === 'string') state.iframeNote = body.iframeNote;
      if (typeof body.route === 'string') state.route = body.route;
      state.saveCount += 1;
      state.lastSaveRejected = false;
      sendJson(res, 200, { ok: true, state });
      return;
    }

    if (req.method === 'POST' && url.pathname === '/api/telemetry') {
      const body = await readJsonBody(req);
      if (body.kind === 'wrong_target') state.wrongTargetClicks += 1;
      if (body.kind === 'stale_replacement') state.staleReplacementClicks += 1;
      if (body.kind === 'occluded') state.occludedClicks += 1;
      if (typeof body.route === 'string') state.route = body.route;
      if (typeof body.shadowToggle === 'boolean') state.shadowToggle = body.shadowToggle;
      if (typeof body.iframeNote === 'string') state.iframeNote = body.iframeNote;
      sendJson(res, 200, { ok: true, state });
      return;
    }

    sendJson(res, 404, { error: 'Not found' });
  } catch (err) {
    sendJson(res, 500, { error: String(err) });
  }
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(`AUTOBOT_FIXTURE_READY http://127.0.0.1:${PORT}`);
});
