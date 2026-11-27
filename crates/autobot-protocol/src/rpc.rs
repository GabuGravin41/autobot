use crate::diff::ProviderHealth;
use crate::ir::{NodeRef, SemanticLocator, SpatialRelation, UiNode, UiSurface, VisualRef};
use crate::policy::PolicyMode;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Hard maximum size for one newline-delimited JSON-RPC frame (1 MiB).
pub const MAX_RPC_LINE_BYTES: usize = 1024 * 1024;
/// Stricter cap for Chrome Native Messaging bridge frames (512 KiB).
pub const MAX_NATIVE_MSG_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    DaemonNotReady,
    SessionNotFound,
    ProviderUnavailable,
    ProviderResyncRequired,
    InvalidReference,
    StaleReference,
    TargetNotFound,
    TargetAmbiguous,
    PreconditionFailed,
    ActionUnsupported,
    FocusUnverified,
    WindowContextChanged,
    PermissionRequired,
    ActionTimedOut,
    ActionUncertain,
    EmergencyStopped,
    MessageTooLarge,
    InvalidArgument,
    MethodNotFound,
    InternalError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

impl RpcRequest {
    pub fn new(id: impl Into<serde_json::Value>, method: impl Into<String>, params: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: id.into(),
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcErrorData {
    pub code: ErrorCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<RpcErrorData>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn ok(id: serde_json::Value, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: serde_json::Value, code: ErrorCode, message: impl Into<String>, detail: Option<String>) -> Self {
        let jsonrpc_code = match code {
            ErrorCode::MethodNotFound => -32601,
            ErrorCode::InvalidArgument => -32602,
            ErrorCode::MessageTooLarge => -32600,
            _ => -32000,
        };
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(RpcError {
                code: jsonrpc_code,
                message: message.into(),
                data: Some(RpcErrorData { code, detail }),
            }),
        }
    }
}

#[derive(Debug, Error)]
pub enum FramingError {
    #[error("message exceeds maximum size of {max} bytes (got {actual})")]
    TooLarge { max: usize, actual: usize },
    #[error("invalid JSON frame: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported jsonrpc version: {0}")]
    UnsupportedVersion(String),
}

pub fn encode_rpc_line<T: Serialize>(value: &T) -> Result<String, FramingError> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    if line.len() > MAX_RPC_LINE_BYTES {
        return Err(FramingError::TooLarge {
            max: MAX_RPC_LINE_BYTES,
            actual: line.len(),
        });
    }
    Ok(line)
}

pub fn decode_rpc_request(line: &str) -> Result<RpcRequest, FramingError> {
    if line.len() > MAX_RPC_LINE_BYTES {
        return Err(FramingError::TooLarge {
            max: MAX_RPC_LINE_BYTES,
            actual: line.len(),
        });
    }
    let req: RpcRequest = serde_json::from_str(line.trim())?;
    if req.jsonrpc != "2.0" {
        return Err(FramingError::UnsupportedVersion(req.jsonrpc));
    }
    Ok(req)
}

// --- Typed Method Payloads ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiStatus {
    pub protocol_version: String,
    pub session_id: String,
    pub sequence: u64,
    pub emergency_stopped: bool,
    pub policy_mode: PolicyMode,
    pub accessibility_global_enabled: Option<bool>,
    pub accessibility_mode_note: String,
    pub providers: Vec<ProviderHealth>,
    pub active_surfaces: usize,
    pub tracked_nodes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chrome_ws_port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default = "default_depth")]
    pub depth: usize,
    #[serde(default)]
    pub include_geometry: bool,
    #[serde(default)]
    pub interactive_only: bool,
    #[serde(default = "default_max_nodes")]
    pub max_nodes: usize,
}

impl Default for InspectRequest {
    fn default() -> Self {
        Self {
            surface_id: None,
            active: false,
            depth: default_depth(),
            include_geometry: false,
            interactive_only: false,
            max_nodes: default_max_nodes(),
        }
    }
}

fn default_depth() -> usize {
    4
}

fn default_max_nodes() -> usize {
    120
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindRequest {
    pub locator: SemanticLocator,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub near_ref: Option<NodeRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spatial_relation: Option<SpatialRelation>,
    /// When true (or automatically on 0 matches in a Chrome tab), query the full live DOM bypassing the snapshot cap.
    #[serde(default)]
    pub live_dom: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindResult {
    pub snapshot_sequence: u64,
    pub matches: Vec<UiNode>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_hints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffRequest {
    pub from_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_ref: Option<NodeRef>,
    #[serde(default)]
    pub annotate: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewResult {
    pub visual: VisualRef,
    pub diagnostic: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopResult {
    pub stopped: bool,
    pub sequence: u64,
    pub cancelled_waits: usize,
    pub marked_uncertain: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowsResult {
    pub sequence: u64,
    pub windows: Vec<UiSurface>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabOpenRequest {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSwitchRequest {
    pub surface_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavigateRequest {
    pub surface_id: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabOpResult {
    pub ok: bool,
    pub surface_id: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadPageRequest {
    pub surface_id: String,
    #[serde(default = "default_read_chars")]
    pub max_chars: usize,
}

fn default_read_chars() -> usize {
    12000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadPageResult {
    pub surface_id: String,
    pub title: String,
    pub url: String,
    pub text: String,
    pub total_chars: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    /// Key combo like "ctrl+v", "ctrl+a", "ctrl+end", "Return", "Escape"
    pub keys: String,
    #[serde(default = "default_one")]
    pub repeat: u32,
}

fn default_one() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    pub text: String,
    /// Optional keys to press BEFORE pasting (e.g., ["ctrl+end", "Return", "Return"])
    #[serde(default)]
    pub pre_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputOpResult {
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhaseTimings {
    pub locate_ms: u64,
    pub focus_ms: u64,
    pub dispatch_ms: u64,
    pub settle_ms: u64,
    pub verify_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsertTextRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<NodeRef>,
    pub text: String,
    /// "insert" | "append" | "replace"
    #[serde(default = "default_insert_mode")]
    pub mode: String,
    #[serde(default)]
    pub pre_keys: Vec<String>,
    #[serde(default = "default_true_flag")]
    pub verify: bool,
}

fn default_insert_mode() -> String {
    "insert".to_string()
}

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsertTextResult {
    pub ok: bool,
    pub strategy_used: String,
    pub verified: bool,
    pub verification_method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_diff_pct: Option<f64>,
    pub attempts: u32,
    pub timings: PhaseTimings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_hints: Vec<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodMetrics {
    pub method: String,
    pub calls: u64,
    pub failures: u64,
    pub fallbacks: u64,
    pub avg_total_ms: f64,
    pub max_total_ms: u64,
    pub avg_dispatch_ms: f64,
    pub avg_settle_ms: f64,
    pub avg_verify_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSummary {
    pub telemetry_path: String,
    pub total_calls: u64,
    pub total_vision_captures: u64,
    pub total_fallbacks: u64,
    pub methods: Vec<MethodMetrics>,
}
