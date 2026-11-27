const NATIVE_HOST_NAME = 'com.autobot.native';

let nativePort = null;
let reconnectDelayMs = 500;
let reconnectTimer = null;

function connectNative() {
  if (nativePort) return;
  try {
    nativePort = chrome.runtime.connectNative(NATIVE_HOST_NAME);
    reconnectDelayMs = 500;

    nativePort.postMessage({
      type: 'hello',
      client_id: `chrome_ext_${chrome.runtime.id}`,
      extension_version: chrome.runtime.getManifest().version,
    });

    nativePort.onMessage.addListener((msg) => {
      handleDaemonMessage(msg);
    });

    nativePort.onDisconnect.addListener(() => {
      const err = chrome.runtime.lastError?.message || 'port closed';
      console.warn('[AutoBot v2] Native host disconnected:', err);
      nativePort = null;
      scheduleReconnect();
    });

    // Request fresh snapshot from active tab after reconnect
    requestActiveTabSnapshot();
  } catch (e) {
    console.warn('[AutoBot v2] Failed to connectNative:', e);
    nativePort = null;
    scheduleReconnect();
  }
}

function scheduleReconnect() {
  if (reconnectTimer) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    reconnectDelayMs = Math.min(reconnectDelayMs * 2, 10000);
    connectNative();
  }, reconnectDelayMs);
}

function sendToDaemon(payload) {
  if (!nativePort) {
    connectNative();
  }
  if (!nativePort) return false;
  try {
    nativePort.postMessage(payload);
    return true;
  } catch (e) {
    console.warn('[AutoBot v2] Failed to postMessage to native host:', e);
    nativePort = null;
    scheduleReconnect();
    return false;
  }
}

function parseTabId(surfaceId) {
  const m = /^tab_(\d+)$/.exec(surfaceId || '');
  return m ? Number(m[1]) : null;
}

function sleepMs(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function sendMessageWithRetry(tabId, payload, retries = 8, delayMs = 250) {
  let lastErr = null;
  for (let i = 0; i < retries; i++) {
    try {
      return await chrome.tabs.sendMessage(tabId, payload, { frameId: 0 });
    } catch (e) {
      lastErr = e;
      if (i + 1 < retries) {
        await sleepMs(delayMs);
      }
    }
  }
  throw lastErr || new Error('Content script unreachable');
}

async function waitForTabReady(tabId, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const tab = await chrome.tabs.get(tabId);
      const isHttp = tab.url && /^https?:\/\//.test(tab.url);
      if (tab.status === 'complete') {
        if (!isHttp) return { ready: true, url: tab.url || '' };
        try {
          await chrome.tabs.sendMessage(tabId, { type: 'request_snapshot', tabId }, { frameId: 0 });
          return { ready: true, url: tab.url || '' };
        } catch {
          // Content script may still be initializing right at document_idle
        }
      }
    } catch {
      return { ready: false, url: '' };
    }
    await sleepMs(150);
  }
  return { ready: false, url: '' };
}

async function requestActiveTabSnapshot() {
  try {
    const tabs = await chrome.tabs.query({ active: true });
    for (const tab of tabs) {
      if (tab.id != null && tab.url && /^https?:\/\//.test(tab.url)) {
        chrome.tabs.sendMessage(tab.id, { type: 'request_snapshot', tabId: tab.id }, { frameId: 0 }).catch(() => {});
      }
    }
  } catch {}
}

async function handleDaemonMessage(msg) {
  if (!msg || typeof msg !== 'object') return;
  if (msg.type === 'pong') return;

  if (msg.type === 'request_snapshot') {
    const tabId = parseTabId(msg.surface_id);
    if (tabId != null) {
      chrome.tabs.sendMessage(tabId, { type: 'request_snapshot', tabId }, { frameId: 0 }).catch(() => {});
    } else {
      requestActiveTabSnapshot();
    }
    return;
  }

  if (msg.type === 'tab_open') {
    try {
      const tab = await chrome.tabs.create({ url: msg.url, active: true });
      if (tab.windowId != null) {
        await chrome.windows.update(tab.windowId, { focused: true }).catch(() => {});
      }
      const readyInfo = await waitForTabReady(tab.id, 9000);
      sendToDaemon({
        type: 'control_response',
        request_id: msg.request_id,
        ok: true,
        surface_id: `tab_${tab.id}`,
        detail: `Opened tab_${tab.id} at ${readyInfo.url || msg.url} (ready=${readyInfo.ready})`,
      });
    } catch (e) {
      sendToDaemon({
        type: 'control_response',
        request_id: msg.request_id,
        ok: false,
        detail: String(e),
      });
    }
    return;
  }

  if (msg.type === 'tab_switch') {
    const tabId = parseTabId(msg.surface_id);
    if (tabId == null) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: `Invalid surface_id '${msg.surface_id}'` });
      return;
    }
    try {
      const tab = await chrome.tabs.update(tabId, { active: true });
      if (tab.windowId != null) {
        await chrome.windows.update(tab.windowId, { focused: true }).catch(() => {});
      }
      await sendMessageWithRetry(tabId, { type: 'request_snapshot', tabId }, 3, 120).catch(() => {});
      sendToDaemon({
        type: 'control_response',
        request_id: msg.request_id,
        ok: true,
        surface_id: `tab_${tabId}`,
        detail: `Activated tab_${tabId}`,
      });
    } catch (e) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: String(e) });
    }
    return;
  }

  if (msg.type === 'tab_navigate') {
    const tabId = parseTabId(msg.surface_id);
    if (tabId == null) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: `Invalid surface_id '${msg.surface_id}'` });
      return;
    }
    try {
      await chrome.tabs.update(tabId, { url: msg.url, active: true });
      await sleepMs(150);
      const readyInfo = await waitForTabReady(tabId, 9000);
      sendToDaemon({
        type: 'control_response',
        request_id: msg.request_id,
        ok: true,
        surface_id: `tab_${tabId}`,
        detail: `Navigated tab_${tabId} to ${readyInfo.url || msg.url} (ready=${readyInfo.ready})`,
      });
    } catch (e) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: String(e) });
    }
    return;
  }

  if (msg.type === 'live_find') {
    const tabId = parseTabId(msg.surface_id);
    if (tabId == null) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: `Invalid surface_id '${msg.surface_id}'` });
      return;
    }
    try {
      const data = await sendMessageWithRetry(tabId, { type: 'live_find', tabId, query: msg.query || {} }, 6, 200);
      sendToDaemon({
        type: 'control_response',
        request_id: msg.request_id,
        ok: true,
        surface_id: `tab_${tabId}`,
        detail: 'ok',
        data,
      });
    } catch (e) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: `Live DOM search failed: ${String(e)}` });
    }
    return;
  }

  if (msg.type === 'read_page') {
    const tabId = parseTabId(msg.surface_id);
    if (tabId == null) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: `Invalid surface_id '${msg.surface_id}'` });
      return;
    }
    try {
      const data = await sendMessageWithRetry(tabId, { type: 'read_page', max_chars: msg.max_chars || 12000 }, 8, 250);
      sendToDaemon({
        type: 'control_response',
        request_id: msg.request_id,
        ok: true,
        surface_id: `tab_${tabId}`,
        detail: 'ok',
        data,
      });
    } catch (e) {
      sendToDaemon({ type: 'control_response', request_id: msg.request_id, ok: false, detail: `Content script read failed: ${String(e)}` });
    }
    return;
  }

  if (msg.type === 'action_command') {
    const tabId = parseTabId(msg.surface_id);
    if (tabId == null) {
      sendToDaemon({
        type: 'action_response',
        request_id: msg.request_id,
        status: 'not_dispatched',
        detail: `Invalid browser surface_id '${msg.surface_id}'`,
      });
      return;
    }

    try {
      const resp = await chrome.tabs.sendMessage(tabId, msg, { frameId: 0 });
      if (resp && resp.type === 'action_response') {
        sendToDaemon(resp);
      } else {
        sendToDaemon({
          type: 'action_response',
          request_id: msg.request_id,
          status: 'error',
          detail: 'No valid response from content script',
        });
      }
    } catch (e) {
      sendToDaemon({
        type: 'action_response',
        request_id: msg.request_id,
        status: 'not_dispatched',
        detail: `Content script unreachable: ${String(e)}`,
      });
    }
  }
}

chrome.runtime.onMessage.addListener((msg, sender) => {
  if (!msg || typeof msg !== 'object') return;
  if (msg.type === 'snapshot' && sender.tab?.id != null) {
    sendToDaemon({
      ...msg,
      surface_id: `tab_${sender.tab.id}`,
      active: Boolean(sender.tab.active),
    });
  }
});

chrome.tabs.onActivated.addListener(() => {
  requestActiveTabSnapshot();
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (changeInfo.status === 'complete' && tab.url && /^https?:\/\//.test(tab.url)) {
    chrome.tabs.sendMessage(tabId, { type: 'request_snapshot', tabId }, { frameId: 0 }).catch(() => {});
  }
});

chrome.tabs.onRemoved.addListener((tabId) => {
  sendToDaemon({ type: 'tab_closed', surface_id: `tab_${tabId}` });
});

chrome.runtime.onStartup.addListener(() => connectNative());
chrome.runtime.onInstalled.addListener(() => connectNative());
connectNative();
