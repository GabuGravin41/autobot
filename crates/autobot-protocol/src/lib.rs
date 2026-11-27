pub mod action;
pub mod diff;
pub mod ir;
pub mod policy;
pub mod rpc;

pub const PROTOCOL_VERSION: &str = "autobot.v1";
pub const IR_SCHEMA_VERSION: &str = "autobot.ui.v1";
pub const DIFF_SCHEMA_VERSION: &str = "autobot.diff.v1";
pub const REDACTED_VALUE: &str = "[REDACTED]";
