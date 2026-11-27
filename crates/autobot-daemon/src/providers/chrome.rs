use crate::ledger::{EvidenceLedger, HandleEntry};
use crate::providers::DispatchOutcome;
use autobot_protocol::action::{ExecutorKind, UiAction};
use autobot_protocol::ir::{
    Capability, CoordinateSpace, EvidenceEnvelope, EvidenceFreshness, NodeRef, NodeState,
    PropertyObs, ProviderKind, Rect, SurfaceKind, TriState, UiNode, UiRole, UiSurface,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
pub struct ChromeNodePayload {
    pub source_id: String,
    #[serde(default)]
    pub frame_id: Option<String>,
    #[serde(default)]
    pub landmark: Option<String>,
    pub role: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub focused: Option<bool>,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub expanded: Option<bool>,
    #[serde(default)]
    pub modal: Option<bool>,
    #[serde(default)]
    pub occluded: Option<bool>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub rect: Option<[i32; 4]>, // [x, y, w, h] in ViewportCssPixels
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChromeInboundMessage {
    Hello {
        client_id: String,
        #[serde(default)]
        extension_version: Option<String>,
    },
    Snapshot {
        surface_id: String,
        title: String,
        url: String,
        epoch: u64,
        #[serde(default = "default_true")]
        active: bool,
        nodes: Vec<ChromeNodePayload>,
    },
    ActionResponse {
        request_id: String,
        status: String, // "ok" | "rejected_stale" | "rejected_occluded" | "rejected_focus_mismatch" | "not_dispatched" | "error"
        #[serde(default)]
        detail: Option<String>,
    },
    ControlResponse {
        request_id: String,
        ok: bool,
        #[serde(default)]
        surface_id: Option<String>,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        data: Option<serde_json::Value>,
    },
    TabClosed {
        surface_id: String,
    },
    Ping,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChromeOutboundMessage {
    ActionCommand {
        request_id: String,
        surface_id: String,
        frame_id: Option<String>,
        source_id: String,
        epoch: u64,
        action: UiAction,
    },
    TabOpen {
        request_id: String,
        url: String,
    },
    TabSwitch {
        request_id: String,
        surface_id: String,
    },
    TabNavigate {
        request_id: String,
        surface_id: String,
        url: String,
    },
    ReadPage {
        request_id: String,
        surface_id: String,
        max_chars: usize,
    },
    LiveFind {
        request_id: String,
        surface_id: String,
        query: serde_json::Value,
    },
    RequestSnapshot {
        surface_id: Option<String>,
    },
    Pong,
}

#[derive(Debug, Clone)]
pub struct ChromeControlReply {
    pub ok: bool,
    pub surface_id: Option<String>,
    pub detail: String,
    pub data: Option<serde_json::Value>,
}

pub struct ChromeBridge {
    ledger: Arc<EvidenceLedger>,
    /// Active outbound sender to the connected Chrome bridge (WS or Native Messaging).
    outbound: Mutex<Option<mpsc::UnboundedSender<String>>>,
    pending_actions: Mutex<HashMap<String, oneshot::Sender<DispatchOutcome>>>,
    pending_controls: Mutex<HashMap<String, oneshot::Sender<ChromeControlReply>>>,
    ws_port: Mutex<Option<u16>>,
}

impl ChromeBridge {
    pub fn new(ledger: Arc<EvidenceLedger>) -> Arc<Self> {
        Arc::new(Self {
            ledger,
            outbound: Mutex::new(None),
            pending_actions: Mutex::new(HashMap::new()),
            pending_controls: Mutex::new(HashMap::new()),
            ws_port: Mutex::new(None),
        })
    }

    pub async fn ws_port(&self) -> Option<u16> {
        *self.ws_port.lock().await
    }

    /// Start local WebSocket bridge (127.0.0.1:<port>, port=0 picks ephemeral port).
    pub async fn start_ws_listener(self: &Arc<Self>, port: u16) -> Result<u16, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("Chrome WS bind failed: {e}"))?;
        let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        *self.ws_port.lock().await = Some(bound_port);

        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            info!(port = bound_port, "Chrome WebSocket bridge listening");
            loop {
                match listener.accept().await {
                    Ok((stream, addr)) => {
                        let b = Arc::clone(&bridge);
                        tokio::spawn(async move {
                            if let Err(e) = b.handle_ws_connection(stream).await {
                                warn!(%addr, error = %e, "Chrome WS client disconnected");
                            }
                        });
                    }
                    Err(e) => {
                        warn!(error = %e, "Chrome WS accept error");
                    }
                }
            }
        });

        Ok(bound_port)
    }

    async fn handle_ws_connection(
        self: Arc<Self>,
        stream: tokio::net::TcpStream,
    ) -> Result<(), String> {
        let ws = tokio_tungstenite::accept_async(stream)
            .await
            .map_err(|e| format!("WS handshake error: {e}"))?;
        let (mut ws_tx, mut ws_rx) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        self.attach_client(tx, "websocket").await;

        let writer = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
        });

        while let Some(frame) = ws_rx.next().await {
            match frame {
                Ok(Message::Text(txt)) => {
                    self.handle_inbound_json(txt.as_str()).await;
                }
                Ok(Message::Close(_)) => break,
                Err(_) => break,
                _ => {}
            }
        }

        writer.abort();
        self.detach_client("websocket disconnected").await;
        Ok(())
    }

    pub async fn attach_client(&self, tx: mpsc::UnboundedSender<String>, transport: &str) {
        *self.outbound.lock().await = Some(tx);
        self.ledger.set_provider_health(
            ProviderKind::ChromeDom,
            true,
            false,
            Some(format!("connected via {transport}")),
        );
    }

    pub async fn detach_client(&self, reason: &str) {
        *self.outbound.lock().await = None;
        // CRITICAL INVARIANT: Any action in-flight across disconnect becomes OutcomeUnknown!
        let mut pending = self.pending_actions.lock().await;
        for (_, waiter) in pending.drain() {
            let _ = waiter.send(DispatchOutcome::OutcomeUnknown {
                reason: format!("Chrome bridge disconnected mid-action: {reason}"),
            });
        }
        let mut pending_ctrl = self.pending_controls.lock().await;
        for (_, waiter) in pending_ctrl.drain() {
            let _ = waiter.send(ChromeControlReply {
                ok: false,
                surface_id: None,
                detail: format!("Chrome bridge disconnected: {reason}"),
                data: None,
            });
        }
        self.ledger.set_provider_health(
            ProviderKind::ChromeDom,
            false,
            true,
            Some(reason.to_string()),
        );
    }

    pub async fn handle_inbound_json(&self, raw: &str) {
        let parsed: Result<ChromeInboundMessage, _> = serde_json::from_str(raw);
        let msg = match parsed {
            Ok(m) => m,
            Err(e) => {
                warn!(error = %e, "Malformed Chrome bridge message ignored");
                return;
            }
        };

        match msg {
            ChromeInboundMessage::Hello {
                client_id,
                extension_version,
            } => {
                info!(%client_id, ?extension_version, "Chrome provider hello");
                self.ledger.set_provider_health(
                    ProviderKind::ChromeDom,
                    true,
                    false,
                    Some(format!("client {client_id}")),
                );
            }
            ChromeInboundMessage::Ping => {
                if let Some(tx) = self.outbound.lock().await.as_ref() {
                    let _ = tx.send(serde_json::to_string(&ChromeOutboundMessage::Pong).unwrap());
                }
            }
            ChromeInboundMessage::Snapshot {
                surface_id,
                title,
                url,
                epoch,
                active,
                nodes,
            } => {
                let surface = UiSurface {
                    id: surface_id.clone(),
                    kind: SurfaceKind::BrowserTab,
                    title,
                    app_name: "Google Chrome".to_string(),
                    pid: None,
                    provider: ProviderKind::ChromeDom,
                    epoch,
                    is_active_window: TriState::from_bool(active),
                    has_keyboard_focus: TriState::from_bool(active),
                    url: Some(url),
                    bounds: None,
                    stale: false,
                    observed_sequence: 0,
                };

                let mut ui_nodes = Vec::with_capacity(nodes.len());
                for p in nodes {
                    let role = UiRole::from_loose_str(&p.role);
                    let is_sensitive = p.sensitive || matches!(role, UiRole::PasswordField);
                    let value = if is_sensitive {
                        PropertyObs::redacted("chrome_dom_redacted")
                    } else if let Some(v) = p.value {
                        PropertyObs::observed(v, "chrome_dom")
                    } else {
                        PropertyObs::not_exposed()
                    };

                    let capabilities = p
                        .capabilities
                        .iter()
                        .filter_map(|c| parse_capability(c))
                        .collect();

                    let geometry = p.rect.map(|[x, y, w, h]| Rect {
                        x,
                        y,
                        width: w.max(0) as u32,
                        height: h.max(0) as u32,
                        coordinate_space: CoordinateSpace::ViewportCssPixels,
                    });

                    ui_nodes.push(UiNode {
                        r#ref: NodeRef::new("pending", 1, epoch),
                        surface_id: surface_id.clone(),
                        frame_id: p.frame_id,
                        parent: None,
                        children: Vec::new(),
                        landmark: p.landmark,
                        role,
                        name: p.name,
                        description: p.description,
                        value,
                        state: NodeState {
                            visible: opt_bool(p.visible),
                            enabled: opt_bool(p.enabled),
                            focused: opt_bool(p.focused),
                            checked: opt_bool(p.checked),
                            selected: opt_bool(p.selected),
                            expanded: opt_bool(p.expanded),
                            busy: TriState::False,
                            modal: opt_bool(p.modal),
                            occluded: opt_bool(p.occluded),
                        },
                        capabilities,
                        geometry,
                        sensitive: is_sensitive,
                        evidence: EvidenceEnvelope {
                            observation_id: format!("obs_{}", &Uuid::new_v4().to_string()[..8]),
                            provider: ProviderKind::ChromeDom,
                            provider_session: format!("{surface_id}_e{epoch}"),
                            source_object_id: p.source_id,
                            surface_id: surface_id.clone(),
                            epoch,
                            sequence: 0,
                            observed_at_monotonic_ns: 0,
                            freshness: EvidenceFreshness::Fresh,
                            evidence_source: "chrome_dom_aria".to_string(),
                        },
                        visual: None,
                    });
                }

                self.ledger
                    .ingest_surface_observation(surface, ui_nodes, Vec::new());
            }
            ChromeInboundMessage::ActionResponse {
                request_id,
                status,
                detail,
            } => {
                let d = detail.unwrap_or_default();
                let outcome = match status.as_str() {
                    "ok" => DispatchOutcome::Acknowledged {
                        executor: ExecutorKind::ChromeDom,
                        detail: if d.is_empty() {
                            "Chrome DOM action executed".to_string()
                        } else {
                            d
                        },
                    },
                    "rejected_stale" => DispatchOutcome::RejectedStale { reason: d },
                    "rejected_occluded" => DispatchOutcome::RejectedOccluded { reason: d },
                    "rejected_focus_mismatch" => {
                        DispatchOutcome::RejectedFocusMismatch { reason: d }
                    }
                    "not_dispatched" => DispatchOutcome::NotDispatched { reason: d },
                    _ => DispatchOutcome::OutcomeUnknown {
                        reason: format!("Chrome provider returned status '{status}': {d}"),
                    },
                };
                if let Some(waiter) = self.pending_actions.lock().await.remove(&request_id) {
                    let _ = waiter.send(outcome);
                }
            }
            ChromeInboundMessage::ControlResponse {
                request_id,
                ok,
                surface_id,
                detail,
                data,
            } => {
                if let Some(waiter) = self.pending_controls.lock().await.remove(&request_id) {
                    let _ = waiter.send(ChromeControlReply {
                        ok,
                        surface_id,
                        detail: detail.unwrap_or_default(),
                        data,
                    });
                }
            }
            ChromeInboundMessage::TabClosed { surface_id } => {
                self.ledger.remove_surface(&surface_id);
            }
        }
    }

    pub async fn send_control(
        &self,
        cmd: ChromeOutboundMessage,
        request_id: String,
        timeout_ms: u64,
    ) -> ChromeControlReply {
        let tx = match self.outbound.lock().await.clone() {
            Some(tx) => tx,
            None => {
                return ChromeControlReply {
                    ok: false,
                    surface_id: None,
                    detail: "Chrome provider not connected".to_string(),
                    data: None,
                };
            }
        };
        let (res_tx, res_rx) = oneshot::channel();
        self.pending_controls
            .lock()
            .await
            .insert(request_id.clone(), res_tx);
        let serialized = match serde_json::to_string(&cmd) {
            Ok(s) => s,
            Err(e) => {
                self.pending_controls.lock().await.remove(&request_id);
                return ChromeControlReply {
                    ok: false,
                    surface_id: None,
                    detail: format!("Serialize error: {e}"),
                    data: None,
                };
            }
        };
        if tx.send(serialized).is_err() {
            self.pending_controls.lock().await.remove(&request_id);
            return ChromeControlReply {
                ok: false,
                surface_id: None,
                detail: "Chrome bridge channel closed".to_string(),
                data: None,
            };
        }
        match tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), res_rx).await {
            Ok(Ok(reply)) => reply,
            _ => {
                self.pending_controls.lock().await.remove(&request_id);
                ChromeControlReply {
                    ok: false,
                    surface_id: None,
                    detail: "Timed out waiting for Chrome control response".to_string(),
                    data: None,
                }
            }
        }
    }

    pub async fn request_fresh_snapshot(&self, surface_id: Option<String>) {
        if let Some(tx) = self.outbound.lock().await.as_ref() {
            let cmd = ChromeOutboundMessage::RequestSnapshot { surface_id };
            if let Ok(json) = serde_json::to_string(&cmd) {
                let _ = tx.send(json);
            }
        }
    }

    pub async fn dispatch_action(
        &self,
        request_id: Uuid,
        handle: &HandleEntry,
        action: &UiAction,
        timeout_ms: u64,
    ) -> DispatchOutcome {
        let tx = match self.outbound.lock().await.clone() {
            Some(tx) => tx,
            None => {
                return DispatchOutcome::NotDispatched {
                    reason: "Chrome provider not connected".to_string(),
                };
            }
        };

        let req_id_str = request_id.to_string();
        let (res_tx, res_rx) = oneshot::channel();
        self.pending_actions
            .lock()
            .await
            .insert(req_id_str.clone(), res_tx);

        let cmd = ChromeOutboundMessage::ActionCommand {
            request_id: req_id_str.clone(),
            surface_id: handle.surface_id.clone(),
            frame_id: handle.frame_id.clone(),
            source_id: handle.source_object_id.clone(),
            epoch: handle.epoch,
            action: action.clone(),
        };

        let serialized = match serde_json::to_string(&cmd) {
            Ok(s) => s,
            Err(e) => {
                self.pending_actions.lock().await.remove(&req_id_str);
                return DispatchOutcome::NotDispatched {
                    reason: format!("Failed to serialize Chrome command: {e}"),
                };
            }
        };

        if tx.send(serialized).is_err() {
            self.pending_actions.lock().await.remove(&req_id_str);
            return DispatchOutcome::NotDispatched {
                reason: "Chrome bridge channel closed before send".to_string(),
            };
        }

        match tokio::time::timeout(std::time::Duration::from_millis(timeout_ms.min(5000)), res_rx)
            .await
        {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => DispatchOutcome::OutcomeUnknown {
                reason: "Chrome bridge closed while awaiting action acknowledgement".to_string(),
            },
            Err(_) => {
                self.pending_actions.lock().await.remove(&req_id_str);
                DispatchOutcome::OutcomeUnknown {
                    reason: "Timed out awaiting Chrome action acknowledgement; outcome unknown"
                        .to_string(),
                }
            }
        }
    }
}

fn opt_bool(b: Option<bool>) -> TriState {
    match b {
        Some(true) => TriState::True,
        Some(false) => TriState::False,
        None => TriState::Unknown,
    }
}

fn parse_capability(s: &str) -> Option<Capability> {
    match s {
        "activate" => Some(Capability::Activate),
        "focus" => Some(Capability::Focus),
        "set_value" => Some(Capability::SetValue),
        "set_checked" => Some(Capability::SetChecked),
        "select_option" => Some(Capability::SelectOption),
        "type_text" => Some(Capability::TypeText),
        "scroll" => Some(Capability::Scroll),
        "expand" => Some(Capability::Expand),
        _ => None,
    }
}
