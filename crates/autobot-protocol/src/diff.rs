use crate::ir::{NodeRef, ProviderKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiEventKind {
    SurfaceAdded,
    SurfaceRemoved,
    SurfaceChanged,
    NodeAdded,
    NodeRemoved,
    NodeChanged,
    NodeInvalidated,
    FocusChanged,
    WindowActivated,
    NavigationChanged,
    ModalOpened,
    ModalClosed,
    ActionStarted,
    ActionCompleted,
    ActionFailed,
    ProviderConnected,
    ProviderDisconnected,
    ProviderResyncRequired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiChange {
    pub sequence: u64,
    pub kind: UiEventKind,
    pub provider: ProviderKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_ref: Option<NodeRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub changed_fields: BTreeMap<String, serde_json::Value>,
    pub observed_at_monotonic_ns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHealth {
    pub provider: ProviderKind,
    pub connected: bool,
    pub stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Scoped quiescence is supporting evidence, NEVER proof that an app finished async work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuiescenceObservation {
    pub scope: String,
    pub quiet_for_ms: u64,
    pub providers_observed: Vec<ProviderKind>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiDiff {
    pub schema: String,
    pub session_id: String,
    pub from_sequence: u64,
    pub to_sequence: u64,
    pub history_truncated: bool,
    pub changes: Vec<UiChange>,
    pub invalidated_refs: Vec<NodeRef>,
    pub provider_health: Vec<ProviderHealth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiescence: Option<QuiescenceObservation>,
}
