use autobot_protocol::diff::{ProviderHealth, UiChange, UiDiff, UiEventKind};
use autobot_protocol::ir::{
    compute_spatial_relations, EvidenceFreshness, NodeRef, PropertyObs, ProviderKind,
    UiNode, UiRelation, UiRole, UiSnapshot, UiSurface,
};
use autobot_protocol::rpc::{FindRequest, FindResult, InspectRequest};
use autobot_protocol::{DIFF_SCHEMA_VERSION, IR_SCHEMA_VERSION};
use chrono::Utc;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::RwLock;
use std::time::Instant;
use tokio::sync::broadcast;
use uuid::Uuid;

const MAX_EVENT_HISTORY: usize = 4096;

#[derive(Debug, Clone)]
pub struct HandleEntry {
    pub public_id: String,
    pub generation: u64,
    pub epoch: u64,
    pub provider: ProviderKind,
    pub source_object_id: String,
    pub surface_id: String,
    pub frame_id: Option<String>,
    pub last_role: UiRole,
    pub last_name: Option<String>,
    pub last_landmark: Option<String>,
    pub invalidated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandleValidationError {
    NotFound(String),
    Stale(String),
    ProviderStale(ProviderKind),
}

struct LedgerInner {
    session_id: String,
    sequence: u64,
    started_at: Instant,
    surfaces: HashMap<String, UiSurface>,
    /// Keyed by public node id (`n_...`).
    nodes: HashMap<String, UiNode>,
    /// Keyed by `(provider, surface_id, source_object_id)` -> public node id.
    source_index: HashMap<(ProviderKind, String, String), String>,
    /// Keyed by public node id -> handle metadata (retained even after invalidation to detect stale reuse!).
    handles: HashMap<String, HandleEntry>,
    relations: Vec<UiRelation>,
    events: VecDeque<UiChange>,
    invalidated_log: VecDeque<(u64, NodeRef)>,
    provider_health: HashMap<ProviderKind, ProviderHealth>,
    next_node_counter: u64,
    history_dropped: bool,
}

pub struct EvidenceLedger {
    inner: RwLock<LedgerInner>,
    seq_tx: broadcast::Sender<u64>,
}

impl EvidenceLedger {
    pub fn new() -> Self {
        let (seq_tx, _) = broadcast::channel(512);
        let mut provider_health = HashMap::new();
        for p in [
            ProviderKind::X11,
            ProviderKind::AtSpi,
            ProviderKind::ChromeDom,
            ProviderKind::Vision,
        ] {
            provider_health.insert(
                p,
                ProviderHealth {
                    provider: p,
                    connected: false,
                    stale: false,
                    detail: Some("not connected".to_string()),
                },
            );
        }

        Self {
            inner: RwLock::new(LedgerInner {
                session_id: format!("s_{}", &Uuid::new_v4().to_string()[..8]),
                sequence: 0,
                started_at: Instant::now(),
                surfaces: HashMap::new(),
                nodes: HashMap::new(),
                source_index: HashMap::new(),
                handles: HashMap::new(),
                relations: Vec::new(),
                events: VecDeque::with_capacity(512),
                invalidated_log: VecDeque::with_capacity(512),
                provider_health,
                next_node_counter: 1,
                history_dropped: false,
            }),
            seq_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<u64> {
        self.seq_tx.subscribe()
    }

    pub fn session_id(&self) -> String {
        self.inner.read().unwrap().session_id.clone()
    }

    pub fn sequence(&self) -> u64 {
        self.inner.read().unwrap().sequence
    }

    pub fn now_monotonic_ns(&self) -> u64 {
        self.inner.read().unwrap().started_at.elapsed().as_nanos() as u64
    }

    pub fn counts(&self) -> (usize, usize) {
        let g = self.inner.read().unwrap();
        (g.surfaces.len(), g.nodes.len())
    }

    pub fn provider_health_list(&self) -> Vec<ProviderHealth> {
        let g = self.inner.read().unwrap();
        let mut out: Vec<_> = g.provider_health.values().cloned().collect();
        out.sort_by_key(|h| h.provider.to_string());
        out
    }

    pub fn set_provider_health(
        &self,
        provider: ProviderKind,
        connected: bool,
        stale: bool,
        detail: Option<String>,
    ) {
        let seq = {
            let mut g = self.inner.write().unwrap();
            let was_connected = g
                .provider_health
                .get(&provider)
                .map(|h| h.connected)
                .unwrap_or(false);

            g.provider_health.insert(
                provider,
                ProviderHealth {
                    provider,
                    connected,
                    stale,
                    detail,
                },
            );

            if !connected && was_connected {
                let surface_ids: Vec<String> = g
                    .surfaces
                    .values()
                    .filter(|s| s.provider == provider)
                    .map(|s| s.id.clone())
                    .collect();
                for sid in surface_ids {
                    if let Some(s) = g.surfaces.get_mut(&sid) {
                        s.stale = true;
                    }
                }
                for node in g.nodes.values_mut() {
                    if node.evidence.provider == provider {
                        node.evidence.freshness = EvidenceFreshness::Stale;
                    }
                }
                let ns = g.started_at.elapsed().as_nanos() as u64;
                Self::push_event_locked(
                    &mut g,
                    UiEventKind::ProviderDisconnected,
                    provider,
                    None,
                    None,
                    BTreeMap::new(),
                    ns,
                );
                g.sequence
            } else if connected && !was_connected {
                let ns = g.started_at.elapsed().as_nanos() as u64;
                Self::push_event_locked(
                    &mut g,
                    UiEventKind::ProviderConnected,
                    provider,
                    None,
                    None,
                    BTreeMap::new(),
                    ns,
                );
                g.sequence
            } else {
                g.sequence
            }
        };
        let _ = self.seq_tx.send(seq);
    }

    fn push_event_locked(
        g: &mut LedgerInner,
        kind: UiEventKind,
        provider: ProviderKind,
        node_ref: Option<NodeRef>,
        surface_id: Option<String>,
        changed_fields: BTreeMap<String, serde_json::Value>,
        observed_at_monotonic_ns: u64,
    ) {
        g.sequence += 1;
        let seq = g.sequence;
        if g.events.len() >= MAX_EVENT_HISTORY {
            g.events.pop_front();
            g.history_dropped = true;
        }
        g.events.push_back(UiChange {
            sequence: seq,
            kind,
            provider,
            node_ref,
            surface_id,
            changed_fields,
            observed_at_monotonic_ns,
        });
    }

    fn record_invalidation_locked(g: &mut LedgerInner, node_ref: NodeRef, provider: ProviderKind, surface_id: String, ns: u64) {
        if g.invalidated_log.len() >= MAX_EVENT_HISTORY {
            g.invalidated_log.pop_front();
        }
        g.invalidated_log.push_back((g.sequence + 1, node_ref.clone()));
        Self::push_event_locked(
            g,
            UiEventKind::NodeInvalidated,
            provider,
            Some(node_ref),
            Some(surface_id),
            BTreeMap::new(),
            ns,
        );
    }

    /// Replace all surfaces belonging to X11 window enumeration (without touching Chrome/AT-SPI nodes).
    pub fn upsert_x11_windows(&self, windows: Vec<UiSurface>) -> u64 {
        let seq = {
            let mut g = self.inner.write().unwrap();
            let ns = g.started_at.elapsed().as_nanos() as u64;
            let incoming_ids: HashSet<String> = windows.iter().map(|w| w.id.clone()).collect();
            let removed: Vec<String> = g
                .surfaces
                .values()
                .filter(|s| s.provider == ProviderKind::X11 && !incoming_ids.contains(&s.id))
                .map(|s| s.id.clone())
                .collect();
            for sid in removed {
                g.surfaces.remove(&sid);
                Self::push_event_locked(
                    &mut g,
                    UiEventKind::SurfaceRemoved,
                    ProviderKind::X11,
                    None,
                    Some(sid),
                    BTreeMap::new(),
                    ns,
                );
            }
            for mut w in windows {
                let prev = g.surfaces.get(&w.id).cloned();
                let active_changed = prev
                    .as_ref()
                    .map(|p| p.is_active_window != w.is_active_window)
                    .unwrap_or(w.is_active_window.is_true());
                let focus_changed = prev
                    .as_ref()
                    .map(|p| p.has_keyboard_focus != w.has_keyboard_focus)
                    .unwrap_or(w.has_keyboard_focus.is_true());

                w.observed_sequence = g.sequence + 1;
                let wid = w.id.clone();
                g.surfaces.insert(wid.clone(), w.clone());

                if prev.is_none() {
                    Self::push_event_locked(
                        &mut g,
                        UiEventKind::SurfaceAdded,
                        ProviderKind::X11,
                        None,
                        Some(wid.clone()),
                        BTreeMap::new(),
                        ns,
                    );
                } else if active_changed && w.is_active_window.is_true() {
                    let mut fields = BTreeMap::new();
                    fields.insert("title".to_string(), serde_json::json!(w.title));
                    Self::push_event_locked(
                        &mut g,
                        UiEventKind::WindowActivated,
                        ProviderKind::X11,
                        None,
                        Some(wid.clone()),
                        fields,
                        ns,
                    );
                } else if focus_changed {
                    let mut fields = BTreeMap::new();
                    fields.insert(
                        "has_keyboard_focus".to_string(),
                        serde_json::json!(w.has_keyboard_focus),
                    );
                    Self::push_event_locked(
                        &mut g,
                        UiEventKind::FocusChanged,
                        ProviderKind::X11,
                        None,
                        Some(wid.clone()),
                        fields,
                        ns,
                    );
                }
            }
            g.sequence
        };
        let _ = self.seq_tx.send(seq);
        seq
    }

    /// Ingest a full provider-scoped surface observation (Chrome DOM or AT-SPI2).
    /// Handles strict epoch invalidation, detached-element handle invalidation, and secret redaction.
    pub fn ingest_surface_observation(
        &self,
        mut surface: UiSurface,
        incoming_nodes: Vec<UiNode>,
        incoming_relations: Vec<UiRelation>,
    ) -> u64 {
        let seq = {
            let mut g = self.inner.write().unwrap();
            let ns = g.started_at.elapsed().as_nanos() as u64;
            let provider = surface.provider;
            let surface_id = surface.id.clone();
            let new_epoch = surface.epoch;

            let prev_surface = g.surfaces.get(&surface_id).cloned();
            let epoch_changed = prev_surface
                .as_ref()
                .map(|p| p.epoch != new_epoch)
                .unwrap_or(false);

            // If document/surface epoch changed (e.g., navigation), invalidate ALL old handles on this surface!
            if epoch_changed {
                let old_ids: Vec<String> = g
                    .nodes
                    .values()
                    .filter(|n| n.surface_id == surface_id && n.evidence.provider == provider)
                    .map(|n| n.r#ref.id.clone())
                    .collect();
                for old_id in old_ids {
                    if let Some(old_node) = g.nodes.remove(&old_id) {
                        g.source_index.remove(&(
                            provider,
                            surface_id.clone(),
                            old_node.evidence.source_object_id.clone(),
                        ));
                        if let Some(h) = g.handles.get_mut(&old_id) {
                            h.invalidated = true;
                        }
                        Self::record_invalidation_locked(
                            &mut g,
                            old_node.r#ref,
                            provider,
                            surface_id.clone(),
                            ns,
                        );
                    }
                }
                let mut fields = BTreeMap::new();
                fields.insert("epoch".to_string(), serde_json::json!(new_epoch));
                if let Some(ref url) = surface.url {
                    fields.insert("url".to_string(), serde_json::json!(url));
                }
                Self::push_event_locked(
                    &mut g,
                    UiEventKind::NavigationChanged,
                    provider,
                    None,
                    Some(surface_id.clone()),
                    fields,
                    ns,
                );
            }

            surface.stale = false;
            surface.observed_sequence = g.sequence + 1;
            g.surfaces.insert(surface_id.clone(), surface.clone());

            if prev_surface.is_none() {
                Self::push_event_locked(
                    &mut g,
                    UiEventKind::SurfaceAdded,
                    provider,
                    None,
                    Some(surface_id.clone()),
                    BTreeMap::new(),
                    ns,
                );
            }

            // Track which source_object_ids are present in this fresh snapshot
            let mut seen_source_ids: HashSet<String> = HashSet::with_capacity(incoming_nodes.len());
            let mut source_to_ref: HashMap<String, NodeRef> =
                HashMap::with_capacity(incoming_nodes.len());

            for mut node in incoming_nodes {
                // Enforce secret redaction before touching the ledger!
                if node.sensitive || matches!(node.role, UiRole::PasswordField) {
                    node.sensitive = true;
                    node.value = PropertyObs::redacted("autobot_redaction_policy");
                }

                let src_id = node.evidence.source_object_id.clone();
                seen_source_ids.insert(src_id.clone());

                let key = (provider, surface_id.clone(), src_id.clone());
                let (node_ref, is_new, prev_node) = if let Some(existing_id) = g.source_index.get(&key).cloned() {
                    let prev = g.nodes.get(&existing_id).cloned();
                    let h = g.handles.get_mut(&existing_id).unwrap();
                    if h.epoch != new_epoch || h.invalidated {
                        // Never reuse an invalidated handle; mint a fresh handle ID!
                        let fresh_id = format!("n_{:x}", g.next_node_counter);
                        g.next_node_counter += 1;
                        let nr = NodeRef::new(fresh_id.clone(), 1, new_epoch);
                        g.source_index.insert(key, fresh_id.clone());
                        g.handles.insert(
                            fresh_id.clone(),
                            HandleEntry {
                                public_id: fresh_id,
                                generation: 1,
                                epoch: new_epoch,
                                provider,
                                source_object_id: src_id.clone(),
                                surface_id: surface_id.clone(),
                                frame_id: node.frame_id.clone(),
                                last_role: node.role.clone(),
                                last_name: node.name.clone(),
                                last_landmark: node.landmark.clone(),
                                invalidated: false,
                            },
                        );
                        (nr, true, None)
                    } else {
                        h.last_role = node.role.clone();
                        h.last_name = node.name.clone();
                        h.last_landmark = node.landmark.clone();
                        let nr = NodeRef::new(existing_id, h.generation, h.epoch);
                        (nr, false, prev)
                    }
                } else {
                    let fresh_id = format!("n_{:x}", g.next_node_counter);
                    g.next_node_counter += 1;
                    let nr = NodeRef::new(fresh_id.clone(), 1, new_epoch);
                    g.source_index.insert(key, fresh_id.clone());
                    g.handles.insert(
                        fresh_id.clone(),
                        HandleEntry {
                            public_id: fresh_id,
                            generation: 1,
                            epoch: new_epoch,
                            provider,
                            source_object_id: src_id.clone(),
                            surface_id: surface_id.clone(),
                            frame_id: node.frame_id.clone(),
                            last_role: node.role.clone(),
                            last_name: node.name.clone(),
                            last_landmark: node.landmark.clone(),
                            invalidated: false,
                        },
                    );
                    (nr, true, None)
                };

                node.r#ref = node_ref.clone();
                node.surface_id = surface_id.clone();
                node.evidence.epoch = new_epoch;
                node.evidence.observed_at_monotonic_ns = ns;
                node.evidence.freshness = EvidenceFreshness::Fresh;

                source_to_ref.insert(src_id, node_ref.clone());

                if is_new {
                    node.evidence.sequence = g.sequence + 1;
                    g.nodes.insert(node_ref.id.clone(), node.clone());
                    let mut fields = BTreeMap::new();
                    fields.insert("role".to_string(), serde_json::json!(node.role.as_str()));
                    if let Some(ref name) = node.name {
                        fields.insert("name".to_string(), serde_json::json!(name));
                    }
                    let evt_kind = if matches!(node.role, UiRole::Dialog)
                        && node.state.visible.is_true()
                        && node.state.modal.is_true()
                    {
                        UiEventKind::ModalOpened
                    } else {
                        UiEventKind::NodeAdded
                    };
                    Self::push_event_locked(
                        &mut g,
                        evt_kind,
                        provider,
                        Some(node_ref),
                        Some(surface_id.clone()),
                        fields,
                        ns,
                    );
                } else if let Some(prev) = prev_node {
                    let mut changes = BTreeMap::new();
                    if prev.state != node.state {
                        if prev.state.enabled != node.state.enabled {
                            changes.insert("enabled".to_string(), serde_json::json!(node.state.enabled));
                        }
                        if prev.state.visible != node.state.visible {
                            changes.insert("visible".to_string(), serde_json::json!(node.state.visible));
                        }
                        if prev.state.checked != node.state.checked {
                            changes.insert("checked".to_string(), serde_json::json!(node.state.checked));
                        }
                        if prev.state.focused != node.state.focused {
                            changes.insert("focused".to_string(), serde_json::json!(node.state.focused));
                        }
                        if prev.state.occluded != node.state.occluded {
                            changes.insert("occluded".to_string(), serde_json::json!(node.state.occluded));
                        }
                    }
                    if prev.value != node.value && !node.sensitive {
                        changes.insert("value".to_string(), serde_json::json!(node.value.value));
                    }
                    if prev.name != node.name {
                        changes.insert("name".to_string(), serde_json::json!(node.name));
                    }
                    if !changes.is_empty() {
                        node.evidence.sequence = g.sequence + 1;
                        g.nodes.insert(node_ref.id.clone(), node);
                        Self::push_event_locked(
                            &mut g,
                            UiEventKind::NodeChanged,
                            provider,
                            Some(node_ref),
                            Some(surface_id.clone()),
                            changes,
                            ns,
                        );
                    } else {
                        node.evidence.sequence = prev.evidence.sequence;
                        g.nodes.insert(node_ref.id.clone(), node);
                    }
                }
            }

            // Detect removed / detached elements on this surface and IMMEDIATELY invalidate their handles!
            let vanished: Vec<(String, String, NodeRef, bool)> = g
                .nodes
                .values()
                .filter(|n| {
                    n.surface_id == surface_id
                        && n.evidence.provider == provider
                        && !seen_source_ids.contains(&n.evidence.source_object_id)
                })
                .map(|n| {
                    (
                        n.r#ref.id.clone(),
                        n.evidence.source_object_id.clone(),
                        n.r#ref.clone(),
                        matches!(n.role, UiRole::Dialog) && n.state.modal.is_true(),
                    )
                })
                .collect();

            for (pub_id, src_id, nr, was_modal) in vanished {
                g.nodes.remove(&pub_id);
                g.source_index
                    .remove(&(provider, surface_id.clone(), src_id));
                if let Some(h) = g.handles.get_mut(&pub_id) {
                    h.invalidated = true;
                }
                Self::record_invalidation_locked(&mut g, nr.clone(), provider, surface_id.clone(), ns);
                if was_modal {
                    Self::push_event_locked(
                        &mut g,
                        UiEventKind::ModalClosed,
                        provider,
                        Some(nr),
                        Some(surface_id.clone()),
                        BTreeMap::new(),
                        ns,
                    );
                }
            }

            // Update relations for this surface
            let LedgerInner {
                ref mut relations,
                ref nodes,
                ..
            } = *g;
            relations.retain(|rel| {
                nodes
                    .get(&rel.from.id)
                    .map(|n| n.surface_id != surface_id)
                    .unwrap_or(false)
            });
            for rel in incoming_relations {
                if let (Some(from_nr), Some(to_nr)) = (
                    source_to_ref.get(&rel.from.id),
                    source_to_ref.get(&rel.to.id),
                ) {
                    g.relations.push(UiRelation {
                        from: from_nr.clone(),
                        to: to_nr.clone(),
                        kind: rel.kind,
                        evidence_source: rel.evidence_source,
                    });
                }
            }

            g.sequence
        };

        let _ = self.seq_tx.send(seq);
        seq
    }

    pub fn invalidate_handle(&self, node_ref: &NodeRef) {
        let seq = {
            let mut g = self.inner.write().unwrap();
            let ns = g.started_at.elapsed().as_nanos() as u64;
            if let Some(h) = g.handles.get_mut(&node_ref.id) {
                h.invalidated = true;
                let provider = h.provider;
                let surface_id = h.surface_id.clone();
                g.nodes.remove(&node_ref.id);
                Self::record_invalidation_locked(&mut g, node_ref.clone(), provider, surface_id, ns);
            }
            g.sequence
        };
        let _ = self.seq_tx.send(seq);
    }

    pub fn remove_surface(&self, surface_id: &str) {
        let seq = {
            let mut g = self.inner.write().unwrap();
            let ns = g.started_at.elapsed().as_nanos() as u64;
            if let Some(surf) = g.surfaces.remove(surface_id) {
                let provider = surf.provider;
                let old_ids: Vec<String> = g
                    .nodes
                    .values()
                    .filter(|n| n.surface_id == surface_id)
                    .map(|n| n.r#ref.id.clone())
                    .collect();
                for id in old_ids {
                    if let Some(n) = g.nodes.remove(&id) {
                        g.source_index.remove(&(
                            provider,
                            surface_id.to_string(),
                            n.evidence.source_object_id,
                        ));
                        if let Some(h) = g.handles.get_mut(&id) {
                            h.invalidated = true;
                        }
                    }
                }
                Self::push_event_locked(
                    &mut g,
                    UiEventKind::SurfaceRemoved,
                    provider,
                    None,
                    Some(surface_id.to_string()),
                    BTreeMap::new(),
                    ns,
                );
            }
            g.sequence
        };
        let _ = self.seq_tx.send(seq);
    }

    pub fn validate_handle(
        &self,
        node_ref: &NodeRef,
    ) -> Result<(UiNode, HandleEntry), HandleValidationError> {
        let g = self.inner.read().unwrap();
        let entry = g
            .handles
            .get(&node_ref.id)
            .ok_or_else(|| HandleValidationError::NotFound(node_ref.to_token()))?;

        if entry.invalidated {
            return Err(HandleValidationError::Stale(format!(
                "handle {} was invalidated (detached/removed/navigated)",
                node_ref.to_token()
            )));
        }
        if entry.generation != node_ref.generation || entry.epoch != node_ref.epoch {
            return Err(HandleValidationError::Stale(format!(
                "handle {} stale (current g{}.e{})",
                node_ref.to_token(),
                entry.generation,
                entry.epoch
            )));
        }
        if let Some(surface) = g.surfaces.get(&entry.surface_id) {
            if surface.stale {
                return Err(HandleValidationError::ProviderStale(entry.provider));
            }
        }
        let node = g
            .nodes
            .get(&node_ref.id)
            .cloned()
            .ok_or_else(|| HandleValidationError::Stale(node_ref.to_token()))?;
        Ok((node, entry.clone()))
    }

    pub fn get_surface(&self, surface_id: &str) -> Option<UiSurface> {
        self.inner.read().unwrap().surfaces.get(surface_id).cloned()
    }

    pub fn list_windows(&self) -> (u64, Vec<UiSurface>) {
        let g = self.inner.read().unwrap();
        let mut surfaces: Vec<UiSurface> = g.surfaces.values().cloned().collect();
        surfaces.sort_by(|a, b| {
            b.is_active_window
                .is_true()
                .cmp(&a.is_active_window.is_true())
                .then_with(|| a.id.cmp(&b.id))
        });
        (g.sequence, surfaces)
    }

    pub fn find(&self, req: &FindRequest) -> FindResult {
        let g = self.inner.read().unwrap();
        let loc = &req.locator;

        let anchor_rect = req
            .near_ref
            .as_ref()
            .and_then(|nr| g.nodes.get(&nr.id))
            .and_then(|n| n.geometry);

        let mut matches = Vec::new();
        for node in g.nodes.values() {
            // Skip nodes belonging to stale/disconnected surfaces unless explicitly targeted by surface_id
            if loc.surface_id.is_none() {
                if g.surfaces.get(&node.surface_id).map(|s| s.stale).unwrap_or(false) {
                    continue;
                }
            }
            if let Some(ref sid) = loc.surface_id {
                if &node.surface_id != sid {
                    continue;
                }
            }
            if let Some(ref within) = loc.within {
                let within_lower = within.to_ascii_lowercase();
                let landmark_match = node
                    .landmark
                    .as_deref()
                    .map(|l| l.to_ascii_lowercase().contains(&within_lower))
                    .unwrap_or(false);
                let surface_match = g
                    .surfaces
                    .get(&node.surface_id)
                    .map(|s| {
                        s.id.eq_ignore_ascii_case(within)
                            || s.title.to_ascii_lowercase().contains(&within_lower)
                    })
                    .unwrap_or(false);
                if !landmark_match && !surface_match {
                    continue;
                }
            }
            if let Some(ref role) = loc.role {
                if &node.role != role {
                    continue;
                }
            }
            if let Some(ref wanted_name) = loc.name {
                let Some(ref actual) = node.name else {
                    continue;
                };
                if loc.exact_name {
                    if !actual.trim().eq_ignore_ascii_case(wanted_name.trim()) {
                        continue;
                    }
                } else if !actual
                    .to_ascii_lowercase()
                    .contains(&wanted_name.to_ascii_lowercase())
                {
                    continue;
                }
            }
            if loc.require_visible && !node.state.visible.is_true() {
                continue;
            }
            if loc.require_enabled && !node.state.enabled.is_true() {
                continue;
            }
            if let (Some(wanted_rel), Some(a_rect)) = (req.spatial_relation, anchor_rect) {
                let Some(n_rect) = node.geometry else {
                    continue;
                };
                if !compute_spatial_relations(&n_rect, &a_rect).contains(&wanted_rel) {
                    continue;
                }
            }

            let mut projected = node.clone();
            projected.geometry = None; // Never leak raw coordinates by default
            matches.push(projected);
        }

        matches.sort_by(|a, b| a.r#ref.id.cmp(&b.r#ref.id));
        let limit = if loc.max_results == 0 {
            10
        } else {
            loc.max_results
        };
        let truncated = matches.len() > limit;
        matches.truncate(limit);

        FindResult {
            snapshot_sequence: g.sequence,
            matches,
            truncated,
            repair_hints: Vec::new(),
        }
    }

    pub fn inspect(&self, req: &InspectRequest) -> UiSnapshot {
        let g = self.inner.read().unwrap();
        let target_surface_ids: HashSet<String> = if let Some(ref sid) = req.surface_id {
            let mut s = HashSet::new();
            s.insert(sid.clone());
            s
        } else if req.active {
            // Prefer active browser/native surface with nodes; fall back to active X11 window
            let active_non_x11: Vec<String> = g
                .surfaces
                .values()
                .filter(|s| s.provider != ProviderKind::X11 && s.is_active_window.is_true())
                .map(|s| s.id.clone())
                .collect();
            if !active_non_x11.is_empty() {
                active_non_x11.into_iter().collect()
            } else {
                let any_non_x11: Vec<String> = g
                    .surfaces
                    .values()
                    .filter(|s| s.provider != ProviderKind::X11)
                    .map(|s| s.id.clone())
                    .collect();
                if !any_non_x11.is_empty() {
                    any_non_x11.into_iter().collect()
                } else {
                    g.surfaces
                        .values()
                        .filter(|s| s.is_active_window.is_true())
                        .map(|s| s.id.clone())
                        .collect()
                }
            }
        } else {
            g.surfaces.keys().cloned().collect()
        };

        let surfaces: Vec<UiSurface> = g
            .surfaces
            .values()
            .filter(|s| target_surface_ids.contains(&s.id))
            .cloned()
            .collect();

        let mut warnings = Vec::new();
        for s in &surfaces {
            if s.stale {
                warnings.push(format!("surface '{}' is stale (provider resync required)", s.id));
            }
        }

        let mut nodes: Vec<UiNode> = g
            .nodes
            .values()
            .filter(|n| target_surface_ids.contains(&n.surface_id))
            .filter(|n| !req.interactive_only || !n.capabilities.is_empty())
            .cloned()
            .map(|mut n| {
                if !req.include_geometry {
                    n.geometry = None;
                }
                n
            })
            .collect();

        // Prioritize high-signal interactive controls over massive link lists before bounding context!
        nodes.sort_by(|a, b| {
            node_projection_priority(a)
                .cmp(&node_projection_priority(b))
                .then_with(|| a.r#ref.id.cmp(&b.r#ref.id))
        });

        let total_nodes = nodes.len();
        let cap = if req.max_nodes == 0 { 120 } else { req.max_nodes };
        if total_nodes > cap {
            nodes.truncate(cap);
            warnings.push(format!(
                "Projection bounded to {cap} of {total_nodes} nodes (high-signal controls prioritized). Use `ui find` to pull specific targets."
            ));
        }

        let relations: Vec<UiRelation> = g
            .relations
            .iter()
            .filter(|r| {
                g.nodes
                    .get(&r.from.id)
                    .map(|n| target_surface_ids.contains(&n.surface_id))
                    .unwrap_or(false)
            })
            .cloned()
            .collect();

        UiSnapshot {
            schema: IR_SCHEMA_VERSION.to_string(),
            session_id: g.session_id.clone(),
            sequence: g.sequence,
            observed_at: Utc::now().to_rfc3339(),
            surfaces,
            nodes,
            relations,
            warnings,
        }
    }

    pub fn diff(&self, from_sequence: u64) -> UiDiff {
        let g = self.inner.read().unwrap();
        let changes: Vec<UiChange> = g
            .events
            .iter()
            .filter(|e| e.sequence > from_sequence)
            .cloned()
            .collect();
        let invalidated_refs: Vec<NodeRef> = g
            .invalidated_log
            .iter()
            .filter(|(seq, _)| *seq > from_sequence)
            .map(|(_, nr)| nr.clone())
            .collect();
        let oldest_seq = g.events.front().map(|e| e.sequence).unwrap_or(g.sequence);
        let history_truncated = g.history_dropped && from_sequence < oldest_seq;

        let mut provider_health: Vec<_> = g.provider_health.values().cloned().collect();
        provider_health.sort_by_key(|h| h.provider.to_string());

        UiDiff {
            schema: DIFF_SCHEMA_VERSION.to_string(),
            session_id: g.session_id.clone(),
            from_sequence,
            to_sequence: g.sequence,
            history_truncated,
            changes,
            invalidated_refs,
            provider_health,
            quiescence: None,
        }
    }

    /// Look up active X11 window focus truth for focus-safety checks.
    pub fn active_x11_focus(&self) -> (Option<UiSurface>, Option<UiSurface>) {
        let g = self.inner.read().unwrap();
        let active = g
            .surfaces
            .values()
            .find(|s| s.provider == ProviderKind::X11 && s.is_active_window.is_true())
            .cloned();
        let focused = g
            .surfaces
            .values()
            .find(|s| s.provider == ProviderKind::X11 && s.has_keyboard_focus.is_true())
            .cloned();
        (active, focused)
    }

    /// Find all current nodes on a surface with valid geometry (for Set-of-Mark `ui view --annotate`).
    /// For X11 windows, also collects visible AT-SPI interactive boxes whose screen coordinates fall inside the window.
    pub fn surface_node_boxes(&self, surface_id: &str) -> Vec<(String, autobot_protocol::ir::Rect)> {
        let g = self.inner.read().unwrap();
        let mut boxes: Vec<(String, autobot_protocol::ir::Rect)> = g
            .nodes
            .values()
            .filter(|n| n.surface_id == surface_id && n.state.visible.is_true())
            .filter_map(|n| n.geometry.map(|r| (n.r#ref.to_token(), r)))
            .collect();

        if boxes.is_empty() {
            if let Some(win_bounds) = g.surfaces.get(surface_id).and_then(|s| s.bounds) {
                for n in g.nodes.values() {
                    if n.state.visible.is_true() && !n.capabilities.is_empty() {
                        if let Some(r) = n.geometry {
                            if r.coordinate_space == win_bounds.coordinate_space
                                && !r.is_empty()
                                && r.x >= win_bounds.x - 4
                                && r.y >= win_bounds.y - 4
                                && r.right() <= win_bounds.right() + 4
                                && r.bottom() <= win_bounds.bottom() + 4
                            {
                                boxes.push((n.r#ref.to_token(), r));
                            }
                        }
                    }
                }
            }
        }
        boxes.sort_by(|a, b| a.0.cmp(&b.0));
        boxes
    }

    /// Look up historical metadata for a handle even after it has been invalidated (for RepairHints).
    pub fn handle_meta(&self, public_id: &str) -> Option<HandleEntry> {
        self.inner.read().unwrap().handles.get(public_id).cloned()
    }

    /// Find active modal dialogs/alerts and their visible non-occluded actionable controls on a surface.
    pub fn find_modal_controls(&self, surface_id: &str) -> (Option<UiNode>, Vec<UiNode>) {
        let g = self.inner.read().unwrap();
        let modal = g
            .nodes
            .values()
            .find(|n| {
                n.surface_id == surface_id
                    && n.state.visible.is_true()
                    && (n.state.modal.is_true() || matches!(n.role, UiRole::Dialog | UiRole::Alert))
            })
            .cloned();

        let modal_name = modal.as_ref().and_then(|m| m.name.clone());
        let mut controls: Vec<UiNode> = g
            .nodes
            .values()
            .filter(|n| {
                n.surface_id == surface_id
                    && n.state.visible.is_true()
                    && !n.state.occluded.is_true()
                    && !n.capabilities.is_empty()
                    && modal_name
                        .as_deref()
                        .zip(n.landmark.as_deref())
                        .map(|(mn, lm)| lm.eq_ignore_ascii_case(mn))
                        .unwrap_or(false)
            })
            .cloned()
            .collect();
        // Fallback only if modal controls lack a matching landmark
        if controls.is_empty() && modal.is_some() {
            controls = g
                .nodes
                .values()
                .filter(|n| {
                    n.surface_id == surface_id
                        && n.state.visible.is_true()
                        && !n.state.occluded.is_true()
                        && matches!(n.role, UiRole::Button)
                })
                .cloned()
                .collect();
        }
        controls.sort_by(|a, b| a.r#ref.id.cmp(&b.r#ref.id));
        controls.truncate(6);
        (modal, controls)
    }

    /// Find whichever node currently holds keyboard focus on a surface.
    pub fn find_focused_node(&self, surface_id: &str) -> Option<UiNode> {
        let g = self.inner.read().unwrap();
        g.nodes
            .values()
            .find(|n| n.surface_id == surface_id && n.state.focused.is_true())
            .cloned()
    }

    /// Find live nodes on a surface matching a stale handle's role/name (strictly for RepairHint inspection).
    pub fn find_fresh_candidates_like(
        &self,
        surface_id: &str,
        role: &UiRole,
        name: Option<&str>,
    ) -> Vec<UiNode> {
        let g = self.inner.read().unwrap();
        let mut out: Vec<UiNode> = g
            .nodes
            .values()
            .filter(|n| {
                n.surface_id == surface_id
                    && &n.role == role
                    && match (name, n.name.as_deref()) {
                        (Some(a), Some(b)) => a.trim().eq_ignore_ascii_case(b.trim()),
                        (None, _) => true,
                        _ => false,
                    }
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.r#ref.id.cmp(&b.r#ref.id));
        out.truncate(5);
        out
    }

    /// Collect visible status/alert banner messages on a surface (for postcondition failure diagnostics).
    pub fn find_status_messages(&self, surface_id: &str) -> Vec<String> {
        let g = self.inner.read().unwrap();
        let mut msgs: Vec<String> = g
            .nodes
            .values()
            .filter(|n| {
                n.surface_id == surface_id
                    && n.state.visible.is_true()
                    && matches!(n.role, UiRole::Status | UiRole::Alert)
            })
            .filter_map(|n| {
                let txt = n
                    .value
                    .value
                    .as_deref()
                    .or(n.name.as_deref())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())?;
                Some(txt.to_string())
            })
            .collect();
        msgs.sort();
        msgs.dedup();
        msgs.truncate(4);
        msgs
    }
}

impl Default for EvidenceLedger {
    fn default() -> Self {
        Self::new()
    }
}

fn node_projection_priority(n: &UiNode) -> u8 {
    if n.state.modal.is_true() || matches!(n.role, UiRole::Dialog | UiRole::Alert) {
        return 0;
    }
    if n.state.focused.is_true() {
        return 1;
    }
    match n.role {
        UiRole::Button
        | UiRole::TextField
        | UiRole::PasswordField
        | UiRole::TextArea
        | UiRole::CheckBox
        | UiRole::RadioButton
        | UiRole::ComboBox
        | UiRole::Tab
        | UiRole::MenuItem => {
            if n.state.visible.is_true() {
                2
            } else {
                5
            }
        }
        UiRole::Status | UiRole::Heading | UiRole::Canvas => 3,
        UiRole::Link => {
            if n.state.visible.is_true() {
                4
            } else {
                6
            }
        }
        _ => 7,
    }
}
