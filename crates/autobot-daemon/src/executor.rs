use crate::ledger::{EvidenceLedger, HandleEntry, HandleValidationError};
use crate::providers::atspi::AtSpiProvider;
use crate::providers::chrome::ChromeBridge;
use crate::providers::x11::{parse_window_surface_id, X11Provider};
use crate::providers::DispatchOutcome;
use autobot_protocol::action::{
    ActionRequest, ActionResult, ActionStatus, ActionTarget, EvidenceLevel, Postcondition,
    PostconditionVerdict, Precondition, RepairHint, UiAction, WaitRequest, WaitResult, WaitStatus,
};
use autobot_protocol::ir::{NodeRef, ProviderKind, UiNode};
use autobot_protocol::policy::{classify_action_risk, PolicyMode, RiskTier};
use autobot_protocol::rpc::{FindRequest, StopResult};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex};
use uuid::Uuid;

const MAX_HISTORY: usize = 500;

pub struct ActionEngine {
    ledger: Arc<EvidenceLedger>,
    chrome: Arc<ChromeBridge>,
    x11: Option<Arc<StdMutex<X11Provider>>>,
    atspi: Option<Arc<AtSpiProvider>>,
    policy_mode: PolicyMode,
    emergency_stopped: AtomicBool,
    stop_tx: broadcast::Sender<()>,
    request_cache: Mutex<HashMap<Uuid, ActionResult>>,
    pending_challenges: Mutex<HashMap<String, String>>, // challenge_id -> expected approval token
    history: Mutex<VecDeque<ActionResult>>,
}

impl ActionEngine {
    pub fn new(
        ledger: Arc<EvidenceLedger>,
        chrome: Arc<ChromeBridge>,
        x11: Option<Arc<StdMutex<X11Provider>>>,
        atspi: Option<Arc<AtSpiProvider>>,
        policy_mode: PolicyMode,
    ) -> Arc<Self> {
        let (stop_tx, _) = broadcast::channel(32);
        Arc::new(Self {
            ledger,
            chrome,
            x11,
            atspi,
            policy_mode,
            emergency_stopped: AtomicBool::new(false),
            stop_tx,
            request_cache: Mutex::new(HashMap::new()),
            pending_challenges: Mutex::new(HashMap::new()),
            history: Mutex::new(VecDeque::with_capacity(64)),
        })
    }

    pub fn policy_mode(&self) -> PolicyMode {
        self.policy_mode
    }

    pub fn is_stopped(&self) -> bool {
        self.emergency_stopped.load(Ordering::SeqCst)
    }

    pub fn emergency_stop(&self) -> StopResult {
        self.emergency_stopped.store(true, Ordering::SeqCst);
        let cancelled = self.stop_tx.send(()).unwrap_or(0);
        StopResult {
            stopped: true,
            sequence: self.ledger.sequence(),
            cancelled_waits: cancelled,
            marked_uncertain: 0,
        }
    }

    pub fn resume(&self) {
        self.emergency_stopped.store(false, Ordering::SeqCst);
    }

    /// Out-of-band human approval registration (used by CLI/tests; LLM cannot self-mint).
    pub async fn approve_challenge(&self, challenge_id: &str) -> Option<String> {
        self.pending_challenges.lock().await.get(challenge_id).cloned()
    }

    pub async fn history(&self, limit: usize) -> Vec<ActionResult> {
        let g = self.history.lock().await;
        g.iter().rev().take(limit).cloned().collect()
    }

    async fn record_result(&self, mut result: ActionResult) -> ActionResult {
        // Ensure sensitive payloads are never echoed in diagnostics/history
        self.request_cache
            .lock()
            .await
            .insert(result.request_id, result.clone());
        let mut h = self.history.lock().await;
        if h.len() >= MAX_HISTORY {
            h.pop_front();
        }
        h.push_back(result.clone());
        result.deduplicated = false;
        result
    }

    pub async fn execute(&self, req: ActionRequest) -> ActionResult {
        let t0 = Instant::now();
        let from_seq = self.ledger.sequence();

        // 0. At-most-once deduplication by request_id!
        if let Some(mut cached) = self.request_cache.lock().await.get(&req.request_id).cloned() {
            cached.deduplicated = true;
            return cached;
        }

        // 0b. Emergency stop gate
        if self.is_stopped() {
            return self
                .record_result(ActionResult {
                    request_id: req.request_id,
                    status: ActionStatus::Cancelled,
                    evidence_level: None,
                    resolved_ref: None,
                    executor: None,
                    idempotency: req.action.idempotency_class(),
                    risk_tier: RiskTier::Safe,
                    from_sequence: from_seq,
                    to_sequence: self.ledger.sequence(),
                    duration_ms: t0.elapsed().as_millis() as u64,
                    postcondition_verdicts: vec![],
                    diff: Some(self.ledger.diff(from_seq)),
                    diagnostic: "Daemon is in emergency-stop state (`ui stop`); action refused before dispatch.".to_string(),
                    ambiguous_candidates: vec![],
                    repair_hints: vec![RepairHint {
                        code: "EMERGENCY_STOPPED".to_string(),
                        summary: "Confirm it is safe to resume automation, then run `ui resume`.".to_string(),
                        suggested_command: Some("ui resume".to_string()),
                        related_refs: vec![],
                    }],
                    confirmation_challenge: None,
                    deduplicated: false,
                })
                .await;
        }

        // 1. RESOLVING TARGET
        let (node, handle): (UiNode, HandleEntry) = match &req.target {
            ActionTarget::Ref(nr) => match self.ledger.validate_handle(nr) {
                Ok(pair) => pair,
                Err(HandleValidationError::Stale(msg)) => {
                    let hints = self.build_stale_hints(nr);
                    return self
                        .record_result(simple_rejection(
                            &req,
                            ActionStatus::RejectedStale,
                            RiskTier::Safe,
                            from_seq,
                            self.ledger.sequence(),
                            t0,
                            Some(self.ledger.diff(from_seq)),
                            msg,
                            vec![],
                            hints,
                            None,
                        ))
                        .await;
                }
                Err(HandleValidationError::NotFound(msg)) => {
                    let hints = vec![RepairHint {
                        code: "UNKNOWN_HANDLE".to_string(),
                        summary: "Handle not found in current session. Inspect the active surface to obtain fresh handles.".to_string(),
                        suggested_command: Some("ui inspect --active".to_string()),
                        related_refs: vec![],
                    }];
                    return self
                        .record_result(simple_rejection(
                            &req,
                            ActionStatus::RejectedNotFound,
                            RiskTier::Safe,
                            from_seq,
                            self.ledger.sequence(),
                            t0,
                            Some(self.ledger.diff(from_seq)),
                            format!("Unknown handle: {msg}"),
                            vec![],
                            hints,
                            None,
                        ))
                        .await;
                }
                Err(HandleValidationError::ProviderStale(p)) => {
                    let hints = vec![RepairHint {
                        code: "PROVIDER_STALE".to_string(),
                        summary: format!("Provider {p} disconnected or requires resync before acting."),
                        suggested_command: Some("ui status".to_string()),
                        related_refs: vec![],
                    }];
                    return self
                        .record_result(simple_rejection(
                            &req,
                            ActionStatus::RejectedPrecondition,
                            RiskTier::Safe,
                            from_seq,
                            self.ledger.sequence(),
                            t0,
                            Some(self.ledger.diff(from_seq)),
                            format!("Provider {p} partition is stale; resync required before acting"),
                            vec![],
                            hints,
                            None,
                        ))
                        .await;
                }
            },
            ActionTarget::Locator(loc) => {
                let found = self.ledger.find(&FindRequest {
                    locator: loc.clone(),
                    near_ref: None,
                    spatial_relation: None,
                    live_dom: false,
                });
                if found.matches.is_empty() {
                    let hints = vec![RepairHint {
                        code: "TARGET_NOT_FOUND".to_string(),
                        summary: "No live control matched this SemanticLocator. Run `ui inspect --active` or retry `ui find --fuzzy`.".to_string(),
                        suggested_command: Some("ui inspect --active".to_string()),
                        related_refs: vec![],
                    }];
                    return self
                        .record_result(simple_rejection(
                            &req,
                            ActionStatus::RejectedNotFound,
                            RiskTier::Safe,
                            from_seq,
                            self.ledger.sequence(),
                            t0,
                            Some(self.ledger.diff(from_seq)),
                            "Semantic locator matched 0 nodes".to_string(),
                            vec![],
                            hints,
                            None,
                        ))
                        .await;
                }
                if found.matches.len() > 1 {
                    let summaries: Vec<String> = found
                        .matches
                        .iter()
                        .map(|m| {
                            format!(
                                "[{}] {} \"{}\" (within: {})",
                                m.r#ref.to_token(),
                                m.role.as_str(),
                                m.name.as_deref().unwrap_or(""),
                                m.landmark.as_deref().unwrap_or(&m.surface_id)
                            )
                        })
                        .collect();
                    let hints = found
                        .matches
                        .iter()
                        .take(3)
                        .map(|m| {
                            let scope = m.landmark.as_deref().unwrap_or(&m.surface_id);
                            RepairHint {
                                code: "DISAMBIGUATE_TARGET".to_string(),
                                summary: format!(
                                    "Candidate in '{}' -> [{}]",
                                    scope,
                                    m.r#ref.to_token()
                                ),
                                suggested_command: Some(format!(
                                    "ui act {} --action {}",
                                    m.r#ref.to_token(),
                                    req.action.name()
                                )),
                                related_refs: vec![m.r#ref.to_token()],
                            }
                        })
                        .collect();
                    return self
                        .record_result(simple_rejection(
                            &req,
                            ActionStatus::RejectedAmbiguous,
                            RiskTier::Safe,
                            from_seq,
                            self.ledger.sequence(),
                            t0,
                            None,
                            format!(
                                "Semantic locator matched {} nodes; narrow with `--within` or pass an exact NodeRef",
                                found.matches.len()
                            ),
                            summaries,
                            hints,
                            None,
                        ))
                        .await;
                }
                let nr = found.matches[0].r#ref.clone();
                match self.ledger.validate_handle(&nr) {
                    Ok(pair) => pair,
                    Err(e) => {
                        let hints = self.build_stale_hints(&nr);
                        return self
                            .record_result(simple_rejection(
                                &req,
                                ActionStatus::RejectedStale,
                                RiskTier::Safe,
                                from_seq,
                                self.ledger.sequence(),
                                t0,
                                Some(self.ledger.diff(from_seq)),
                                format!("Resolved target invalidated concurrently: {e:?}"),
                                vec![],
                                hints,
                                None,
                            ))
                            .await;
                    }
                }
            }
        };

        // 2. POLICY & PRECONDITION VALIDATION
        let policy = classify_action_risk(&node, &req.action, self.policy_mode);
        if policy.requires_confirmation {
            let approved = if let Some(ref tok) = req.approval {
                let pending = self.pending_challenges.lock().await;
                pending
                    .get(&tok.challenge_id)
                    .map(|expected| expected == &tok.token)
                    .unwrap_or(false)
            } else {
                false
            };

            if !approved {
                let challenge_id = format!("chg_{}", &Uuid::new_v4().to_string()[..8]);
                let secret_token = format!("apr_{}", &Uuid::new_v4().to_string()[..12]);
                self.pending_challenges
                    .lock()
                    .await
                    .insert(challenge_id.clone(), secret_token);
                return self
                    .record_result(simple_rejection(
                        &req,
                        ActionStatus::NeedsConfirmation,
                        policy.tier,
                        from_seq,
                        self.ledger.sequence(),
                        t0,
                        None,
                        policy.reason,
                        vec![],
                        vec![RepairHint {
                            code: "HUMAN_APPROVAL_REQUIRED".to_string(),
                            summary: format!(
                                "Ask the human user to confirm {:?} action '{}' on '{}' (challenge={}).",
                                policy.tier,
                                req.action.name(),
                                node.name.as_deref().unwrap_or("<unnamed>"),
                                challenge_id
                            ),
                            suggested_command: None,
                            related_refs: vec![node.r#ref.to_token()],
                        }],
                        Some(challenge_id),
                    ))
                    .await;
            }
        }

        // Standard safety preconditions
        if node.state.visible.is_false() {
            return self
                .record_result(simple_rejection(
                    &req,
                    ActionStatus::RejectedPrecondition,
                    policy.tier,
                    from_seq,
                    self.ledger.sequence(),
                    t0,
                    None,
                    format!("Target {} is not visible", node.r#ref.to_token()),
                    vec![],
                    vec![RepairHint {
                        code: "TARGET_HIDDEN".to_string(),
                        summary: "Target is hidden; scroll or open the parent section/tab before acting.".to_string(),
                        suggested_command: Some(format!("ui act {} --action scroll_into_view", node.r#ref.to_token())),
                        related_refs: vec![node.r#ref.to_token()],
                    }],
                    None,
                ))
                .await;
        }
        if node.state.enabled.is_false() && !matches!(req.action, UiAction::ScrollIntoView) {
            return self
                .record_result(simple_rejection(
                    &req,
                    ActionStatus::RejectedPrecondition,
                    policy.tier,
                    from_seq,
                    self.ledger.sequence(),
                    t0,
                    None,
                    format!("Target {} is disabled", node.r#ref.to_token()),
                    vec![],
                    vec![RepairHint {
                        code: "TARGET_DISABLED".to_string(),
                        summary: "Target is currently disabled; wait for it to become enabled or satisfy prerequisite fields.".to_string(),
                        suggested_command: Some(format!("ui find --surface {} --enabled-only", handle.surface_id)),
                        related_refs: vec![node.r#ref.to_token()],
                    }],
                    None,
                ))
                .await;
        }
        if node.state.occluded.is_true() && !matches!(req.action, UiAction::ScrollIntoView) {
            let hints = self.build_occlusion_hints(&handle.surface_id, &node.r#ref);
            return self
                .record_result(simple_rejection(
                    &req,
                    ActionStatus::RejectedOccluded,
                    policy.tier,
                    from_seq,
                    self.ledger.sequence(),
                    t0,
                    Some(self.ledger.diff(from_seq)),
                    format!("Target {} is occluded (e.g. covered by modal/overlay)", node.r#ref.to_token()),
                    vec![],
                    hints,
                    None,
                ))
                .await;
        }

        // Explicit caller preconditions
        for pre in &req.preconditions {
            if let Some(fail_msg) = self.check_precondition(pre, &node, &handle) {
                let (status, hints) = if matches!(pre, Precondition::TargetFocused) {
                    (
                        ActionStatus::RejectedFocusMismatch,
                        self.build_focus_hints(&handle.surface_id, &node.r#ref),
                    )
                } else if matches!(pre, Precondition::TargetNotOccluded) {
                    (
                        ActionStatus::RejectedOccluded,
                        self.build_occlusion_hints(&handle.surface_id, &node.r#ref),
                    )
                } else {
                    (ActionStatus::RejectedPrecondition, vec![])
                };
                return self
                    .record_result(simple_rejection(
                        &req,
                        status,
                        policy.tier,
                        from_seq,
                        self.ledger.sequence(),
                        t0,
                        Some(self.ledger.diff(from_seq)),
                        fail_msg,
                        vec![],
                        hints,
                        None,
                    ))
                    .await;
            }
        }

        // Focus safety gate for TypeText: target MUST report focused=True (never Unknown/False!)
        if matches!(req.action, UiAction::TypeText { .. }) && !node.state.focused.is_true() {
            let hints = self.build_focus_hints(&handle.surface_id, &node.r#ref);
            return self
                .record_result(simple_rejection(
                    &req,
                    ActionStatus::RejectedFocusMismatch,
                    policy.tier,
                    from_seq,
                    self.ledger.sequence(),
                    t0,
                    Some(self.ledger.diff(from_seq)),
                    format!(
                        "Refusing TypeText: target {} does not have verified focus (state={:?})",
                        node.r#ref.to_token(),
                        node.state.focused
                    ),
                    vec![],
                    hints,
                    None,
                ))
                .await;
        }

        // Opaque canvas honesty check: never pretend a canvas has semantic action capabilities
        if matches!(node.role, autobot_protocol::ir::UiRole::Canvas)
            && node.capabilities.is_empty()
            && !req.prefer_physical
        {
            return self
                .record_result(simple_rejection(
                    &req,
                    ActionStatus::NotDispatched,
                    policy.tier,
                    from_seq,
                    self.ledger.sequence(),
                    t0,
                    None,
                    "Target is an opaque <canvas> with no semantic capabilities; use `ui view` for visual evidence or an application-specific adapter.".to_string(),
                    vec![],
                    vec![RepairHint {
                        code: "OPAQUE_CANVAS".to_string(),
                        summary: "Capture an on-demand annotated screenshot crop via `ui view` to inspect visual contents.".to_string(),
                        suggested_command: Some(format!("ui view --surface {} --annotate", handle.surface_id)),
                        related_refs: vec![node.r#ref.to_token()],
                    }],
                    None,
                ))
                .await;
        }

        // 3 & 4. SELECT EXECUTOR & DISPATCH ONCE
        let dispatch_outcome = match handle.provider {
            ProviderKind::ChromeDom => {
                self.chrome
                    .dispatch_action(req.request_id, &handle, &req.action, req.timeout_ms)
                    .await
            }
            ProviderKind::AtSpi => {
                if req.prefer_physical {
                    if let (Some(ref x11), Some(rect)) = (&self.x11, node.geometry) {
                        let guard = x11.lock().unwrap();
                        guard.physical_click(None, rect)
                    } else {
                        DispatchOutcome::NotDispatched {
                            reason: "Physical X11 fallback unavailable or missing geometry".to_string(),
                        }
                    }
                } else if let Some(ref atspi) = self.atspi {
                    let out = atspi.dispatch_action(&handle, &req.action).await;
                    // Refresh AT-SPI tree after dispatch so postconditions see fresh evidence
                    if matches!(out, DispatchOutcome::Acknowledged { .. }) {
                        let _ = atspi.refresh_into_ledger(&self.ledger).await;
                    }
                    out
                } else {
                    DispatchOutcome::NotDispatched {
                        reason: "AT-SPI2 provider is not connected".to_string(),
                    }
                }
            }
            ProviderKind::X11 => {
                if let (Some(ref x11), Some(rect)) = (&self.x11, node.geometry) {
                    let xid = parse_window_surface_id(&handle.surface_id);
                    let guard = x11.lock().unwrap();
                    guard.physical_click(xid, rect)
                } else {
                    DispatchOutcome::NotDispatched {
                        reason: "X11 provider or target geometry unavailable".to_string(),
                    }
                }
            }
            other => DispatchOutcome::NotDispatched {
                reason: format!("No executor implemented for provider {other}"),
            },
        };

        let (executor_used, dispatch_detail) = match dispatch_outcome {
            DispatchOutcome::Acknowledged { executor, detail } => (executor, detail),
            DispatchOutcome::RejectedStale { reason } => {
                self.ledger.invalidate_handle(&node.r#ref);
                let hints = self.build_stale_hints(&node.r#ref);
                return self
                    .record_result(simple_rejection(
                        &req,
                        ActionStatus::RejectedStale,
                        policy.tier,
                        from_seq,
                        self.ledger.sequence(),
                        t0,
                        Some(self.ledger.diff(from_seq)),
                        reason,
                        vec![],
                        hints,
                        None,
                    ))
                    .await;
            }
            DispatchOutcome::RejectedOccluded { reason } => {
                let hints = self.build_occlusion_hints(&handle.surface_id, &node.r#ref);
                return self
                    .record_result(simple_rejection(
                        &req,
                        ActionStatus::RejectedOccluded,
                        policy.tier,
                        from_seq,
                        self.ledger.sequence(),
                        t0,
                        Some(self.ledger.diff(from_seq)),
                        reason,
                        vec![],
                        hints,
                        None,
                    ))
                    .await;
            }
            DispatchOutcome::RejectedFocusMismatch { reason } => {
                let hints = self.build_focus_hints(&handle.surface_id, &node.r#ref);
                return self
                    .record_result(simple_rejection(
                        &req,
                        ActionStatus::RejectedFocusMismatch,
                        policy.tier,
                        from_seq,
                        self.ledger.sequence(),
                        t0,
                        Some(self.ledger.diff(from_seq)),
                        reason,
                        vec![],
                        hints,
                        None,
                    ))
                    .await;
            }
            DispatchOutcome::NotDispatched { reason } => {
                return self
                    .record_result(simple_rejection(
                        &req,
                        ActionStatus::NotDispatched,
                        policy.tier,
                        from_seq,
                        self.ledger.sequence(),
                        t0,
                        Some(self.ledger.diff(from_seq)),
                        reason,
                        vec![],
                        vec![],
                        None,
                    ))
                    .await;
            }
            DispatchOutcome::OutcomeUnknown { reason } => {
                return self
                    .record_result(ActionResult {
                        request_id: req.request_id,
                        status: ActionStatus::OutcomeUnknown,
                        evidence_level: None,
                        resolved_ref: Some(node.r#ref.clone()),
                        executor: None,
                        idempotency: req.action.idempotency_class(),
                        risk_tier: policy.tier,
                        from_sequence: from_seq,
                        to_sequence: self.ledger.sequence(),
                        duration_ms: t0.elapsed().as_millis() as u64,
                        postcondition_verdicts: vec![],
                        diff: Some(self.ledger.diff(from_seq)),
                        diagnostic: format!("OUTCOME_UNKNOWN (do NOT blind retry; inspect first): {reason}"),
                        ambiguous_candidates: vec![],
                        repair_hints: vec![RepairHint {
                            code: "DO_NOT_BLIND_RETRY".to_string(),
                            summary: "Transport dropped across dispatch boundary. Inspect current state to verify whether the action took effect before taking any new action.".to_string(),
                            suggested_command: Some(format!("ui inspect --surface {}", handle.surface_id)),
                            related_refs: vec![node.r#ref.to_token()],
                        }],
                        confirmation_challenge: None,
                        deduplicated: false,
                    })
                    .await;
            }
        };

        // 5 & 6. WAIT FOR EVIDENCE & EVALUATE POSTCONDITIONS
        // If no postconditions were supplied, NEVER fabricate UI_CONFIRMED — report honest E0!
        if req.postconditions.is_empty() {
            return self
                .record_result(ActionResult {
                    request_id: req.request_id,
                    status: ActionStatus::DispatchAcknowledged,
                    evidence_level: Some(EvidenceLevel::E0DispatchAck),
                    resolved_ref: Some(node.r#ref.clone()),
                    executor: Some(executor_used),
                    idempotency: req.action.idempotency_class(),
                    risk_tier: policy.tier,
                    from_sequence: from_seq,
                    to_sequence: self.ledger.sequence(),
                    duration_ms: t0.elapsed().as_millis() as u64,
                    postcondition_verdicts: vec![],
                    diff: Some(self.ledger.diff(from_seq)),
                    diagnostic: format!("E0 dispatch acknowledged ({dispatch_detail}); no postconditions declared"),
                    ambiguous_candidates: vec![],
                    repair_hints: vec![],
                    confirmation_challenge: None,
                    deduplicated: false,
                })
                .await;
        }

        let deadline = Instant::now() + Duration::from_millis(req.timeout_ms);
        let has_stable_check = req
            .postconditions
            .iter()
            .any(|p| matches!(p, Postcondition::StableFor { .. }));

        let (final_status, final_level, verdicts, diag) = self
            .evaluate_postconditions_until(
                &node.r#ref,
                &handle.surface_id,
                &req.postconditions,
                deadline,
                has_stable_check,
                handle.provider,
            )
            .await;

        let repair_hints = if matches!(final_status, ActionStatus::NotConfirmed | ActionStatus::TimedOut) {
            let banners = self.ledger.find_status_messages(&handle.surface_id);
            let mut h = Vec::new();
            if !banners.is_empty() {
                h.push(RepairHint {
                    code: "OBSERVED_APP_STATUS".to_string(),
                    summary: format!("Current status/alert banners on '{}': {}", handle.surface_id, banners.join(" | ")),
                    suggested_command: Some(format!("ui inspect --surface {}", handle.surface_id)),
                    related_refs: vec![node.r#ref.to_token()],
                });
            } else {
                h.push(RepairHint {
                    code: "INSPECT_POST_STATE".to_string(),
                    summary: "Postcondition was not confirmed. Inspect current surface or diff before retrying.".to_string(),
                    suggested_command: Some(format!("ui diff --since {}", from_seq)),
                    related_refs: vec![node.r#ref.to_token()],
                });
            }
            h
        } else {
            vec![]
        };

        self.record_result(ActionResult {
            request_id: req.request_id,
            status: final_status,
            evidence_level: final_level,
            resolved_ref: Some(node.r#ref.clone()),
            executor: Some(executor_used),
            idempotency: req.action.idempotency_class(),
            risk_tier: policy.tier,
            from_sequence: from_seq,
            to_sequence: self.ledger.sequence(),
            duration_ms: t0.elapsed().as_millis() as u64,
            postcondition_verdicts: verdicts,
            diff: Some(self.ledger.diff(from_seq)),
            diagnostic: diag,
            ambiguous_candidates: vec![],
            repair_hints,
            confirmation_challenge: None,
            deduplicated: false,
        })
        .await
    }

    pub async fn wait_for(&self, req: WaitRequest) -> WaitResult {
        let t0 = Instant::now();
        let deadline = t0 + Duration::from_millis(req.timeout_ms);
        let mut seq_rx = self.ledger.subscribe();
        let mut stop_rx = self.stop_tx.subscribe();
        let dummy_ref = NodeRef::new("none", 0, 0);

        loop {
            if self.is_stopped() {
                return WaitResult {
                    status: WaitStatus::Cancelled,
                    sequence: self.ledger.sequence(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    detail: "Wait cancelled by emergency stop".to_string(),
                };
            }

            let verdict = self.eval_single_postcondition(&dummy_ref, None, &req.condition);
            if verdict.satisfied {
                return WaitResult {
                    status: WaitStatus::Satisfied,
                    sequence: verdict.evidence_sequence,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    detail: verdict.detail,
                };
            }

            let now = Instant::now();
            if now >= deadline {
                return WaitResult {
                    status: WaitStatus::TimedOut,
                    sequence: self.ledger.sequence(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    detail: format!("Condition not satisfied before {}ms deadline", req.timeout_ms),
                };
            }

            let remaining = deadline - now;
            let poll_cap = remaining.min(Duration::from_millis(200));
            tokio::select! {
                _ = seq_rx.recv() => {},
                _ = stop_rx.recv() => {
                    return WaitResult {
                        status: WaitStatus::Cancelled,
                        sequence: self.ledger.sequence(),
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                        detail: "Wait cancelled by emergency stop".to_string(),
                    };
                }
                _ = tokio::time::sleep(poll_cap) => {
                    if let Some(ref atspi) = self.atspi {
                        let _ = atspi.refresh_into_ledger(&self.ledger).await;
                    }
                }
            }
        }
    }

    async fn evaluate_postconditions_until(
        &self,
        default_ref: &NodeRef,
        default_surface_id: &str,
        postconditions: &[Postcondition],
        deadline: Instant,
        has_stable_check: bool,
        provider: ProviderKind,
    ) -> (
        ActionStatus,
        Option<EvidenceLevel>,
        Vec<PostconditionVerdict>,
        String,
    ) {
        let mut seq_rx = self.ledger.subscribe();
        let mut stop_rx = self.stop_tx.subscribe();
        // Track when each StableFor condition first became satisfied
        let mut stable_since: HashMap<usize, Instant> = HashMap::new();

        loop {
            if self.is_stopped() {
                return (
                    ActionStatus::Cancelled,
                    None,
                    vec![],
                    "Postcondition wait cancelled by emergency stop".to_string(),
                );
            }

            let mut verdicts = Vec::with_capacity(postconditions.len());
            let mut all_satisfied = true;
            let mut any_reverted = false;
            let mut revert_detail = String::new();

            for (idx, cond) in postconditions.iter().enumerate() {
                match cond {
                    Postcondition::StableFor { inner, stable_ms } => {
                        let inner_v = self.eval_single_postcondition(
                            default_ref,
                            Some(default_surface_id),
                            inner,
                        );
                        if inner_v.satisfied {
                            let started = *stable_since.entry(idx).or_insert_with(Instant::now);
                            if started.elapsed() >= Duration::from_millis(*stable_ms) {
                                verdicts.push(PostconditionVerdict {
                                    satisfied: true,
                                    contradicted: false,
                                    detail: format!(
                                        "{} (remained stable for {}ms)",
                                        inner_v.detail, stable_ms
                                    ),
                                    evidence_sequence: inner_v.evidence_sequence,
                                });
                            } else {
                                all_satisfied = false;
                                verdicts.push(PostconditionVerdict {
                                    satisfied: false,
                                    contradicted: false,
                                    detail: format!(
                                        "{} (holding stability window: {}ms/{}ms)",
                                        inner_v.detail,
                                        started.elapsed().as_millis(),
                                        stable_ms
                                    ),
                                    evidence_sequence: inner_v.evidence_sequence,
                                });
                            }
                        } else if stable_since.contains_key(&idx) {
                            // REVERT DETECTED! Optimistic UI flipped true and then reverted!
                            any_reverted = true;
                            revert_detail = format!(
                                "Optimistic UI revert detected during {}ms stability window: {}",
                                stable_ms, inner_v.detail
                            );
                            verdicts.push(PostconditionVerdict {
                                satisfied: false,
                                contradicted: true,
                                detail: revert_detail.clone(),
                                evidence_sequence: inner_v.evidence_sequence,
                            });
                            all_satisfied = false;
                        } else {
                            all_satisfied = false;
                            verdicts.push(inner_v);
                        }
                    }
                    normal => {
                        let v = self.eval_single_postcondition(
                            default_ref,
                            Some(default_surface_id),
                            normal,
                        );
                        if !v.satisfied {
                            all_satisfied = false;
                        }
                        verdicts.push(v);
                    }
                }
            }

            if any_reverted {
                return (
                    ActionStatus::NotConfirmed,
                    None,
                    verdicts,
                    revert_detail,
                );
            }

            if all_satisfied {
                if has_stable_check {
                    return (
                        ActionStatus::EffectConfirmed,
                        Some(EvidenceLevel::E2EffectConfirmed),
                        verdicts,
                        "Postconditions satisfied and confirmed stable (E2)".to_string(),
                    );
                } else {
                    return (
                        ActionStatus::UiConfirmed,
                        Some(EvidenceLevel::E1UiConfirmed),
                        verdicts,
                        "Postconditions confirmed by fresh UI observation (E1)".to_string(),
                    );
                }
            }

            let now = Instant::now();
            if now >= deadline {
                return (
                    ActionStatus::TimedOut,
                    Some(EvidenceLevel::E0DispatchAck),
                    verdicts,
                    "Action dispatched (E0) but postconditions were not satisfied before timeout".to_string(),
                );
            }

            let wait_slice = (deadline - now).min(Duration::from_millis(80));
            tokio::select! {
                _ = seq_rx.recv() => {},
                _ = stop_rx.recv() => {
                    return (
                        ActionStatus::Cancelled,
                        None,
                        verdicts,
                        "Cancelled during postcondition verification".to_string(),
                    );
                }
                _ = tokio::time::sleep(wait_slice) => {
                    if provider == ProviderKind::AtSpi {
                        if let Some(ref atspi) = self.atspi {
                            let _ = atspi.refresh_into_ledger(&self.ledger).await;
                        }
                    }
                }
            }
        }
    }

    fn eval_single_postcondition(
        &self,
        default_ref: &NodeRef,
        default_surface_id: Option<&str>,
        cond: &Postcondition,
    ) -> PostconditionVerdict {
        let seq = self.ledger.sequence();
        match cond {
            Postcondition::PropertyEquals {
                target,
                property,
                value,
            } => {
                let node = match target {
                    Some(ActionTarget::Ref(nr)) => self.ledger.validate_handle(nr).ok().map(|(n, _)| n),
                    Some(ActionTarget::Locator(loc)) => {
                        let f = self.ledger.find(&FindRequest {
                            locator: loc.clone(),
                            near_ref: None,
                            spatial_relation: None,
                            live_dom: false,
                        });
                        if f.matches.len() == 1 {
                            Some(f.matches[0].clone())
                        } else {
                            None
                        }
                    }
                    None => self.ledger.validate_handle(default_ref).ok().map(|(n, _)| n),
                };

                let Some(n) = node else {
                    return PostconditionVerdict {
                        satisfied: false,
                        contradicted: false,
                        detail: "target node not currently observable".to_string(),
                        evidence_sequence: seq,
                    };
                };

                let actual: serde_json::Value = match property.as_str() {
                    "checked" => match n.state.checked {
                        autobot_protocol::ir::TriState::True => serde_json::json!(true),
                        autobot_protocol::ir::TriState::False => serde_json::json!(false),
                        autobot_protocol::ir::TriState::Unknown => serde_json::Value::Null,
                    },
                    "enabled" => match n.state.enabled {
                        autobot_protocol::ir::TriState::True => serde_json::json!(true),
                        autobot_protocol::ir::TriState::False => serde_json::json!(false),
                        autobot_protocol::ir::TriState::Unknown => serde_json::Value::Null,
                    },
                    "visible" => match n.state.visible {
                        autobot_protocol::ir::TriState::True => serde_json::json!(true),
                        autobot_protocol::ir::TriState::False => serde_json::json!(false),
                        autobot_protocol::ir::TriState::Unknown => serde_json::Value::Null,
                    },
                    "focused" => match n.state.focused {
                        autobot_protocol::ir::TriState::True => serde_json::json!(true),
                        autobot_protocol::ir::TriState::False => serde_json::json!(false),
                        autobot_protocol::ir::TriState::Unknown => serde_json::Value::Null,
                    },
                    "value" => serde_json::json!(n.value.value),
                    "name" => serde_json::json!(n.name),
                    _ => serde_json::Value::Null,
                };

                let matched = &actual == value;
                PostconditionVerdict {
                    satisfied: matched,
                    contradicted: !matched && !actual.is_null(),
                    detail: format!("property '{property}' expected={value}, observed={actual}"),
                    evidence_sequence: seq,
                }
            }
            Postcondition::NodeExists { locator } => {
                let found = self.ledger.find(&FindRequest {
                    locator: locator.clone(),
                    near_ref: None,
                    spatial_relation: None,
                    live_dom: false,
                });
                let ok = !found.matches.is_empty();
                PostconditionVerdict {
                    satisfied: ok,
                    contradicted: false,
                    detail: format!("node_exists matched {} node(s)", found.matches.len()),
                    evidence_sequence: seq,
                }
            }
            Postcondition::NodeGone { target } => {
                let still_there = match target {
                    ActionTarget::Ref(nr) => self.ledger.validate_handle(nr).is_ok(),
                    ActionTarget::Locator(loc) => {
                        !self
                            .ledger
                            .find(&FindRequest {
                                locator: loc.clone(),
                                near_ref: None,
                                spatial_relation: None,
                                live_dom: false,
                            })
                            .matches
                            .is_empty()
                    }
                };
                PostconditionVerdict {
                    satisfied: !still_there,
                    contradicted: still_there,
                    detail: if still_there {
                        "target still exists".to_string()
                    } else {
                        "target no longer present".to_string()
                    },
                    evidence_sequence: seq,
                }
            }
            Postcondition::TextContains { locator, substring } => {
                let mut scoped = locator.clone();
                if scoped.surface_id.is_none() {
                    scoped.surface_id = default_surface_id.map(|s| s.to_string());
                }
                if scoped.max_results < 500 {
                    scoped.max_results = 500;
                }
                let found = self.ledger.find(&FindRequest {
                    locator: scoped,
                    near_ref: None,
                    spatial_relation: None,
                    live_dom: false,
                });
                let mut observed = String::new();
                let mut ok = false;
                for m in &found.matches {
                    let hay = format!(
                        "{} {}",
                        m.name.as_deref().unwrap_or(""),
                        m.value.value.as_deref().unwrap_or("")
                    );
                    if hay.contains(substring.as_str()) {
                        ok = true;
                        observed = hay.trim().to_string();
                        break;
                    }
                    if observed.is_empty() && !hay.trim().is_empty() {
                        observed = hay.trim().to_string();
                    }
                }
                PostconditionVerdict {
                    satisfied: ok,
                    contradicted: !ok && !observed.is_empty(),
                    detail: format!("text_contains expected '{substring}', observed '{observed}'"),
                    evidence_sequence: seq,
                }
            }
            Postcondition::UrlContains {
                surface_id,
                substring,
            } => {
                let url = self
                    .ledger
                    .get_surface(surface_id)
                    .and_then(|s| s.url)
                    .unwrap_or_default();
                let ok = url.contains(substring.as_str());
                PostconditionVerdict {
                    satisfied: ok,
                    contradicted: !ok && !url.is_empty(),
                    detail: format!("url_contains expected '{substring}', observed '{url}'"),
                    evidence_sequence: seq,
                }
            }
            Postcondition::FocusOn { target } => {
                let focused = match target {
                    ActionTarget::Ref(nr) => self
                        .ledger
                        .validate_handle(nr)
                        .map(|(n, _)| n.state.focused.is_true())
                        .unwrap_or(false),
                    ActionTarget::Locator(loc) => self
                        .ledger
                        .find(&FindRequest {
                            locator: loc.clone(),
                            near_ref: None,
                            spatial_relation: None,
                            live_dom: false,
                        })
                        .matches
                        .iter()
                        .any(|n| n.state.focused.is_true()),
                };
                PostconditionVerdict {
                    satisfied: focused,
                    contradicted: !focused,
                    detail: format!("focus_on satisfied={focused}"),
                    evidence_sequence: seq,
                }
            }
            Postcondition::StableFor { inner, .. } => {
                self.eval_single_postcondition(default_ref, default_surface_id, inner)
            }
        }
    }

    fn check_precondition(
        &self,
        pre: &Precondition,
        node: &UiNode,
        handle: &HandleEntry,
    ) -> Option<String> {
        match pre {
            Precondition::TargetVisible => {
                if !node.state.visible.is_true() {
                    Some(format!("Precondition TargetVisible failed ({:?})", node.state.visible))
                } else {
                    None
                }
            }
            Precondition::TargetEnabled => {
                if !node.state.enabled.is_true() {
                    Some(format!("Precondition TargetEnabled failed ({:?})", node.state.enabled))
                } else {
                    None
                }
            }
            Precondition::TargetNotOccluded => {
                if node.state.occluded.is_true() {
                    Some("Precondition TargetNotOccluded failed".to_string())
                } else {
                    None
                }
            }
            Precondition::TargetFocused => {
                if !node.state.focused.is_true() {
                    Some(format!("Precondition TargetFocused failed ({:?})", node.state.focused))
                } else {
                    None
                }
            }
            Precondition::SurfaceActive { surface_id } => {
                let active = self
                    .ledger
                    .get_surface(surface_id)
                    .map(|s| s.is_active_window.is_true())
                    .unwrap_or(false);
                if !active {
                    Some(format!("Surface '{surface_id}' is not active"))
                } else {
                    None
                }
            }
            Precondition::DocumentEpochEquals { epoch } => {
                if handle.epoch != *epoch {
                    Some(format!("Expected epoch {epoch}, current epoch is {}", handle.epoch))
                } else {
                    None
                }
            }
        }
    }

    fn build_occlusion_hints(&self, surface_id: &str, target: &NodeRef) -> Vec<RepairHint> {
        let (modal, controls) = self.ledger.find_modal_controls(surface_id);
        let mut hints = Vec::new();
        if let Some(m) = modal {
            let related: Vec<String> = controls
                .iter()
                .map(|c| {
                    format!(
                        "{} ({} \"{}\")",
                        c.r#ref.to_token(),
                        c.role.as_str(),
                        c.name.as_deref().unwrap_or("")
                    )
                })
                .collect();
            let first_cmd = controls
                .first()
                .map(|c| format!("ui act {} --action activate", c.r#ref.to_token()));
            hints.push(RepairHint {
                code: "RESOLVE_OCCLUDING_MODAL".to_string(),
                summary: format!(
                    "Surface '{}' has active modal [{}] \"{}\". Handle or dismiss it before retrying {}.",
                    surface_id,
                    m.r#ref.to_token(),
                    m.name.as_deref().unwrap_or("Dialog"),
                    target.to_token()
                ),
                suggested_command: first_cmd,
                related_refs: related,
            });
        } else {
            hints.push(RepairHint {
                code: "TARGET_OCCLUDED".to_string(),
                summary: format!(
                    "Target {} is covered by another element. Inspect '{}' to identify the overlay.",
                    target.to_token(),
                    surface_id
                ),
                suggested_command: Some(format!("ui inspect --surface {surface_id}")),
                related_refs: vec![target.to_token()],
            });
        }
        hints
    }

    fn build_stale_hints(&self, stale_ref: &NodeRef) -> Vec<RepairHint> {
        let mut hints = Vec::new();
        if let Some(meta) = self.ledger.handle_meta(&stale_ref.id) {
            let candidates = self.ledger.find_fresh_candidates_like(
                &meta.surface_id,
                &meta.last_role,
                meta.last_name.as_deref(),
            );
            if !candidates.is_empty() {
                let rels: Vec<String> = candidates
                    .iter()
                    .map(|c| {
                        format!(
                            "{} ({} \"{}\")",
                            c.r#ref.to_token(),
                            c.role.as_str(),
                            c.name.as_deref().unwrap_or("")
                        )
                    })
                    .collect();
                hints.push(RepairHint {
                    code: "STALE_REPLACEMENT_OBSERVED".to_string(),
                    summary: format!(
                        "Original handle {} ({} \"{}\") was detached/replaced and NOT auto-rebound. Verify intent before acting on fresh candidate(s).",
                        stale_ref.to_token(),
                        meta.last_role.as_str(),
                        meta.last_name.as_deref().unwrap_or("")
                    ),
                    suggested_command: Some(format!("ui inspect --surface {}", meta.surface_id)),
                    related_refs: rels,
                });
            } else {
                hints.push(RepairHint {
                    code: "REINSPECT_AFTER_STALE".to_string(),
                    summary: format!(
                        "Handle {} is stale (rerendered, removed, or navigated). Re-inspect '{}' for current handles.",
                        stale_ref.to_token(),
                        meta.surface_id
                    ),
                    suggested_command: Some(format!("ui inspect --surface {}", meta.surface_id)),
                    related_refs: vec![],
                });
            }
        }
        hints
    }

    fn build_focus_hints(&self, surface_id: &str, target: &NodeRef) -> Vec<RepairHint> {
        let mut hints = Vec::new();
        if let Some(focused) = self.ledger.find_focused_node(surface_id) {
            hints.push(RepairHint {
                code: "FOCUS_HELD_BY_OTHER".to_string(),
                summary: format!(
                    "Focus is currently on [{}] {} \"{}\" (not {}). Re-focus target explicitly before typing.",
                    focused.r#ref.to_token(),
                    focused.role.as_str(),
                    focused.name.as_deref().unwrap_or(""),
                    target.to_token()
                ),
                suggested_command: Some(format!(
                    "ui act {} --action focus --expect focused=true",
                    target.to_token()
                )),
                related_refs: vec![focused.r#ref.to_token(), target.to_token()],
            });
        } else {
            hints.push(RepairHint {
                code: "FOCUS_UNVERIFIED".to_string(),
                summary: format!("Focus could not be verified on {}. Focus it explicitly first.", target.to_token()),
                suggested_command: Some(format!(
                    "ui act {} --action focus --expect focused=true",
                    target.to_token()
                )),
                related_refs: vec![target.to_token()],
            });
        }
        hints
    }
}

#[allow(clippy::too_many_arguments)]
fn simple_rejection(
    req: &ActionRequest,
    status: ActionStatus,
    risk_tier: RiskTier,
    from_sequence: u64,
    to_sequence: u64,
    t0: Instant,
    diff: Option<autobot_protocol::diff::UiDiff>,
    diagnostic: String,
    ambiguous_candidates: Vec<String>,
    repair_hints: Vec<RepairHint>,
    confirmation_challenge: Option<String>,
) -> ActionResult {
    ActionResult {
        request_id: req.request_id,
        status,
        evidence_level: None,
        resolved_ref: None,
        executor: None,
        idempotency: req.action.idempotency_class(),
        risk_tier,
        from_sequence,
        to_sequence,
        duration_ms: t0.elapsed().as_millis() as u64,
        postcondition_verdicts: vec![],
        diff,
        diagnostic,
        ambiguous_candidates,
        repair_hints,
        confirmation_challenge,
        deduplicated: false,
    }
}
