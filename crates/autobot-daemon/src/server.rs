use crate::executor::ActionEngine;
use crate::ledger::EvidenceLedger;
use crate::providers::atspi::{check_global_accessibility_readonly, AtSpiProvider};
use crate::providers::chrome::{ChromeBridge, ChromeOutboundMessage};
use crate::providers::x11::{parse_window_surface_id, X11Provider};
use autobot_protocol::action::{ActionRequest, WaitRequest};
use autobot_protocol::ir::{ProviderKind, VisualRef};
use autobot_protocol::rpc::{
    decode_rpc_request, encode_rpc_line, DiffRequest, ErrorCode, FindRequest, HotkeyRequest,
    InputOpResult, InspectRequest, NavigateRequest, PasteRequest, ReadPageRequest, ReadPageResult,
    RpcRequest, RpcResponse, TabOpResult, TabOpenRequest, TabSwitchRequest, UiStatus, ViewRequest,
    ViewResult, WindowsResult, MAX_RPC_LINE_BYTES,
};
use autobot_protocol::PROTOCOL_VERSION;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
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
                let res = self.ledger.find(&params);
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap())
            }
            "ui.act" => {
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
                        8000,
                    )
                    .await;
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
                        8000,
                    )
                    .await;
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
                        8000,
                    )
                    .await;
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
                match res {
                    Ok(detail) => RpcResponse::ok(req.id, serde_json::to_value(InputOpResult { ok: true, detail }).unwrap()),
                    Err(e) => RpcResponse::err(req.id, ErrorCode::FocusUnverified, e, None),
                }
            }
            "ui.paste" => {
                if self.executor.is_stopped() {
                    return RpcResponse::err(req.id, ErrorCode::EmergencyStopped, "Emergency stop active", None);
                }
                let params: PasteRequest = match serde_json::from_value(req.params) {
                    Ok(p) => p,
                    Err(e) => return RpcResponse::err(req.id, ErrorCode::InvalidArgument, "Invalid PasteRequest", Some(e.to_string())),
                };
                let Some(ref x11) = self.x11 else {
                    return RpcResponse::err(req.id, ErrorCode::ProviderUnavailable, "X11 provider unavailable", None);
                };
                // 1. Set X11 CLIPBOARD safely via xsel
                let mut child = match std::process::Command::new("xsel")
                    .args(["--clipboard", "--input"])
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                {
                    Ok(c) => c,
                    Err(e) => {
                        return RpcResponse::err(req.id, ErrorCode::InternalError, "xsel clipboard helper unavailable", Some(e.to_string()));
                    }
                };
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write;
                    let _ = stdin.write_all(params.text.as_bytes());
                }
                let _ = child.wait();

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
                match x11.lock().unwrap().send_hotkey(target_xid, "ctrl+v", 1) {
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
            other => RpcResponse::err(
                req.id,
                ErrorCode::MethodNotFound,
                format!("Unknown RPC method '{other}'"),
                None,
            ),
        }
    }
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

    Arc::new(DaemonState {
        ledger,
        chrome,
        executor,
        x11,
        atspi,
        views_dir,
        a11y_global_enabled: a11y_global,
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
