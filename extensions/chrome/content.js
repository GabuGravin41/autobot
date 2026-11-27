/**
 * AutoBot v2 Content Perception & Grounded Action Engine.
 *
 * Works both inside Chrome MV3 extension (`chrome.runtime`) AND via direct WebSocket bridge
 * (`window.__AUTOBOT_WS_URL`) for isolated automated benchmarking.
 *
 * Key invariants:
 *  - Every observed DOM element instance gets a WeakMap-backed unique `source_id`.
 *    Destroying and recreating an identical button mints a NEW `source_id`, so old handles
 *    deterministically fail with `rejected_stale`.
 *  - Document epoch increments on SPA route changes (`pushState`/`popstate`) and reloads.
 *  - Traverses open Shadow DOM (`el.shadowRoot`) and accessible same-origin `<iframe>`s.
 *  - Verifies occlusion via `elementFromPoint(cx, cy)` and focus via `activeElement`.
 *  - Redacts `input[type="password"]` and sensitive inputs BEFORE serialization.
 */
(() => {
  if (window.__AUTOBOT_CONTENT_INSTALLED) return;
  window.__AUTOBOT_CONTENT_INSTALLED = true;

  // Only top window drives WebSocket / unified same-origin frame snapshot
  const IS_TOP = window === window.top;

  let docEpoch = 1;
  let nextElCounter = 1;
  const elToId = new WeakMap();
  const idToEl = new Map(); // source_id -> WeakRef<Element>

  function getOrAssignId(el) {
    let id = elToId.get(el);
    if (!id) {
      id = `el_${(nextElCounter++).toString(16)}`;
      elToId.set(el, id);
      idToEl.set(id, new WeakRef(el));
    }
    return id;
  }

  function lookupElement(sourceId) {
    const wr = idToEl.get(sourceId);
    if (!wr) return null;
    const el = wr.deref();
    if (!el || !el.isConnected) {
      idToEl.delete(sourceId);
      return null;
    }
    return el;
  }

  function deepActiveElement(rootDoc) {
    let active = rootDoc.activeElement;
    while (active) {
      if (active.shadowRoot && active.shadowRoot.activeElement) {
        active = active.shadowRoot.activeElement;
      } else if (active.tagName === 'IFRAME') {
        try {
          if (active.contentDocument && active.contentDocument.activeElement) {
            active = active.contentDocument.activeElement;
            continue;
          }
        } catch {}
        break;
      } else {
        break;
      }
    }
    return active;
  }

  function isElementVisible(el) {
    const win = el.ownerDocument?.defaultView || window;
    const style = win.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }

  function isElementEnabled(el) {
    if (el.disabled === true) return false;
    if (el.getAttribute('aria-disabled') === 'true') return false;
    let cur = el;
    while (cur && cur.nodeType === 1) {
      if (cur.hasAttribute('inert') || (cur.tagName === 'FIELDSET' && cur.disabled)) {
        return false;
      }
      cur = cur.parentElement || (cur.getRootNode() instanceof ShadowRoot ? cur.getRootNode().host : null);
    }
    return true;
  }

  function isElementOccluded(el) {
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return false;
    const win = el.ownerDocument?.defaultView || window;
    // If element is off-viewport, occlusion cannot be hit-tested without scrolling
    if (rect.bottom < 0 || rect.right < 0 || rect.top > win.innerHeight || rect.left > win.innerWidth) {
      return false;
    }
    const cx = Math.min(Math.max(rect.left + rect.width / 2, 1), win.innerWidth - 1);
    const cy = Math.min(Math.max(rect.top + rect.height / 2, 1), win.innerHeight - 1);

    const root = el.getRootNode();
    let hit =
      root instanceof ShadowRoot && typeof root.elementFromPoint === 'function'
        ? root.elementFromPoint(cx, cy)
        : el.ownerDocument.elementFromPoint(cx, cy);

    // Also check top-level document hit-test for modals covering shadow hosts or iframes
    const docHit = el.ownerDocument.elementFromPoint(cx, cy);
    if (docHit && root instanceof ShadowRoot && docHit !== root.host && !root.host.contains(docHit)) {
      return true;
    }

    if (!hit) return false;
    if (hit === el || el.contains(hit)) return false;
    // Check if hit is inside el's shadowRoot or label associated with el
    if (hit.tagName === 'LABEL' && hit.control === el) return false;
    return true;
  }

  function computeRole(el) {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit.toLowerCase();
    if (el.isContentEditable && el.getAttribute('contenteditable') !== 'false') {
      const parentEditable = el.parentElement?.isContentEditable;
      if (!parentEditable) return 'textbox';
    }
    const tag = el.tagName.toLowerCase();
    if (tag === 'button') return 'button';
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textarea';
    if (tag === 'canvas') return 'canvas';
    if (tag === 'dialog') return 'dialog';
    if (tag === 'nav') return 'navigation';
    if (tag === 'header') return 'banner';
    if (tag === 'main') return 'main';
    if (tag === 'form') return 'form';
    if (tag === 'h1' || tag === 'h2' || tag === 'h3') return 'heading';
    if (tag === 'input') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'password') return 'password';
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
      return 'textbox';
    }
    // Div-soup rescue: clickable non-semantic leaf controls (React/Tailwind/MUI patterns)
    if (tag === 'div' || tag === 'span' || tag === 'li') {
      const hasInteractiveChild = Boolean(
        el.querySelector('button,a[href],input,select,textarea,[role="button"],[role="link"],[tabindex="0"]')
      );
      if (!hasInteractiveChild) {
        const hasClickHint =
          el.hasAttribute('onclick') ||
          el.getAttribute('tabindex') === '0' ||
          el.hasAttribute('aria-haspopup') ||
          (el.dataset?.action != null);
        if (hasClickHint) return 'button';
        const win = el.ownerDocument?.defaultView || window;
        const style = win.getComputedStyle(el);
        if (style?.cursor === 'pointer' && el.children.length <= 2) {
          const txt = (el.textContent || '').trim();
          const hasIcon = Boolean(el.querySelector('svg,img'));
          if ((txt.length > 0 && txt.length <= 48) || hasIcon) {
            return 'button';
          }
        }
      }
    }
    return 'generic';
  }

  function computeName(el) {
    const ariaLabel = el.getAttribute('aria-label');
    if (ariaLabel && ariaLabel.trim()) return ariaLabel.trim();

    const labelledBy = el.getAttribute('aria-labelledby');
    if (labelledBy) {
      const root = el.getRootNode();
      const parts = labelledBy
        .split(/\s+/)
        .map((id) => root.getElementById?.(id)?.textContent?.trim())
        .filter(Boolean);
      if (parts.length) return parts.join(' ');
    }

    if (el.labels && el.labels.length > 0) {
      const txt = Array.from(el.labels)
        .map((l) => l.textContent?.trim())
        .filter(Boolean)
        .join(' ');
      if (txt) return txt;
    }

    if (el.id) {
      const root = el.getRootNode();
      const lbl = root.querySelector?.(`label[for="${CSS.escape(el.id)}"]`);
      if (lbl && lbl.textContent?.trim()) return lbl.textContent.trim();
    }

    const parentLabel = el.closest?.('label');
    if (parentLabel && parentLabel.textContent?.trim()) {
      return parentLabel.textContent.trim();
    }

    const placeholder = el.getAttribute('placeholder') || el.getAttribute('data-placeholder');
    if (placeholder && placeholder.trim()) return placeholder.trim();

    const title = el.getAttribute('title') || el.getAttribute('data-tooltip');
    if (title && title.trim()) return title.trim();

    // Icon-only button rescue: img[alt], svg > title, svg[aria-label], data-testid
    const imgAlt = el.querySelector?.('img[alt]')?.getAttribute('alt')?.trim();
    if (imgAlt) return imgAlt;
    const svgTitle = el.querySelector?.('svg title')?.textContent?.trim();
    if (svgTitle) return svgTitle;
    const svgAria = el.querySelector?.('svg[aria-label]')?.getAttribute('aria-label')?.trim();
    if (svgAria) return svgAria;

    const tag = el.tagName.toLowerCase();
    const role = el.getAttribute('role') || '';
    if (
      tag === 'button' ||
      tag === 'a' ||
      tag === 'h1' ||
      tag === 'h2' ||
      tag === 'h3' ||
      role === 'button' ||
      role === 'status' ||
      role === 'alert' ||
      role === 'menuitem' ||
      role === 'tab' ||
      ((tag === 'div' || tag === 'span' || tag === 'li') && computeRole(el) === 'button')
    ) {
      const txt = (el.textContent || '').replace(/\s+/g, ' ').trim();
      if (txt) return txt.slice(0, 160);
    }

    const testId = el.getAttribute('data-testid');
    if (testId && testId.trim()) return testId.trim();

    // Sibling-caption fallback for template/card buttons (e.g. Google Docs "Blank document" card
    // where <div role="button"> wraps only a thumbnail and its label sits in an adjacent sibling)
    if (role === 'button' || ((tag === 'div' || tag === 'span') && computeRole(el) === 'button')) {
      const parent = el.parentElement;
      if (parent && parent.children.length <= 5) {
        const captions = [];
        for (const sib of parent.children) {
          if (sib === el) continue;
          const sibRole = sib.getAttribute?.('role');
          if (sibRole === 'button' || sib.tagName === 'BUTTON' || sib.tagName === 'A') continue;
          const txt = (sib.textContent || '').replace(/\s+/g, ' ').trim();
          if (txt && txt.length <= 64) {
            captions.push(txt);
          }
        }
        if (captions.length > 0) {
          return captions.join(' - ').slice(0, 80);
        }
      }
    }

    return null;
  }

  function isSearchOrHeaderControl(el, role, name) {
    if (role === 'search' || role === 'searchbox') return true;
    if (el.tagName === 'INPUT' && (el.getAttribute('type') || '').toLowerCase() === 'search') return true;
    const accessKey = (el.getAttribute('accesskey') || '').toLowerCase();
    if (accessKey === 'f') return true;
    if (el.closest?.('[role="search"], #p-search, header, [role="banner"]')) return true;
    if (name && name.toLowerCase().includes('search')) return true;
    return false;
  }

  function computeLandmark(el, frameLabel) {
    let cur = el.parentElement || (el.getRootNode() instanceof ShadowRoot ? el.getRootNode().host : null);
    while (cur && cur.nodeType === 1) {
      const role = cur.getAttribute('role');
      const tag = cur.tagName.toLowerCase();
      const aria = cur.getAttribute('aria-label');
      if (aria && (tag === 'section' || tag === 'nav' || tag === 'form' || role === 'dialog' || role === 'region' || role === 'alert')) {
        return aria.trim();
      }
      if (role === 'dialog' || role === 'alert') {
        const heading = cur.querySelector('h1,h2,h3,strong');
        if (heading?.textContent?.trim()) return heading.textContent.trim();
        return role;
      }
      if (tag === 'section' || tag === 'form') {
        const heading = cur.querySelector('h1,h2,h3,legend');
        if (heading?.textContent?.trim()) return heading.textContent.trim();
      }
      cur = cur.parentElement || (cur.getRootNode() instanceof ShadowRoot ? cur.getRootNode().host : null);
    }
    return frameLabel || null;
  }

  function computeCapabilities(el, role) {
    const caps = [];
    if (role === 'button' || role === 'link' || role === 'menuitem' || role === 'tab') {
      caps.push('activate', 'focus');
    } else if (role === 'checkbox' || role === 'radio') {
      caps.push('set_checked', 'activate', 'focus');
    } else if (role === 'textbox' || role === 'password' || role === 'textarea') {
      caps.push('set_value', 'type_text', 'focus');
    } else if (role === 'combobox') {
      caps.push('select_option', 'focus');
    }
    if (caps.length > 0) caps.push('scroll');
    return caps;
  }

  function isSensitiveInput(el, role) {
    if (role === 'password') return true;
    const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
    if (ac.includes('password') || ac.includes('one-time-code') || ac.includes('cc-')) return true;
    return false;
  }

  const INTERESTING_ROLES = new Set([
    'button',
    'checkbox',
    'radio',
    'textbox',
    'searchbox',
    'password',
    'textarea',
    'combobox',
    'link',
    'dialog',
    'alert',
    'status',
    'canvas',
    'tab',
    'menuitem',
  ]);

  // LRU set of source_ids pinned by `live_find` so they are ALWAYS included in snapshots
  const pinnedSourceIds = [];
  function pinSourceId(id) {
    const idx = pinnedSourceIds.indexOf(id);
    if (idx !== -1) pinnedSourceIds.splice(idx, 1);
    pinnedSourceIds.push(id);
    if (pinnedSourceIds.length > 60) pinnedSourceIds.shift();
  }

  function collectFromRoot(root, frameId, frameLabel, activeEl, out) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
    let node = walker.nextNode();
    while (node) {
      const el = node;
      const role = computeRole(el);

      if (INTERESTING_ROLES.has(role)) {
        const visible = isElementVisible(el);
        const isModal = el.getAttribute('aria-modal') === 'true' || role === 'dialog';
        // Skip hidden dialogs/toasts unless visible
        if (visible || role === 'checkbox' || role === 'textbox' || role === 'searchbox' || role === 'button' || role === 'combobox') {
          const sourceId = getOrAssignId(el);
          const sensitive = isSensitiveInput(el, role);
          const rect = el.getBoundingClientRect();
          const name = computeName(el);
          const searchOrHeader = isSearchOrHeaderControl(el, role, name);

          let val = null;
          if (!sensitive) {
            if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') {
              val = el.value ?? '';
            } else if (el.isContentEditable) {
              val = (el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 400);
            } else if (role === 'status' || role === 'alert') {
              val = (el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 200);
            }
          }

          out.push({
            source_id: sourceId,
            frame_id: frameId,
            landmark: computeLandmark(el, frameLabel),
            role: role === 'searchbox' ? 'textbox' : role,
            name,
            description: el.getAttribute('aria-description') || null,
            value: sensitive ? null : val,
            sensitive,
            visible,
            enabled: isElementEnabled(el),
            focused: activeEl === el,
            checked: role === 'checkbox' || role === 'radio' ? Boolean(el.checked) : null,
            selected: null,
            expanded: el.hasAttribute('aria-expanded') ? el.getAttribute('aria-expanded') === 'true' : null,
            modal: isModal ? visible : false,
            occluded: visible ? isElementOccluded(el) : false,
            capabilities: computeCapabilities(el, role === 'searchbox' ? 'textbox' : role),
            rect: [Math.round(rect.x), Math.round(rect.y), Math.round(rect.width), Math.round(rect.height)],
            _search_or_header: searchOrHeader,
          });
        }
      }

      // Traverse open Shadow DOM!
      if (el.shadowRoot) {
        collectFromRoot(el.shadowRoot, frameId, computeLandmark(el, frameLabel), activeEl, out);
      }

      // Traverse accessible same-origin iframes!
      if (el.tagName === 'IFRAME') {
        try {
          const childDoc = el.contentDocument;
          if (childDoc && childDoc.body) {
            const childFrameId = el.id ? `frame_${el.id}` : `frame_${getOrAssignId(el)}`;
            const childLabel = el.getAttribute('title') || computeLandmark(el, frameLabel);
            collectFromRoot(childDoc.body, childFrameId, childLabel, activeEl, out);
          }
        } catch {
          // Cross-origin iframe: honestly skipped
        }
      }

      node = walker.nextNode();
    }
  }

  function nodePriority(n) {
    if (pinnedSourceIds.includes(n.source_id)) return 0;
    if (n.modal || n.role === 'dialog' || n.role === 'alert') return 0;
    if (n.focused) return 1;
    if (n._search_or_header && n.visible) return 1;
    if (
      n.role === 'button' ||
      n.role === 'textbox' ||
      n.role === 'password' ||
      n.role === 'textarea' ||
      n.role === 'checkbox' ||
      n.role === 'radio' ||
      n.role === 'combobox' ||
      n.role === 'tab' ||
      n.role === 'menuitem'
    ) {
      return n.visible ? 2 : 5;
    }
    if (n.role === 'status' || n.role === 'canvas') return 3;
    if (n.role === 'link') {
      const inViewport =
        n.visible &&
        Array.isArray(n.rect) &&
        n.rect[1] >= -100 &&
        n.rect[1] <= window.innerHeight + 200;
      return inViewport ? 4 : 6;
    }
    return 7;
  }

  const MAX_SNAPSHOT_NODES = 350;

  function buildSnapshot(surfaceId) {
    const activeEl = deepActiveElement(document);
    let nodes = [];
    if (document.body) {
      collectFromRoot(document.body, 'frame_main', null, activeEl, nodes);
    }
    const totalNodes = nodes.length;
    // Bound huge real-world DOMs (e.g., 1,700-link Wikipedia articles) at the source
    // so Native Messaging frames stay compact (<100 KB) and fast!
    if (nodes.length > MAX_SNAPSHOT_NODES) {
      nodes.sort((a, b) => nodePriority(a) - nodePriority(b));
      nodes = nodes.slice(0, MAX_SNAPSHOT_NODES);
    }
    // Strip internal priority helper field before sending over wire
    for (const n of nodes) {
      delete n._search_or_header;
    }
    return {
      type: 'snapshot',
      surface_id: surfaceId,
      title: document.title || location.pathname,
      url: location.href,
      epoch: docEpoch,
      active: document.hasFocus(),
      total_nodes: totalNodes,
      nodes,
    };
  }

  function runLiveFind(query) {
    const activeEl = deepActiveElement(document);
    const allNodes = [];
    if (document.body) {
      collectFromRoot(document.body, 'frame_main', null, activeEl, allNodes);
    }
    const wantRole = query.role ? String(query.role).toLowerCase() : null;
    const wantName = query.name ? String(query.name).toLowerCase() : null;
    const exact = Boolean(query.exact_name);
    const reqVis = Boolean(query.require_visible);
    const reqEn = Boolean(query.require_enabled);
    const limit = Math.min(Number(query.max_results || 20), 40);

    const matched = [];
    for (const n of allNodes) {
      if (reqVis && !n.visible) continue;
      if (reqEn && !n.enabled) continue;
      if (wantRole && n.role.toLowerCase() !== wantRole) continue;
      if (wantName) {
        const hay = (n.name || '').toLowerCase();
        if (exact ? hay !== wantName : !hay.includes(wantName)) continue;
      }
      matched.push(n);
      pinSourceId(n.source_id);
      if (matched.length >= limit) break;
    }
    // Immediately push updated snapshot so daemon ledger mints real NodeRefs for pinned matches!
    publishNow();
    return {
      ok: true,
      matched_count: matched.length,
      total_nodes: allNodes.length,
    };
  }

  function executeCommand(cmd) {
    const { request_id, source_id, epoch, action } = cmd;

    // 1. Epoch check (navigation invalidates ALL old handles immediately!)
    if (epoch !== docEpoch) {
      return {
        type: 'action_response',
        request_id,
        status: 'rejected_stale',
        detail: `Document epoch mismatch: handle epoch=${epoch}, current=${docEpoch}`,
      };
    }

    // 2. WeakMap / isConnected identity check (rerender replacement rejected immediately!)
    const el = lookupElement(source_id);
    if (!el) {
      return {
        type: 'action_response',
        request_id,
        status: 'rejected_stale',
        detail: `Element '${source_id}' is detached or no longer exists in live DOM`,
      };
    }

    // 3. Interactability & occlusion re-check immediately before dispatch
    const actionType = action.type;
    if (actionType !== 'scroll_into_view' && actionType !== 'focus') {
      if (!isElementVisible(el)) {
        return {
          type: 'action_response',
          request_id,
          status: 'not_dispatched',
          detail: `Element '${source_id}' is not visible`,
        };
      }
      if (!isElementEnabled(el)) {
        return {
          type: 'action_response',
          request_id,
          status: 'not_dispatched',
          detail: `Element '${source_id}' is disabled`,
        };
      }
      // Scroll into view first if off-viewport before occlusion check
      const rect = el.getBoundingClientRect();
      const win = el.ownerDocument?.defaultView || window;
      if (rect.top < 0 || rect.bottom > win.innerHeight) {
        el.scrollIntoView({ block: 'center', inline: 'center' });
      }
      if (isElementOccluded(el)) {
        return {
          type: 'action_response',
          request_id,
          status: 'rejected_occluded',
          detail: `Element '${source_id}' is occluded by another element (e.g. modal overlay)`,
        };
      }
    }

    // 4. Focus verification right before TypeText!
    if (actionType === 'type_text') {
      const currentFocused = deepActiveElement(document);
      if (currentFocused !== el) {
        return {
          type: 'action_response',
          request_id,
          status: 'rejected_focus_mismatch',
          detail: `Focus guard blocked TypeText: activeElement is '${currentFocused?.id || currentFocused?.tagName || 'none'}', not target '${source_id}'`,
        };
      }
    }

    try {
      if (actionType === 'activate') {
        el.click();
      } else if (actionType === 'focus') {
        el.focus();
      } else if (actionType === 'scroll_into_view') {
        el.scrollIntoView({ block: 'center', inline: 'center' });
      } else if (actionType === 'set_checked') {
        if (Boolean(el.checked) !== Boolean(action.checked)) {
          el.click();
        }
      } else if (actionType === 'set_value') {
        el.focus();
        if (el.isContentEditable) {
          el.textContent = action.value;
        } else {
          el.value = action.value;
        }
        el.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, data: action.value }));
        el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
      } else if (actionType === 'select_option') {
        el.value = action.value;
        el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
        el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
      } else if (actionType === 'type_text') {
        if (el.isContentEditable) {
          el.textContent = (el.textContent || '') + action.text;
        } else {
          const cur = el.value || '';
          el.value = cur + action.text;
        }
        el.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, data: action.text }));
        el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
      } else if (actionType === 'press_key') {
        const key = action.key || 'Enter';
        el.focus();
        el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, composed: true, cancelable: true }));
        el.dispatchEvent(new KeyboardEvent('keypress', { key, bubbles: true, composed: true, cancelable: true }));
        el.dispatchEvent(new KeyboardEvent('keyup', { key, bubbles: true, composed: true, cancelable: true }));
        if (key === 'Enter' && el.form && typeof el.form.requestSubmit === 'function') {
          el.form.requestSubmit();
        }
      } else {
        return {
          type: 'action_response',
          request_id,
          status: 'not_dispatched',
          detail: `Unsupported browser action '${actionType}'`,
        };
      }

      return {
        type: 'action_response',
        request_id,
        status: 'ok',
        detail: `Executed ${actionType} on ${source_id}`,
      };
    } catch (e) {
      return {
        type: 'action_response',
        request_id,
        status: 'error',
        detail: String(e),
      };
    }
  }

  // Increment epoch on SPA history navigation!
  if (IS_TOP) {
    const origPushState = history.pushState.bind(history);
    history.pushState = (...args) => {
      const res = origPushState(...args);
      docEpoch += 1;
      schedulePublish();
      return res;
    };
    window.addEventListener('popstate', () => {
      docEpoch += 1;
      schedulePublish();
    });
  }

  let publishTimer = null;
  let transportSend = null;
  let surfaceId = 'tab_0';

  function publishNow() {
    if (!IS_TOP || !transportSend) return;
    transportSend(buildSnapshot(surfaceId));
  }

  function schedulePublish() {
    if (!IS_TOP || !transportSend) return;
    if (publishTimer) clearTimeout(publishTimer);
    publishTimer = setTimeout(() => {
      publishTimer = null;
      publishNow();
    }, 35);
  }

  // Observe DOM mutations (including inside open Shadow DOM & same-origin iframes)
  if (IS_TOP) {
    const observer = new MutationObserver(() => schedulePublish());
    const attachObservers = () => {
      if (document.body) {
        observer.observe(document.body, {
          childList: true,
          subtree: true,
          attributes: true,
          characterData: true,
        });
        document.querySelectorAll('*').forEach((el) => {
          if (el.shadowRoot) {
            observer.observe(el.shadowRoot, {
              childList: true,
              subtree: true,
              attributes: true,
              characterData: true,
            });
          }
          if (el.tagName === 'IFRAME') {
            try {
              if (el.contentDocument?.body) {
                observer.observe(el.contentDocument.body, {
                  childList: true,
                  subtree: true,
                  attributes: true,
                  characterData: true,
                });
              }
            } catch {}
          }
        });
      }
    };
    attachObservers();
    document.addEventListener('focusin', schedulePublish, true);
    document.addEventListener('focusout', schedulePublish, true);
    document.addEventListener('change', schedulePublish, true);
    document.addEventListener('input', schedulePublish, true);
  }

  // Transport 1: Chrome Extension MV3 runtime messaging
  if (typeof chrome !== 'undefined' && chrome.runtime && chrome.runtime.onMessage) {
    transportSend = (msg) => {
      try {
        chrome.runtime.sendMessage(msg).catch(() => {});
      } catch {}
    };
    chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
      if (msg.type === 'request_snapshot') {
        if (msg.tabId != null) surfaceId = `tab_${msg.tabId}`;
        publishNow();
        sendResponse({ ok: true });
        return;
      }
      if (msg.type === 'live_find') {
        if (msg.tabId != null) surfaceId = `tab_${msg.tabId}`;
        const res = runLiveFind(msg.query || {});
        sendResponse(res);
        return;
      }
      if (msg.type === 'read_page') {
        // If Overleaf's compiler logs pane is visibly open, prioritize reading compiler diagnostics!
        let logsPane = document.querySelector('.logs-pane, [data-testid="logs-pane"], .pdf-logs, [class*="logs-pane"]');
        if (!logsPane || !isElementVisible(logsPane)) {
          const clearBtn = Array.from(document.querySelectorAll('button')).find(
            (b) => isElementVisible(b) && (b.textContent || '').includes('Clear cached files')
          );
          if (clearBtn) {
            logsPane = clearBtn.closest('section, aside, [role="tabpanel"], [class*="logs"], [class*="pane"]') || clearBtn.parentElement?.parentElement;
          }
        }
        const logsVisible = logsPane && isElementVisible(logsPane);
        const root =
          (logsVisible ? logsPane : null) ||
          document.querySelector('#mw-content-text .mw-parser-output') ||
          document.querySelector('main') ||
          document.querySelector('article') ||
          document.body;
        let raw = '';
        if (root) {
          const clone = root.cloneNode(true);
          clone.querySelectorAll('script,style,noscript,.mw-editsection,.navbox,.reflist,table.infobox,sup.reference').forEach((n) => n.remove());
          raw = (clone.textContent || '').replace(/[ \t]+/g, ' ').replace(/\n{3,}/g, '\n\n').trim();
        }
        const limit = Number(msg.max_chars || 12000);
        sendResponse({
          title: document.title || '',
          url: location.href,
          text: raw.slice(0, limit),
          total_chars: raw.length,
          truncated: raw.length > limit,
        });
        return;
      }
      if (msg.type === 'action_command') {
        const res = executeCommand(msg);
        sendResponse(res);
        schedulePublish();
        return;
      }
    });
    if (IS_TOP) schedulePublish();
  }

  // Transport 2: Direct WebSocket bridge (used in isolated benchmark Chrome profile)
  window.__autobotConnectWs = (wsUrl, customSurfaceId = 'tab_bench') => {
    surfaceId = customSurfaceId;
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      ws.addEventListener('open', () => {
        transportSend = (msg) => {
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(JSON.stringify(msg));
          }
        };
        transportSend({ type: 'hello', client_id: surfaceId, extension_version: '0.1.0-ws' });
        publishNow();
        resolve(ws);
      });
      ws.addEventListener('message', (ev) => {
        try {
          const msg = JSON.parse(ev.data);
          if (msg.type === 'request_snapshot') {
            publishNow();
          } else if (msg.type === 'action_command') {
            const resp = executeCommand(msg);
            transportSend(resp);
            // Push immediate post-action snapshot so wait/postcondition engine sees fresh DOM!
            publishNow();
          }
        } catch {}
      });
      ws.addEventListener('error', (err) => reject(err));
    });
  };

  // Transport 3: Custom host-exposed bridge (CSP-safe test transport mirroring chrome.runtime)
  window.__autobotConnectCustomBridge = (customSurfaceId = 'tab_custom') => {
    surfaceId = customSurfaceId;
    transportSend = (msg) => {
      if (typeof window.__autobotBridgeSend === 'function') {
        window.__autobotBridgeSend(JSON.stringify(msg));
      }
    };
    window.__autobotBridgeReceive = (raw) => {
      try {
        const msg = JSON.parse(raw);
        if (msg.type === 'request_snapshot') {
          publishNow();
        } else if (msg.type === 'action_command') {
          const resp = executeCommand(msg);
          transportSend(resp);
          publishNow();
        }
      } catch {}
    };
    publishNow();
  };

  window.__autobotPublishNow = publishNow;
})();
