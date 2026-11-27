pub mod atspi;
pub mod chrome;
pub mod vision;
pub mod x11;

use autobot_protocol::action::ExecutorKind;

#[derive(Debug, Clone)]
pub enum DispatchOutcome {
    Acknowledged {
        executor: ExecutorKind,
        detail: String,
    },
    NotDispatched {
        reason: String,
    },
    RejectedStale {
        reason: String,
    },
    RejectedOccluded {
        reason: String,
    },
    RejectedFocusMismatch {
        reason: String,
    },
    OutcomeUnknown {
        reason: String,
    },
}
