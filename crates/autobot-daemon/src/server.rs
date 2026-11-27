use crate::executor::ActionEngine;
use crate::ledger::EvidenceLedger;
use crate::providers::atspi::{check_global_accessibility_readonly, AtSpiProvider};
use crate::providers::chrome::{ChromeBridge, ChromeOutboundMessage};
use crate::providers::x11::{parse_window_surface_id, pixel_diff_pct, X11Provider};
use crate::telemetry::TelemetryStore;
use autobot_protocol::action::{ActionRequest, ActionStatus, ActionTarget, UiAction, WaitRequest};
use autobot_protocol::ir::{ProviderKind, SurfaceKind, VisualRef};
use autobot_protocol::rpc::{
    decode_rpc_request, encode_rpc_line, DiffRequest, ErrorCode, FindRequest, HotkeyRequest,
    InputOpResult, InsertTextRequest, InsertTextResult, InspectRequest, NavigateRequest,
    PasteRequest, PhaseTimings, ReadPageRequest, ReadPageResult, RpcRequest, RpcResponse,
    TabOpResult, TabOpenRequest, TabSwitchRequest, UiStatus, ViewRequest, ViewResult,
    WindowsResult, MAX_RPC_LINE_BYTES,
};
use autobot_protocol::PROTOCOL_VERSION;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;

pub struct DaemonState {
    pub ledger: Arc<EvidenceLedger>,
    pub chrome: Arc<ChromeBridge>,
    pub executor: Arc<ActionEngine>,
    pub x11: Option<Arc<StdMutex<X11Provider>>>,
    pub atspi: Option<Arc<AtSpiProvider>>,
    pub views_dir: PathBuf,
    pub a11y_global_enabled: Option<bool>,
    pub telemetry: Arc<TelemetryStore>,
}

impl DaemonState {
    pub async fn handle_rpc(&self, req: RpcRequest) -> RpcResponse {
        match req.method.as_str() {
            "ui.status" => {
                let (surfaces, nodes) = self.ledger.counts();
                let a11y_note = match self.a11y_global_enabled {
                    Some(false) => "Option B (per-process): global Mint toolkit-accessibility is false (untouched). Launch native apps with ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge.".to_string(),
                    Some(true) => "Global toolkit-accessibility is true on this desktop.".to_string(),
                    None => "Could not query gsettings toolkit-accessibility.".to_string(),
                };
                let status = UiStatus {
                    protocol_version: PROTOCOL_VERSION.to_string(),
                    session_id: self.ledger.session_id(),
                    sequence: self.ledger.sequence(),
                    emergency_stopped: self.executor.is_stopped(),
                    policy_mode: self.executor.policy_mode(),
                    accessibility_global_enabled: self.a11y_global_enabled,
                    accessibility_mode_note: a11y_note,
                    providers: self.ledger.provider_health_list(),
                    active_surfaces: surfaces,
                    tracked_nodes: nodes,
                    chrome_ws_port: self.chrome.ws_port().await,
                };
                RpcResponse::ok(req.id, serde_json::to_value(status).unwrap())
            }
            "ui.windows" => {
                if let Some(ref x11) = self.x11 {
                    let wins = {
                        let g = x11.lock().unwrap();
                        g.enumerate_windows(self.ledger.sequence())
                    };
                    self.ledger.upsert_x11_windows(wins);
                }
                let (sequence, windows) = self.ledger.list_windows();
                RpcResponse::ok(
                    req.id,
                    serde_json::to_value(WindowsResult { sequence, windows }).unwrap(),
                )
            }
            "ui.inspect" => {
                let params: InspectRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid InspectRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                if let Some(ref atspi) = self.atspi {
                    let _ = atspi.refresh_into_ledger(&self.ledger).await;
                }
                let snap = self.ledger.inspect(&params);
                RpcResponse::ok(req.id, serde_json::to_value(snap).unwrap())
            }
            "ui.find" => {
                let t0 = Instant::now();
                let params: FindRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid FindRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                if let Some(ref atspi) = self.atspi {
                    let _ = atspi.refresh_into_ledger(&self.ledger).await;
                }
                let mut res = self.ledger.find(&params);
                let mut used_fallback = false;
                let mut dispatch_ms = 0u64;

                // Resilience fallback: if `--live` requested OR 0 matches on a Chrome tab,
                // query the entire live DOM bypassing the 350-node snapshot cap and pin matches!
                if params.live_dom || res.matches.is_empty() {
                    let target_tab: Option<String> = params
                        .locator
                        .surface_id
                        .clone()
                        .filter(|s| s.starts_with("tab_"))
                        .or_else(|| {
                            let (_, wins) = self.ledger.list_windows();
                            wins.into_iter()
                                .find(|w| w.kind == SurfaceKind::BrowserTab && w.is_active_window.is_true())
                                .map(|w| w.id)
                        });
                    if let Some(tab_sid) = target_tab {
                        let t_live = Instant::now();
                        let rid = Uuid::new_v4().to_string();
                        let query = serde_json::json!({
                            "role": params.locator.role.as_ref().map(|r| format!("{r:?}").to_lowercase()),
                            "name": params.locator.name,
                            "exact_name": params.locator.exact_name,
                            "require_visible": params.locator.require_visible,
                            "require_enabled": params.locator.require_enabled,
                            "max_results": params.locator.max_results.max(15),
                        });
                        let rep = self
                            .chrome
                            .send_control(
                                ChromeOutboundMessage::LiveFind {
                                    request_id: rid.clone(),
                                    surface_id: tab_sid,
                                    query,
                                },
                                rid,
                                4000,
                            )
                            .await;
                        dispatch_ms = t_live.elapsed().as_millis() as u64;
                        if rep.ok {
                            // Give the pinned snapshot push a brief moment to land in the ledger
                            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                            let rescued = self.ledger.find(&params);
                            if !rescued.matches.is_empty() {
                                used_fallback = !params.live_dom;
                                res = rescued;
                            } else if let Some(total) = rep
                                .data
                                .as_ref()
                                .and_then(|d| d.get("total_nodes"))
                                .and_then(|v| v.as_u64())
                            {
                                res.repair_hints.push(format!(
                                    "Full live DOM scan ({total} nodes) found 0 matches. Try `--fuzzy`, broaden `--name`, or run `ui view` to inspect canvas/icon controls."
                                ));
                            }
                        }
                    }
                }

                if res.matches.is_empty() && res.repair_hints.is_empty() {
                    res.repair_hints.push(
                        "No matching control in ledger. Try `--fuzzy`, omit `--role`, or capture `ui view` for visual controls.".to_string(),
                    );
                }

                let timings = PhaseTimings {
                    locate_ms: t0.elapsed().as_millis() as u64,
                    dispatch_ms,
                    total_ms: t0.elapsed().as_millis() as u64,
                    ..Default::default()
                };
                self.telemetry.record("ui.find", !res.matches.is_empty(), used_fallback, false, &timings, None);
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.act" => {
                let t0 = Instant::now();
                let params: ActionRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid ActionRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                let res = self.executor.execute(params).await;
                let total = t0.elapsed().as_millis() as u64;
                let ok = matches!(
                    res.status,
                    ActionStatus::UiConfirmed
                        | ActionStatus::EffectConfirmed
                        | ActionStatus::ExternalEffectConfirmed
                        | ActionStatus::DispatchAcknowledged
                );
                let timings = PhaseTimings {
                    dispatch_ms: res.duration_ms,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry.record("ui.act", ok, false, false, &timings, Some(&res.diagnostic));
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.wait" => {
                let params: WaitRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid WaitRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                let res = self.executor.wait_for(params).await;
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.diff" => {
                let params: DiffRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid DiffRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                let diff = self.ledger.diff(params.from_sequence);
                RpcResponse::ok(req.id, serde_json::to_value(diff).unwrap())
            }
            "ui.history" => {
                let limit = req
                    .params
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(20) as usize;
                let items = self.executor.history(limit).await;
                RpcResponse::ok(req.id, serde_json::to_value(items).unwrap())
            }
            "ui.stop" => {
                let res = self.executor.emergency_stop();
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.resume" => {
                self.executor.resume();
                RpcResponse::ok(req.id, serde_json::json!({ "stopped": false }))
            }
            "ui.view" => {
                let t0 = Instant::now();
                let params: ViewRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid ViewRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                let Some(ref x11) = self.x11 else {
                    return RpcResponse::err(
                        req.id,
                        ErrorCode::ProviderUnavailable,
                        "X11 provider unavailable for visual capture",
                        None,
                    );
                };

                let surface_id = params.surface_id.clone().unwrap_or_else(|| {
                    self.ledger
                        .active_x11_focus()
                        .0
                        .map(|s| s.id)
                        .unwrap_or_else(|| "desktop".to_string())
                });
                let xid = parse_window_surface_id(&surface_id);
                let crop = params
                    .region_ref
                    .as_ref()
                    .and_then(|nr| self.ledger.validate_handle(nr).ok())
                    .and_then(|(n, _)| n.geometry);
                let annotations = if params.annotate {
                    if let Some(ref atspi) = self.atspi {
                        let _ = atspi.refresh_into_ledger(&self.ledger).await;
                    }
                    self.ledger.surface_node_boxes(&surface_id)
                } else {
                    Vec::new()
                };

                let frame_id = format!("view_{}", &Uuid::new_v4().to_string()[..8]);
                let out_path = self.views_dir.join(format!("{frame_id}.png"));
                let cap_res = {
                    let g = x11.lock().unwrap();
                    g.capture_png(xid, crop, &annotations, &out_path)
                };
                let timings = PhaseTimings {
                    total_ms: t0.elapsed().as_millis() as u64,
                    verify_ms: t0.elapsed().as_millis() as u64,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.view", cap_res.is_ok(), false, true, &timings, None);
                match cap_res {
                    Ok((width, height)) => {
                        let vr = ViewResult {
                            visual: VisualRef {
                                frame_id,
                                surface_id,
                                path: out_path.to_string_lossy().into_owned(),
                                width,
                                height,
                                annotated: params.annotate,
                                observed_sequence: self.ledger.sequence(),
                            },
                            diagnostic: "On-demand visual evidence captured via X11 GetImage".to_string(),
                        };
                        RpcResponse::ok(req.id, serde_json::to_value(vr).unwrap())
                    }
                    Err(e) => RpcResponse::err(
                        req.id,
                        ErrorCode::InternalError,
                        "Failed to capture visual view",
                        Some(e),
                    ),
                }
            }
            "ui.tab_open" => {
                let t0 = Instant::now();
                let params: TabOpenRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid TabOpenRequest", Some(e.to_string())),
                };
                let rid = Uuid::new_v4().to_string();
                let rep = self
                    .chrome
                    .send_control(
                        ChromeOutboundMessage::TabOpen {
                            request_id: rid.clone(),
                            url: params.url,
                        },
                        rid,
                        12000,
                    )
                    .await;
                let total = t0.elapsed().as_millis() as u64;
                let timings = PhaseTimings {
                    settle_ms: total,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.tab_open", rep.ok, false, false, &timings, Some(&rep.detail));
                RpcResponse::ok(
                    req.id,
                    serde_json::to_value(TabOpResult {
                        ok: rep.ok,
                        surface_id: rep.surface_id,
                        detail: rep.detail,
                    })
                    .unwrap(),
                )
            }
            "ui.tab_switch" => {
                let t0 = Instant::now();
                let params: TabSwitchRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid TabSwitchRequest", Some(e.to_string())),
                };
                let rid = Uuid::new_v4().to_string();
                let rep = self
                    .chrome
                    .send_control(
                        ChromeOutboundMessage::TabSwitch {
                            request_id: rid.clone(),
                            surface_id: params.surface_id,
                        },
                        rid,
                        5000,
                    )
                    .await;
                let total = t0.elapsed().as_millis() as u64;
                let timings = PhaseTimings {
                    focus_ms: total,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.tab_switch", rep.ok, false, false, &timings, Some(&rep.detail));
                RpcResponse::ok(
                    req.id,
                    serde_json::to_value(TabOpResult {
                        ok: rep.ok,
                        surface_id: rep.surface_id,
                        detail: rep.detail,
                    })
                    .unwrap(),
                )
            }
            "ui.navigate" => {
                let t0 = Instant::now();
                let params: NavigateRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid NavigateRequest", Some(e.to_string())),
                };
                let rid = Uuid::new_v4().to_string();
                let rep = self
                    .chrome
                    .send_control(
                        ChromeOutboundMessage::TabNavigate {
                            request_id: rid.clone(),
                            surface_id: params.surface_id,
                            url: params.url,
                        },
                        rid,
                        12000,
                    )
                    .await;
                let total = t0.elapsed().as_millis() as u64;
                let timings = PhaseTimings {
                    settle_ms: total,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.navigate", rep.ok, false, false, &timings, Some(&rep.detail));
                RpcResponse::ok(
                    req.id,
                    serde_json::to_value(TabOpResult {
                        ok: rep.ok,
                        surface_id: rep.surface_id,
                        detail: rep.detail,
                    })
                    .unwrap(),
                )
            }
            "ui.read" => {
                let t0 = Instant::now();
                let params: ReadPageRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid ReadPageRequest", Some(e.to_string())),
                };
                let rid = Uuid::new_v4().to_string();
                let rep = self
                    .chrome
                    .send_control(
                        ChromeOutboundMessage::ReadPage {
                            request_id: rid.clone(),
                            surface_id: params.surface_id.clone(),
                            max_chars: params.max_chars,
                        },
                        rid,
                        10000,
                    )
                    .await;
                let total = t0.elapsed().as_millis() as u64;
                let timings = PhaseTimings {
                    dispatch_ms: total,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.read", rep.ok, false, false, &timings, Some(&rep.detail));
                if !rep.ok {
                    return RpcResponse::err(
                        req.id,
                        ErrorCode::ProviderUnavailable,
                        "Failed to read page text",
                        Some(rep.detail),
                    );
                }
                let data = rep.data.unwrap_or_default();
                let res = ReadPageResult {
                    surface_id: params.surface_id,
                    title: data.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    url: data.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    text: data.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    total_chars: data.get("total_chars").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                    truncated: data.get("truncated").and_then(|v| v.as_bool()).unwrap_or(false),
                };
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.hotkey" => {
                if self.executor.is_stopped() {
                    return RpcResponse::err(req.id, ErrorCode::EmergencyStopped, "Emergency stop active", None);
                }
                let t0 = Instant::now();
                let params: HotkeyRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid HotkeyRequest", Some(e.to_string())),
                };
                let Some(ref x11) = self.x11 else {
                    return RpcResponse::err(req.id, ErrorCode::ProviderUnavailable, "X11 provider unavailable", None);
                };
                let target_xid = params.window_id.as_deref().and_then(parse_window_surface_id);
                if let Some(xid) = target_xid {
                    let _ = x11.lock().unwrap().focus_window(xid);
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                }
                let res = x11.lock().unwrap().send_hotkey(target_xid, &params.keys, params.repeat);
                let total = t0.elapsed().as_millis() as u64;
                let timings = PhaseTimings {
                    dispatch_ms: total,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.hotkey", res.is_ok(), false, false, &timings, None);
                match res {
                    Ok(detail) => RpcResponse::ok(req.id, serde_json::to_value(InputOpResult { ok: true, detail }).unwrap()),
                    Err(e) => RpcResponse::err(req.id, ErrorCode::FocusUnverified, e, None),
                }
            }
            "ui.paste" => {
                if self.executor.is_stopped() {
                    return RpcResponse::err(req.id, ErrorCode::EmergencyStopped, "Emergency stop active", None);
                }
                let t0 = Instant::now();
                let params: PasteRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid PasteRequest", Some(e.to_string())),
                };
                let Some(ref x11) = self.x11 else {
                    return RpcResponse::err(req.id, ErrorCode::ProviderUnavailable, "X11 provider unavailable", None);
                };
                if let Err(e) = set_x11_clipboard(&params.text) {
                    return RpcResponse::err(req.id, ErrorCode::InternalError, "xsel clipboard helper unavailable", Some(e));
                }

                // 2. Focus requested top-level window & verify focus before XTEST
                let target_xid = params.window_id.as_deref().and_then(parse_window_surface_id);
                if let Some(xid) = target_xid {
                    let _ = x11.lock().unwrap().focus_window(xid);
                    tokio::time::sleep(std::time::Duration::from_millis(140)).await;
                }
                for pre in &params.pre_keys {
                    if let Err(e) = x11.lock().unwrap().send_hotkey(target_xid, pre, 1) {
                        return RpcResponse::err(req.id, ErrorCode::FocusUnverified, e, None);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(45)).await;
                }
                let res = x11.lock().unwrap().send_hotkey(target_xid, "ctrl+v", 1);
                let total = t0.elapsed().as_millis() as u64;
                let timings = PhaseTimings {
                    dispatch_ms: total,
                    total_ms: total,
                    ..Default::default()
                };
                self.telemetry
                    .record("ui.paste", res.is_ok(), false, false, &timings, None);
                match res {
                    Ok(detail) => RpcResponse::ok(
                        req.id,
                        serde_json::to_value(InputOpResult {
                            ok: true,
                            detail: format!("Clipboard set ({} bytes) + {detail}", params.text.len()),
                        })
                        .unwrap(),
                    ),
                    Err(e) => RpcResponse::err(req.id, ErrorCode::FocusUnverified, e, None),
                }
            }
            "ui.insert" => {
                if self.executor.is_stopped() {
                    return RpcResponse::err(req.id, ErrorCode::EmergencyStopped, "Emergency stop active", None);
                }
                let params: InsertTextRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => {
                        return RpcResponse::err(
                            req.id,
                            ErrorCode::InvalidArgument,
                            "Invalid InsertTextRequest",
                            Some(e.to_string()),
                        )
                    }
                };
                let res = self.execute_tiered_insert(params).await;
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.metrics" => {
                let summary = self.telemetry.summary();
                RpcResponse::ok(req.id, serde_json::to_value(summary).unwrap())
            }
            other => RpcResponse::err(
                req.id,
                ErrorCode::MethodNotFound,
                format!("Unknown RPC method '{other}'"),
                None,
            ),
        }
    }

    async fn execute_tiered_insert(&self, params: InsertTextRequest) -> InsertTextResult {
        let t_total = Instant::now();
        let mut timings = PhaseTimings::default();
        let mut repair_hints = Vec::new();
        let mode = params.mode.to_ascii_lowercase();

        // 1. Inspect optional target_ref
        let t_loc = Instant::now();
        let target_node = params
            .target_ref
            .as_ref()
            .and_then(|nr| self.ledger.validate_handle(nr).ok())
            .map(|(n, _)| n);
        let before_dom_val = target_node
            .as_ref()
            .and_then(|n| n.value.value.clone());

        // Resolve X11 target window (explicit or auto-detect active/Chrome window)
        let resolved_xid: Option<u32> = params
            .window_id
            .as_deref()
            .and_then(parse_window_surface_id)
            .or_else(|| {
                if let Some(ref x11) = self.x11 {
                    let g = x11.lock().unwrap();
                    let wins = g.enumerate_windows(self.ledger.sequence());
                    // Prefer a Chrome window if inserting into a browser tab, else active window
                    wins.iter()
                        .find(|w| {
                            w.title.to_ascii_lowercase().contains("chrome")
                                || w.app_name.to_ascii_lowercase().contains("chrome")
                        })
                        .or_else(|| wins.iter().find(|w| w.is_active_window.is_true()))
                        .and_then(|w| parse_window_surface_id(&w.id))
                } else {
                    None
                }
            });
        timings.locate_ms = t_loc.elapsed().as_millis() as u64;

        // Tier 1: Direct DOM set_value for simple inputs/textareas in replace mode
        let is_complex_editor = target_node.as_ref().map(|n| {
            let name_l = n.name.as_deref().unwrap_or("").to_ascii_lowercase();
            name_l.contains("document content") || name_l.contains("source editor") || name_l.contains("codemirror")
        }).unwrap_or(false);

        if let (Some(nr), Some(ref node)) = (&params.target_ref, &target_node) {
            if !is_complex_editor
                && mode == "replace"
                && params.pre_keys.is_empty()
                && params.text.len() <= 4096
                && matches!(
                    node.role,
                    autobot_protocol::ir::UiRole::TextField | autobot_protocol::ir::UiRole::TextArea
                )
            {
                let t_disp = Instant::now();
                let act_res = self
                    .executor
                    .execute(ActionRequest {
                        request_id: Uuid::new_v4(),
                        based_on_sequence: None,
                        target: ActionTarget::Ref(nr.clone()),
                        action: UiAction::SetValue {
                            value: params.text.clone(),
                            sensitive: false,
                        },
                        preconditions: vec![],
                        postconditions: vec![],
                        timeout_ms: 3000,
                        prefer_physical: false,
                        approval: None,
                    })
                    .await;
                timings.dispatch_ms = t_disp.elapsed().as_millis() as u64;
                if matches!(
                    act_res.status,
                    ActionStatus::UiConfirmed
                        | ActionStatus::EffectConfirmed
                        | ActionStatus::ExternalEffectConfirmed
                        | ActionStatus::DispatchAcknowledged
                ) {
                    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                    timings.settle_ms = 80;
                    let t_ver = Instant::now();
                    let after_val = self
                        .ledger
                        .validate_handle(nr)
                        .ok()
                        .and_then(|(n, _)| n.value.value);
                    let verified = after_val.as_deref() == Some(params.text.as_str());
                    timings.verify_ms = t_ver.elapsed().as_millis() as u64;
                    if verified || !params.verify {
                        timings.total_ms = t_total.elapsed().as_millis() as u64;
                        self.telemetry.record("ui.insert", true, false, false, &timings, Some("dom_set_value"));
                        return InsertTextResult {
                            ok: true,
                            strategy_used: "dom_set_value".to_string(),
                            verified,
                            verification_method: if verified { "dom_value_delta" } else { "unverified" }.to_string(),
                            pixel_diff_pct: None,
                            attempts: 1,
                            timings,
                            repair_hints,
                            detail: format!("Direct DOM set_value inserted {} bytes", params.text.len()),
                        };
                    }
                }
            }
        }

        // Tier 2: Clipboard + XKB-spaced Ctrl+V + Local Canvas Pixel-Diff / DOM Delta Verification
        let Some(ref x11) = self.x11 else {
            timings.total_ms = t_total.elapsed().as_millis() as u64;
            repair_hints.push("X11 provider unavailable; cannot run clipboard paste fallback.".to_string());
            self.telemetry.record("ui.insert", false, false, false, &timings, Some("no_x11"));
            return InsertTextResult {
                ok: false,
                strategy_used: "none".to_string(),
                verified: false,
                verification_method: "unverified".to_string(),
                pixel_diff_pct: None,
                attempts: 0,
                timings,
                repair_hints,
                detail: "X11 provider unavailable".to_string(),
            };
        };

        // Focus DOM target if provided, then focus X11 window
        let t_foc = Instant::now();
        if let Some(ref nr) = params.target_ref {
            let _ = self
                .executor
                .execute(ActionRequest {
                    request_id: Uuid::new_v4(),
                    based_on_sequence: None,
                    target: ActionTarget::Ref(nr.clone()),
                    action: UiAction::Focus,
                    preconditions: vec![],
                    postconditions: vec![],
                    timeout_ms: 2000,
                    prefer_physical: false,
                    approval: None,
                })
                .await;
        }
        if let Some(xid) = resolved_xid {
            let _ = x11.lock().unwrap().focus_window(xid);
            // Allow window manager raise/focus animation to settle cleanly before before-frame capture
            tokio::time::sleep(std::time::Duration::from_millis(260)).await;
        }
        timings.focus_ms = t_foc.elapsed().as_millis() as u64;

        // Build full pre-key list from mode + explicit pre_keys
        let mut keys_before: Vec<String> = Vec::new();
        if mode == "append" {
            keys_before.push("ctrl+end".to_string());
        } else if mode == "replace" {
            keys_before.push("ctrl+a".to_string());
            keys_before.push("BackSpace".to_string());
        }
        keys_before.extend(params.pre_keys.iter().cloned());

        let mut attempts: u32 = 0;
        let mut verified = false;
        let mut verification_method = "unverified".to_string();
        let mut last_pixel_diff: Option<f64> = None;
        let mut strategy_used = "clipboard_ctrl_v".to_string();
        let mut used_fallback = false;

        for attempt in 1..=2u32 {
            attempts = attempt;
            if attempt == 2 {
                // Tier 3 automatic fallback: click center of window content area to force focus!
                used_fallback = true;
                strategy_used = "clipboard_ctrl_v_focus_retry".to_string();
                if let Some(xid) = resolved_xid {
                    let center_rect = x11.lock().unwrap().window_content_center(xid);
                    if let Some(rect) = center_rect {
                        let _ = x11.lock().unwrap().physical_click(Some(xid), rect);
                        tokio::time::sleep(std::time::Duration::from_millis(140)).await;
                    }
                }
            }

            // Capture local before-frame in memory (~10 ms)
            let t_ver_pre = Instant::now();
            let before_frame = if params.verify {
                x11.lock().unwrap().capture_raw_bgra(resolved_xid, None).ok()
            } else {
                None
            };
            timings.verify_ms += t_ver_pre.elapsed().as_millis() as u64;

            let t_disp = Instant::now();
            if let Err(e) = set_x11_clipboard(&params.text) {
                timings.total_ms = t_total.elapsed().as_millis() as u64;
                repair_hints.push("Install `xsel` or ensure X11 CLIPBOARD is writable.".to_string());
                self.telemetry.record("ui.insert", false, used_fallback, false, &timings, Some(&e));
                return InsertTextResult {
                    ok: false,
                    strategy_used,
                    verified: false,
                    verification_method,
                    pixel_diff_pct: None,
                    attempts,
                    timings,
                    repair_hints,
                    detail: format!("Clipboard error: {e}"),
                };
            }
            for pre in &keys_before {
                if let Err(e) = x11.lock().unwrap().send_hotkey(resolved_xid, pre, 1) {
                    timings.total_ms = t_total.elapsed().as_millis() as u64;
                    repair_hints.push("Window lost focus before pre-key; refocus target window and retry.".to_string());
                    self.telemetry.record("ui.insert", false, used_fallback, false, &timings, Some(&e));
                    return InsertTextResult {
                        ok: false,
                        strategy_used,
                        verified: false,
                        verification_method,
                        pixel_diff_pct: None,
                        attempts,
                        timings,
                        repair_hints,
                        detail: e,
                    };
                }
                tokio::time::sleep(std::time::Duration::from_millis(45)).await;
            }
            if let Err(e) = x11.lock().unwrap().send_hotkey(resolved_xid, "ctrl+v", 1) {
                timings.total_ms = t_total.elapsed().as_millis() as u64;
                repair_hints.push("Window lost focus before Ctrl+V; refocus target window and retry.".to_string());
                self.telemetry.record("ui.insert", false, used_fallback, false, &timings, Some(&e));
                return InsertTextResult {
                    ok: false,
                    strategy_used,
                    verified: false,
                    verification_method,
                    pixel_diff_pct: None,
                    attempts,
                    timings,
                    repair_hints,
                    detail: e,
                };
            }
            timings.dispatch_ms += t_disp.elapsed().as_millis() as u64;

            if !params.verify {
                verified = false;
                verification_method = "unverified".to_string();
                break;
            }

            // Settle & verify locally (zero LLM tokens!)
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            timings.settle_ms += 300;

            let t_ver = Instant::now();
            let has_live_dom_value = before_dom_val.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
            // Check 1: DOM value delta (authoritative for CodeMirror / contenteditable / textarea)
            if let Some(ref nr) = params.target_ref {
                if let Ok((after_node, _)) = self.ledger.validate_handle(nr) {
                    if after_node.value.value != before_dom_val
                        && after_node.value.value.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
                    {
                        verified = true;
                        verification_method = "dom_value_delta".to_string();
                    }
                }
            }
            // Check 2: Local Rust canvas pixel-diff (for canvas editors like Google Docs where DOM value is not exposed)
            if let Some((_, _, ref before_bytes)) = before_frame {
                if let Ok((_, _, after_bytes)) = x11.lock().unwrap().capture_raw_bgra(resolved_xid, None) {
                    let pct = (pixel_diff_pct(before_bytes, &after_bytes) * 100.0).round() / 100.0;
                    last_pixel_diff = Some(pct);
                    if !verified && !has_live_dom_value && pct >= 0.02 {
                        verified = true;
                        verification_method = "canvas_pixel_diff".to_string();
                    }
                }
            }
            timings.verify_ms += t_ver.elapsed().as_millis() as u64;

            if verified {
                break;
            }
        }

        timings.total_ms = t_total.elapsed().as_millis() as u64;
        let ok = if params.verify { verified } else { true };
        if !ok {
            repair_hints.push(
                "Editor pixels and DOM value were unchanged after 2 attempts. Verify the editor surface is focused (`ui view`), check for blocking modals, or click inside the editor first.".to_string(),
            );
        }
        let detail = if ok {
            format!(
                "Inserted {} bytes via {} (verified={}, method={}, pixel_diff={:?}%, attempts={})",
                params.text.len(),
                strategy_used,
                verified,
                verification_method,
                last_pixel_diff,
                attempts
            )
        } else {
            format!(
                "Insert verification FAILED after {attempts} attempts (pixel_diff={:?}%)",
                last_pixel_diff
            )
        };
        self.telemetry
            .record("ui.insert", ok, used_fallback, false, &timings, Some(&strategy_used));

        InsertTextResult {
            ok,
            strategy_used,
            verified,
            verification_method,
            pixel_diff_pct: last_pixel_diff,
            attempts,
            timings,
            repair_hints,
            detail,
        }
    }
}

fn set_x11_clipboard(text: &str) -> Result<(), String> {
    let mut child = std::process::Command::new("xsel")
        .args(["--clipboard", "--input"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let _ = child.wait();
    Ok(())
}

pub fn default_socket_path() -> PathBuf {
    if let Ok(custom) = std::env::var("AUTOBOT_SOCKET") {
        return PathBuf::from(custom);
    }
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(runtime_dir).join("autobot").join("autobot.sock")
}

pub fn bind_secure_unix_socket(socket_path: &Path) -> Result<UnixListener, String> {
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create socket dir failed: {e}"))?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod 0700 socket dir failed: {e}"))?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    let listener = UnixListener::bind(socket_path)
        .map_err(|e| format!("bind Unix socket {} failed: {e}", socket_path.display()))?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod 0600 socket failed: {e}"))?;
    Ok(listener)
}

pub async fn run_unix_server(listener: UnixListener, state: Arc<DaemonState>) {
    let my_uid = current_uid();
    loop {
        match listener.accept().await {
            Ok((stream, _addr)) => {
                // Verify peer UID via SO_PEERCRED
                if let Ok(cred) = stream.peer_cred() {
                    if cred.uid() != my_uid {
                        warn!(peer_uid = cred.uid(), my_uid, "Rejected Unix socket peer with mismatched UID");
                        continue;
                    }
                }
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    handle_unix_client(stream, st).await;
                });
            }
            Err(e) => {
                warn!(error = %e, "Unix socket accept error");
            }
        }
    }
}

async fn handle_unix_client(stream: UnixStream, state: Arc<DaemonState>) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();

    // Peek first line to detect if this is a persistent Chrome Native Host bridge connection
    loop {
        line_buf.clear();
        let bytes = match reader.read_until(b'\n', &mut line_buf).await {
            Ok(0) => return,
            Ok(n) => n,
            Err(_) => return,
        };
        if bytes > MAX_RPC_LINE_BYTES {
            let err = RpcResponse::err(
                serde_json::Value::Null,
                ErrorCode::MessageTooLarge,
                "Message exceeds 1 MiB limit",
                None,
            );
            if let Ok(out) = encode_rpc_line(&err) {
                let _ = write_half.write_all(out.as_bytes()).await;
            }
            return;
        }

        let line = String::from_utf8_lossy(&line_buf);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Special persistent stream mode for `ui native-host` (Chrome MV3 Native Messaging forwarder)
        if trimmed == r#"{"bridge":"chrome_native_host"}"# {
            info!("Chrome Native Messaging host attached over Unix socket");
            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
            state.chrome.attach_client(out_tx, "chrome_native_host").await;

            let writer_task = tokio::spawn(async move {
                while let Some(msg) = out_rx.recv().await {
                    let mut framed = msg;
                    framed.push('\n');
                    if write_half.write_all(framed.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });

            loop {
                line_buf.clear();
                match reader.read_until(b'\n', &mut line_buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n > MAX_RPC_LINE_BYTES => break,
                    Ok(_) => {
                        let raw = String::from_utf8_lossy(&line_buf);
                        if !raw.trim().is_empty() {
                            state.chrome.handle_inbound_json(raw.trim()).await;
                        }
                    }
                }
            }
            writer_task.abort();
            state
                .chrome
                .detach_client("native messaging host disconnected")
                .await;
            return;
        }

        let response = match decode_rpc_request(trimmed) {
            Ok(rpc_req) => state.handle_rpc(rpc_req).await,
            Err(e) => RpcResponse::err(
                serde_json::Value::Null,
                ErrorCode::InvalidArgument,
                "Invalid JSON-RPC request",
                Some(e.to_string()),
            ),
        };

        let out_line = match encode_rpc_line(&response) {
            Ok(line) => line,
            Err(e) => {
                let err_resp = RpcResponse::err(
                    response.id,
                    ErrorCode::MessageTooLarge,
                    "Response exceeded 1 MiB RPC safety cap; narrow query with --max-nodes or `ui find`",
                    Some(e.to_string()),
                );
                encode_rpc_line(&err_resp).unwrap_or_else(|_| "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"Response too large\"}}\n".to_string())
            }
        };
        if write_half.write_all(out_line.as_bytes()).await.is_err() {
            return;
        }
    }
}

pub async fn build_daemon_state(
    policy_mode: autobot_protocol::policy::PolicyMode,
    chrome_ws_port: Option<u16>,
    enable_x11: bool,
    enable_atspi: bool,
    views_dir: PathBuf,
) -> Arc<DaemonState> {
    let ledger = Arc::new(EvidenceLedger::new());
    let chrome = ChromeBridge::new(Arc::clone(&ledger));

    if let Some(port) = chrome_ws_port {
        match chrome.start_ws_listener(port).await {
            Ok(bound) => {
                info!(port = bound, "Chrome WebSocket bridge ready");
            }
            Err(e) => warn!(error = %e, "Failed to start Chrome WebSocket bridge"),
        }
    }

    let x11 = if enable_x11 {
        match X11Provider::connect() {
            Ok(p) => {
                let xtest = p.xtest_available();
                let wins = p.enumerate_windows(0);
                ledger.upsert_x11_windows(wins);
                ledger.set_provider_health(
                    ProviderKind::X11,
                    true,
                    false,
                    Some(format!("connected (XTEST={xtest})")),
                );
                Some(Arc::new(StdMutex::new(p)))
            }
            Err(e) => {
                ledger.set_provider_health(ProviderKind::X11, false, false, Some(e));
                None
            }
        }
    } else {
        None
    };

    let a11y_global = check_global_accessibility_readonly();
    let atspi = if enable_atspi {
        match AtSpiProvider::connect().await {
            Ok(p) => {
                let _ = p.refresh_into_ledger(&ledger).await;
                Some(Arc::new(p))
            }
            Err(e) => {
                ledger.set_provider_health(ProviderKind::AtSpi, false, false, Some(e));
                None
            }
        }
    } else {
        None
    };

    let executor = ActionEngine::new(
        Arc::clone(&ledger),
        Arc::clone(&chrome),
        x11.clone(),
        atspi.clone(),
        policy_mode,
    );

    let telemetry_path = views_dir
        .parent()
        .unwrap_or(&views_dir)
        .join("telemetry.jsonl");
    let telemetry = Arc::new(TelemetryStore::new(telemetry_path));

    Arc::new(DaemonState {
        ledger,
        chrome,
        executor,
        x11,
        atspi,
        views_dir,
        a11y_global_enabled: a11y_global,
        telemetry,
    })
}

fn current_uid() -> u32 {
    // Read effective UID safely from /proc/self/status without needing libc crate
    if let Ok(txt) = std::fs::read_to_string("/proc/self/status") {
        for line in txt.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let mut cols = rest.split_whitespace();
                let _real = cols.next();
                if let Some(effective) = cols.next() {
                    if let Ok(uid) = effective.parse::<u32>() {
                        return uid;
                    }
                }
            }
        }
    }
    0
}
