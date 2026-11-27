use crate::diff::UiDiff;
use crate::ir::{NodeRef, SemanticLocator};
use crate::policy::{ApprovalToken, RiskTier};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum ActionTarget {
    Ref(NodeRef),
    Locator(SemanticLocator),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum UiAction {
    Activate,
    Focus,
    SetChecked {
        checked: bool,
    },
    SetValue {
        value: String,
        #[serde(default)]
        sensitive: bool,
    },
    SelectOption {
        value: String,
    },
    TypeText {
        text: String,
        #[serde(default)]
        sensitive: bool,
    },
    PressKey {
        key: String,
    },
    ScrollIntoView,
    ScrollBy {
        dx: i32,
        dy: i32,
    },
}

impl UiAction {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Activate => "activate",
            Self::Focus => "focus",
            Self::SetChecked { .. } => "set_checked",
            Self::SetValue { .. } => "set_value",
            Self::SelectOption { .. } => "select_option",
            Self::TypeText { .. } => "type_text",
            Self::PressKey { .. } => "press_key",
            Self::ScrollIntoView => "scroll_into_view",
            Self::ScrollBy { .. } => "scroll_by",
        }
    }

    pub fn is_sensitive(&self) -> bool {
        match self {
            Self::SetValue { sensitive, .. } | Self::TypeText { sensitive, .. } => *sensitive,
            _ => false,
        }
    }

    pub fn idempotency_class(&self) -> IdempotencyClass {
        match self {
            Self::Focus | Self::SetChecked { .. } | Self::SetValue { .. } | Self::SelectOption { .. } | Self::ScrollIntoView => {
                IdempotencyClass::ConditionallyIdempotent
            }
            Self::Activate | Self::TypeText { .. } | Self::PressKey { .. } | Self::ScrollBy { .. } => {
                IdempotencyClass::NonIdempotent
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdempotencyClass {
    Idempotent,
    ConditionallyIdempotent,
    NonIdempotent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorKind {
    ChromeDom,
    AtSpi,
    X11Input,
    NativeApi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Precondition {
    TargetVisible,
    TargetEnabled,
    TargetNotOccluded,
    TargetFocused,
    SurfaceActive { surface_id: String },
    DocumentEpochEquals { epoch: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Postcondition {
    PropertyEquals {
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<ActionTarget>,
        property: String,
        value: serde_json::Value,
    },
    NodeExists {
        locator: SemanticLocator,
    },
    NodeGone {
        target: ActionTarget,
    },
    TextContains {
        locator: SemanticLocator,
        substring: String,
    },
    UrlContains {
        surface_id: String,
        substring: String,
    },
    FocusOn {
        target: ActionTarget,
    },
    /// Require the postcondition to remain true for `stable_ms` (catches optimistic UI reverts!).
    StableFor {
        inner: Box<Postcondition>,
        stable_ms: u64,
    },
}

/// Explicit evidence hierarchy from Research Review v0.2 Section 3.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    /// E0: Input/action submitted to adapter. Does NOT prove UI or app change.
    E0DispatchAck,
    /// E1: Fresh UI observation matches expected postcondition.
    E1UiConfirmed,
    /// E2: Independent or durable application state confirms effect (e.g. post-stability or server/app state).
    E2EffectConfirmed,
    /// E3: Downstream external effect independently confirmed.
    E3ExternalConfirmed,
}

/// Honest Action Attempt terminal outcomes (Section 6.1 & 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    UiConfirmed,
    EffectConfirmed,
    ExternalEffectConfirmed,
    DispatchAcknowledged,
    RejectedNotFound,
    RejectedAmbiguous,
    RejectedStale,
    RejectedPrecondition,
    RejectedFocusMismatch,
    RejectedOccluded,
    NeedsConfirmation,
    NotDispatched,
    NotConfirmed,
    TimedOut,
    Unverified,
    OutcomeUnknown,
    Cancelled,
}

impl ActionStatus {
    pub fn is_confirmed(self) -> bool {
        matches!(
            self,
            Self::UiConfirmed | Self::EffectConfirmed | Self::ExternalEffectConfirmed
        )
    }

    pub fn is_rejected_before_dispatch(self) -> bool {
        matches!(
            self,
            Self::RejectedNotFound
                | Self::RejectedAmbiguous
                | Self::RejectedStale
                | Self::RejectedPrecondition
                | Self::RejectedFocusMismatch
                | Self::RejectedOccluded
                | Self::NeedsConfirmation
                | Self::NotDispatched
        )
    }

    /// Unix-semantic exit codes enabling safe bash `&&` chaining:
    /// 0 = confirmed / acked, 2 = pre-dispatch rejection, 3 = needs human confirmation,
    /// 4 = post-dispatch failure / timeout / cancelled, 5 = outcome unknown (inspect before retry).
    pub fn exit_code(self) -> i32 {
        match self {
            Self::UiConfirmed
            | Self::EffectConfirmed
            | Self::ExternalEffectConfirmed
            | Self::DispatchAcknowledged => 0,
            Self::RejectedNotFound
            | Self::RejectedAmbiguous
            | Self::RejectedStale
            | Self::RejectedPrecondition
            | Self::RejectedFocusMismatch
            | Self::RejectedOccluded => 2,
            Self::NeedsConfirmation => 3,
            Self::NotDispatched
            | Self::NotConfirmed
            | Self::TimedOut
            | Self::Unverified
            | Self::Cancelled => 4,
            Self::OutcomeUnknown => 5,
        }
    }
}

/// EDL-inspired structured recovery guidance returned by the cerebellum on rejections/failures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairHint {
    pub code: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRequest {
    #[serde(default = "Uuid::new_v4")]
    pub request_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on_sequence: Option<u64>,
    pub target: ActionTarget,
    pub action: UiAction,
    #[serde(default)]
    pub preconditions: Vec<Precondition>,
    #[serde(default)]
    pub postconditions: Vec<Postcondition>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub prefer_physical: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalToken>,
}

fn default_timeout_ms() -> u64 {
    5000
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PostconditionVerdict {
    pub satisfied: bool,
    pub contradicted: bool,
    pub detail: String,
    pub evidence_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub request_id: Uuid,
    pub status: ActionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_level: Option<EvidenceLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_ref: Option<NodeRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor: Option<ExecutorKind>,
    pub idempotency: IdempotencyClass,
    pub risk_tier: RiskTier,
    pub from_sequence: u64,
    pub to_sequence: u64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub postcondition_verdicts: Vec<PostconditionVerdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<UiDiff>,
    pub diagnostic: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ambiguous_candidates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_hints: Vec<RepairHint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation_challenge: Option<String>,
    pub deduplicated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitRequest {
    pub condition: Postcondition,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitStatus {
    Satisfied,
    TimedOut,
    ProviderDisconnected,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitResult {
    pub status: WaitStatus,
    pub sequence: u64,
    pub elapsed_ms: u64,
    pub detail: String,
}
