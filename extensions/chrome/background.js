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

chrome.runtime.onStartup.addListener(() => connectNative());
chrome.runtime.onInstalled.addListener(() => connectNative());
connectNative();
