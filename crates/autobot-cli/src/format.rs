use autobot_protocol::action::ActionResult;
use autobot_protocol::diff::UiDiff;
use autobot_protocol::ir::{PropertyStatus, TriState, UiNode, UiSnapshot};
use autobot_protocol::rpc::{
    FindResult, InsertTextResult, MetricsSummary, UiStatus, WindowsResult,
};
use std::collections::BTreeMap;

pub fn format_status(s: &UiStatus) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "AUTOBOT STATUS | protocol={} | session={} | seq={}\n",
        s.protocol_version, s.session_id, s.sequence
    ));
    out.push_str(&format!(
        "POLICY: {:?} | EMERGENCY_STOP: {} | SURFACES: {} | NODES: {}\n",
        s.policy_mode, s.emergency_stopped, s.active_surfaces, s.tracked_nodes
    ));
    if let Some(port) = s.chrome_ws_port {
        out.push_str(&format!("CHROME_WS_BRIDGE: ws://127.0.0.1:{port}\n"));
    }
    out.push_str(&format!("ACCESSIBILITY: {}\n", s.accessibility_mode_note));
    out.push_str("PROVIDERS:\n");
    for p in &s.providers {
        out.push_str(&format!(
            "  - {:10} connected={:<5} stale={:<5} {}\n",
            p.provider.to_string(),
            p.connected,
            p.stale,
            p.detail.as_deref().unwrap_or("")
        ));
    }
    out
}

pub fn format_windows(w: &WindowsResult) -> String {
    let mut out = format!("WINDOWS (seq={}):\n", w.sequence);
    for s in &w.windows {
        let mut flags = Vec::new();
        if s.is_active_window.is_true() {
            flags.push("active");
        }
        if s.has_keyboard_focus.is_true() {
            flags.push("kbd_focus");
        }
        if s.stale {
            flags.push("STALE");
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        };
        let url_str = s
            .url
            .as_deref()
            .map(|u| format!(" ({u})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  [{}] ({}) {} — \"{}\"{}{}\n",
            s.id, s.provider, s.app_name, s.title, url_str, flag_str
        ));
    }
    out
}

pub fn format_snapshot(snap: &UiSnapshot) -> String {
    let mut out = format!(
        "SNAPSHOT: seq={} | session={} | surfaces={} | nodes={}\n",
        snap.sequence,
        snap.session_id,
        snap.surfaces.len(),
        snap.nodes.len()
    );
    for warn in &snap.warnings {
        out.push_str(&format!("WARNING: {warn}\n"));
    }
    for s in &snap.surfaces {
        out.push_str(&format!(
            "SURFACE: {} ({}) \"{}\" epoch={} active={:?} kbd_focus={:?}\n",
            s.id, s.provider, s.title, s.epoch, s.is_active_window, s.has_keyboard_focus
        ));
        if let Some(ref url) = s.url {
            out.push_str(&format!("  URL: {url}\n"));
        }
        // Surface any active modal prominently at the top so the LLM sees it immediately!
        for modal in snap.nodes.iter().filter(|n| {
            n.surface_id == s.id
                && n.state.visible.is_true()
                && (n.state.modal.is_true()
                    || matches!(
                        n.role,
                        autobot_protocol::ir::UiRole::Dialog | autobot_protocol::ir::UiRole::Alert
                    ))
        }) {
            out.push_str(&format!(
                "  ACTIVE_MODAL: [{}] {} \"{}\"\n",
                modal.r#ref.to_token(),
                modal.role.as_str(),
                modal.name.as_deref().unwrap_or("")
            ));
        }
        let mut by_landmark: BTreeMap<String, Vec<&UiNode>> = BTreeMap::new();
        for n in snap.nodes.iter().filter(|n| n.surface_id == s.id) {
            let group = n
                .landmark
                .clone()
                .unwrap_or_else(|| "General".to_string());
            by_landmark.entry(group).or_default().push(n);
        }
        for (landmark, group_nodes) in by_landmark {
            out.push_str(&format!("  REGION: {landmark}\n"));
            for n in group_nodes {
                out.push_str(&format!("    {}\n", format_node_line(n)));
            }
        }
    }
    out
}

pub fn format_find(res: &FindResult) -> String {
    let mut out = format!(
        "FIND (seq={}, matches={}, truncated={}):\n",
        res.snapshot_sequence,
        res.matches.len(),
        res.truncated
    );
    for n in &res.matches {
        out.push_str(&format!("  {}\n", format_node_line(n)));
    }
    for hint in &res.repair_hints {
        out.push_str(&format!("  HINT: {hint}\n"));
    }
    out
}

pub fn format_insert(res: &InsertTextResult) -> String {
    let mut out = format!(
        "INSERT: ok={} | strategy={} | verified={} ({}) | attempts={} | total={}ms (focus={}ms dispatch={}ms settle={}ms verify={}ms)\n",
        res.ok,
        res.strategy_used,
        res.verified,
        res.verification_method,
        res.attempts,
        res.timings.total_ms,
        res.timings.focus_ms,
        res.timings.dispatch_ms,
        res.timings.settle_ms,
        res.timings.verify_ms,
    );
    if let Some(pct) = res.pixel_diff_pct {
        out.push_str(&format!("  CANVAS_DIFF: {pct:.2}% pixels changed\n"));
    }
    out.push_str(&format!("  DETAIL: {}\n", res.detail));
    for hint in &res.repair_hints {
        out.push_str(&format!("  HINT: {hint}\n"));
    }
    out
}

pub fn format_metrics(m: &MetricsSummary) -> String {
    let mut out = format!(
        "AUTOBOT TELEMETRY | calls={} | fallbacks={} | vision_captures={}\nLOG: {}\n",
        m.total_calls, m.total_fallbacks, m.total_vision_captures, m.telemetry_path
    );
    if m.methods.is_empty() {
        out.push_str("  (no calls recorded yet)\n");
        return out;
    }
    out.push_str("  METHOD         CALLS  FAIL  FALLBK  AVG_MS  MAX_MS  DISP_MS  SETTLE_MS  VERIFY_MS\n");
    for row in &m.methods {
        out.push_str(&format!(
            "  {:<14} {:>5}  {:>4}  {:>6}  {:>6.1}  {:>6}  {:>7.1}  {:>9.1}  {:>9.1}\n",
            row.method,
            row.calls,
            row.failures,
            row.fallbacks,
            row.avg_total_ms,
            row.max_total_ms,
            row.avg_dispatch_ms,
            row.avg_settle_ms,
            row.avg_verify_ms
        ));
    }
    out
}

pub fn format_node_line(n: &UiNode) -> String {
    let name_part = n
        .name
        .as_deref()
        .map(|s| format!(" \"{s}\""))
        .unwrap_or_default();
    let val_part = match n.value.status {
        PropertyStatus::Redacted => " val=[REDACTED]".to_string(),
        PropertyStatus::Observed => n
            .value
            .value
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(|v| format!(" val=\"{v}\""))
            .unwrap_or_default(),
        _ => String::new(),
    };
    let mut states = Vec::new();
    if n.state.enabled == TriState::False {
        states.push("disabled");
    }
    if n.state.visible == TriState::False {
        states.push("hidden");
    }
    if n.state.focused.is_true() {
        states.push("focused");
    }
    if n.state.checked.is_true() {
        states.push("checked");
    } else if n.state.checked == TriState::False {
        states.push("unchecked");
    }
    if n.state.occluded.is_true() {
        states.push("OCCLUDED");
    }
    if n.state.modal.is_true() {
        states.push("MODAL");
    }
    let state_part = if states.is_empty() {
        String::new()
    } else {
        format!(" ({})", states.join(", "))
    };
    let caps: Vec<String> = n
        .capabilities
        .iter()
        .map(|c| format!("{c:?}").to_ascii_lowercase())
        .collect();
    let cap_part = if caps.is_empty() {
        String::new()
    } else {
        format!(" [{}]", caps.join(","))
    };
    format!(
        "[{}] {}{}{}{}{}",
        n.r#ref.to_token(),
        n.role.as_str(),
        name_part,
        val_part,
        state_part,
        cap_part
    )
}

pub fn format_action_result(r: &ActionResult) -> String {
    let mut out = format!(
        "STATUS: {:?} | evidence={:?} | executor={:?} | seq {} -> {} ({}ms)\n",
        r.status, r.evidence_level, r.executor, r.from_sequence, r.to_sequence, r.duration_ms
    );
    if let Some(ref nr) = r.resolved_ref {
        out.push_str(&format!("TARGET: {}\n", nr.to_token()));
    }
    out.push_str(&format!("DIAGNOSTIC: {}\n", r.diagnostic));
    if !r.ambiguous_candidates.is_empty() {
        out.push_str("CANDIDATES:\n");
        for c in &r.ambiguous_candidates {
            out.push_str(&format!("  - {c}\n"));
        }
    }
    if let Some(ref chg) = r.confirmation_challenge {
        out.push_str(&format!("CONFIRMATION_CHALLENGE: {chg}\n"));
    }
    if !r.repair_hints.is_empty() {
        out.push_str("REPAIR_HINTS:\n");
        for h in &r.repair_hints {
            out.push_str(&format!("  ! [{}] {}\n", h.code, h.summary));
            if !h.related_refs.is_empty() {
                out.push_str(&format!("    related: {}\n", h.related_refs.join(", ")));
            }
            if let Some(ref cmd) = h.suggested_command {
                out.push_str(&format!("    next: `{cmd}`\n"));
            }
        }
    }
    for v in &r.postcondition_verdicts {
        out.push_str(&format!(
            "  POSTCONDITION: satisfied={} contradicted={} | {} (seq={})\n",
            v.satisfied, v.contradicted, v.detail, v.evidence_sequence
        ));
    }
    if let Some(ref diff) = r.diff {
        if !diff.changes.is_empty() || !diff.invalidated_refs.is_empty() {
            out.push_str(&format!(
                "DIFF: {} change(s), {} invalidated handle(s)\n",
                diff.changes.len(),
                diff.invalidated_refs.len()
            ));
        }
    }
    out
}

pub fn format_diff(d: &UiDiff) -> String {
    let mut out = format!(
        "DIFF: seq {} -> {} | changes={} | invalidated={} | truncated={}\n",
        d.from_sequence,
        d.to_sequence,
        d.changes.len(),
        d.invalidated_refs.len(),
        d.history_truncated
    );
    for c in &d.changes {
        let target = c
            .node_ref
            .as_ref()
            .map(|r| r.to_token())
            .or_else(|| c.surface_id.clone())
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "  #{} {:?} ({}) {} {:?}\n",
            c.sequence, c.kind, c.provider, target, c.changed_fields
        ));
    }
    out
}
