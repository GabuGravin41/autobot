use crate::action::UiAction;
use crate::ir::UiNode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    Safe,
    Caution,
    Danger,
    Irreversible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PolicyMode {
    Strict,
    #[default]
    Balanced,
    Trusted,
}

/// Approval token issued through an out-of-band human confirmation flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalToken {
    pub token: String,
    pub challenge_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub tier: RiskTier,
    pub allowed: bool,
    pub requires_confirmation: bool,
    pub reason: String,
}

const IRREVERSIBLE_KEYWORDS: &[&str] = &[
    "delete",
    "remove account",
    "permanently",
    "pay now",
    "purchase",
    "place order",
    "transfer funds",
    "wire",
    "publish",
    "send email",
    "send message",
    "destroy",
    "wipe",
];

const DANGER_KEYWORDS: &[&str] = &["revoke", "reset password", "change permissions", "uninstall"];

/// Classify action risk conservatively. `IRREVERSIBLE` is hard-gated in EVERY policy mode.
pub fn classify_action_risk(node: &UiNode, action: &UiAction, mode: PolicyMode) -> PolicyDecision {
    let label = node
        .name
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();

    let tier = match action {
        UiAction::Focus | UiAction::ScrollIntoView | UiAction::ScrollBy { .. } => RiskTier::Safe,
        UiAction::SetChecked { .. } | UiAction::SelectOption { .. } => {
            if node.sensitive {
                RiskTier::Danger
            } else {
                RiskTier::Caution
            }
        }
        UiAction::SetValue { sensitive, .. } | UiAction::TypeText { sensitive, .. } => {
            if *sensitive || node.sensitive {
                RiskTier::Danger
            } else {
                RiskTier::Caution
            }
        }
        UiAction::Activate | UiAction::PressKey { .. } => {
            if IRREVERSIBLE_KEYWORDS.iter().any(|k| label.contains(k)) {
                RiskTier::Irreversible
            } else if DANGER_KEYWORDS.iter().any(|k| label.contains(k)) || node.sensitive {
                RiskTier::Danger
            } else {
                RiskTier::Caution
            }
        }
    };

    let requires_confirmation = match tier {
        RiskTier::Irreversible => true, // Hard-gated in ALL modes!
        RiskTier::Danger => !matches!(mode, PolicyMode::Trusted),
        RiskTier::Caution => matches!(mode, PolicyMode::Strict),
        RiskTier::Safe => false,
    };

    let reason = if requires_confirmation {
        format!(
            "Action '{}' on '{}' classified as {:?} requires human confirmation in {:?} mode",
            action.name(),
            node.name.as_deref().unwrap_or("<unnamed>"),
            tier,
            mode
        )
    } else {
        format!("Action '{}' permitted ({:?} in {:?} mode)", action.name(), tier, mode)
    };

    PolicyDecision {
        tier,
        allowed: !requires_confirmation,
        requires_confirmation,
        reason,
    }
}
