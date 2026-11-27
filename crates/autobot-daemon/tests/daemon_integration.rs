use autobot_daemon::server::{bind_secure_unix_socket, build_daemon_state, run_unix_server};
use autobot_protocol::action::{
    ActionRequest, ActionResult, ActionStatus, ActionTarget, EvidenceLevel, Postcondition, UiAction,
};
use autobot_protocol::ir::{
    EvidenceEnvelope, EvidenceFreshness, NodeRef, NodeState, PropertyObs, PropertyStatus,
    ProviderKind, SemanticLocator, SurfaceKind, TriState, UiNode, UiRole, UiSnapshot, UiSurface,
};
use autobot_protocol::policy::PolicyMode;
use autobot_protocol::rpc::{
    encode_rpc_line, FindRequest, FindResult, InspectRequest, RpcRequest, RpcResponse, UiStatus,
};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use uuid::Uuid;

fn make_chrome_surface(epoch: u64) -> UiSurface {
    UiSurface {
        id: "tab_test".to_string(),
        kind: SurfaceKind::BrowserTab,
        title: "Account Settings".to_string(),
        app_name: "Google Chrome".to_string(),
        pid: None,
        provider: ProviderKind::ChromeDom,
        epoch,
        is_active_window: TriState::True,
        has_keyboard_focus: TriState::True,
        url: Some(format!("http://127.0.0.1/settings?e={epoch}")),
        bounds: None,
        stale: false,
        observed_sequence: 0,
    }
}

fn make_node(
    source_id: &str,
    role: UiRole,
    name: &str,
    landmark: Option<&str>,
    value: Option<&str>,
    sensitive: bool,
    epoch: u64,
) -> UiNode {
    UiNode {
        r#ref: NodeRef::new("pending", 1, epoch),
        surface_id: "tab_test".to_string(),
        frame_id: Some("frame_main".to_string()),
        parent: None,
        children: vec![],
        landmark: landmark.map(|s| s.to_string()),
        role,
        name: Some(name.to_string()),
        description: None,
        value: match value {
            Some(v) => PropertyObs::observed(v.to_string(), "test"),
            None => PropertyObs::not_exposed(),
        },
        state: NodeState {
            visible: TriState::True,
            enabled: TriState::True,
            focused: TriState::False,
            checked: TriState::Unknown,
            selected: TriState::Unknown,
            expanded: TriState::Unknown,
            busy: TriState::False,
            modal: TriState::False,
            occluded: TriState::False,
        },
        capabilities: vec![autobot_protocol::ir::Capability::Activate],
        geometry: None,
        sensitive,
        evidence: EvidenceEnvelope {
            observation_id: format!("obs_{source_id}"),
            provider: ProviderKind::ChromeDom,
            provider_session: format!("tab_test_e{epoch}"),
            source_object_id: source_id.to_string(),
            surface_id: "tab_test".to_string(),
            epoch,
            sequence: 0,
            observed_at_monotonic_ns: 0,
            freshness: EvidenceFreshness::Fresh,
            evidence_source: "test_fixture".to_string(),
        },
        visual: None,
    }
}

async fn rpc_call(sock: &PathBuf, method: &str, params: serde_json::Value) -> serde_json::Value {
    let mut stream = UnixStream::connect(sock).await.expect("connect socket");
    let req = RpcRequest::new(1, method, params);
    let line = encode_rpc_line(&req).unwrap();
    stream.write_all(line.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.unwrap();
    let resp: RpcResponse = serde_json::from_str(resp_line.trim()).unwrap();
    assert!(resp.error.is_none(), "unexpected RPC error: {:?}", resp.error);
    resp.result.unwrap()
}

#[tokio::test]
async fn full_lifecycle_invariants_test() {
    let sock_dir = std::env::temp_dir().join(format!("autobot_test_{}", Uuid::new_v4()));
    let sock_path = sock_dir.join("autobot.sock");
    let listener = bind_secure_unix_socket(&sock_path).expect("bind socket");

    // Verify 0700 dir and 0600 socket permissions
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&sock_dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777, 0o600);

    let state = build_daemon_state(
        PolicyMode::Balanced,
        None,
        false,
        false,
        sock_dir.join("views"),
    )
    .await;

    let server_state = state.clone();
    let server_task = tokio::spawn(async move {
        run_unix_server(listener, server_state).await;
    });

    // 1. ui.status over Unix socket
    let status_val = rpc_call(&sock_path, "ui.status", serde_json::json!({})).await;
    let status: UiStatus = serde_json::from_value(status_val).unwrap();
    assert_eq!(status.protocol_version, "autobot.v1");
    assert!(!status.emergency_stopped);

    // 2. Secret redaction invariant: ingest password node and verify value is REDACTED
    state.ledger.ingest_surface_observation(
        make_chrome_surface(1),
        vec![
            make_node("el_pw", UiRole::PasswordField, "API Secret", Some("Account Settings"), Some("top-secret-999"), true, 1),
            make_node("el_save_1", UiRole::Button, "Save", Some("Account Settings"), None, false, 1),
            make_node("el_save_2", UiRole::Button, "Save", Some("Billing Profile"), None, false, 1),
            make_node("el_del", UiRole::Button, "Delete Account Permanently", Some("Account Settings"), None, false, 1),
            make_node("el_dyn_1", UiRole::Button, "Apply Update", Some("Dynamic Controls"), None, false, 1),
        ],
        vec![],
    );

    let snap_val = rpc_call(
        &sock_path,
        "ui.inspect",
        serde_json::to_value(InspectRequest {
            surface_id: Some("tab_test".to_string()),
            ..Default::default()
        })
        .unwrap(),
    )
    .await;
    let snap: UiSnapshot = serde_json::from_value(snap_val).unwrap();
    let pw_node = snap.nodes.iter().find(|n| n.role == UiRole::PasswordField).unwrap();
    assert_eq!(pw_node.value.status, PropertyStatus::Redacted);
    assert!(pw_node.value.value.is_none());
    assert!(!serde_json::to_string(&snap).unwrap().contains("top-secret-999"));

    // 3. Ambiguous locator MUST be rejected without dispatching
    let ambig_req = ActionRequest {
        request_id: Uuid::new_v4(),
        based_on_sequence: None,
        target: ActionTarget::Locator(SemanticLocator {
            role: Some(UiRole::Button),
            name: Some("Save".to_string()),
            exact_name: true,
            ..Default::default()
        }),
        action: UiAction::Activate,
        preconditions: vec![],
        postconditions: vec![],
        timeout_ms: 1000,
        prefer_physical: false,
        approval: None,
    };
    let ambig_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&ambig_req).unwrap()).await).unwrap();
    assert_eq!(ambig_res.status, ActionStatus::RejectedAmbiguous);
    assert_eq!(ambig_res.ambiguous_candidates.len(), 2);

    // 4. IRREVERSIBLE button MUST return NEEDS_CONFIRMATION
    let del_find: FindResult = serde_json::from_value(
        rpc_call(
            &sock_path,
            "ui.find",
            serde_json::to_value(FindRequest {
                locator: SemanticLocator {
                    role: Some(UiRole::Button),
                    name: Some("Delete Account Permanently".to_string()),
                    exact_name: true,
                    ..Default::default()
                },
                near_ref: None,
                spatial_relation: None,
                live_dom: false,
            })
            .unwrap(),
        )
        .await,
    )
    .unwrap();
    assert_eq!(del_find.matches.len(), 1);
    let del_req = ActionRequest {
        request_id: Uuid::new_v4(),
        based_on_sequence: None,
        target: ActionTarget::Ref(del_find.matches[0].r#ref.clone()),
        action: UiAction::Activate,
        preconditions: vec![],
        postconditions: vec![],
        timeout_ms: 1000,
        prefer_physical: false,
        approval: None,
    };
    let del_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&del_req).unwrap()).await).unwrap();
    assert_eq!(del_res.status, ActionStatus::NeedsConfirmation);
    assert!(del_res.confirmation_challenge.is_some());

    // 5. Dynamic DOM rerender invalidates old handle -> MUST return REJECTED_STALE!
    let dyn_ref = snap
        .nodes
        .iter()
        .find(|n| n.name.as_deref() == Some("Apply Update"))
        .unwrap()
        .r#ref
        .clone();

    // Simulate rerender: el_dyn_1 removed and replaced by el_dyn_2 with same name & position!
    state.ledger.ingest_surface_observation(
        make_chrome_surface(1),
        vec![
            make_node("el_save_1", UiRole::Button, "Save", Some("Account Settings"), None, false, 1),
            make_node("el_dyn_2", UiRole::Button, "Apply Update", Some("Dynamic Controls"), None, false, 1),
        ],
        vec![],
    );

    let stale_req = ActionRequest {
        request_id: Uuid::new_v4(),
        based_on_sequence: None,
        target: ActionTarget::Ref(dyn_ref),
        action: UiAction::Activate,
        preconditions: vec![],
        postconditions: vec![],
        timeout_ms: 1000,
        prefer_physical: false,
        approval: None,
    };
    let stale_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&stale_req).unwrap()).await).unwrap();
    assert_eq!(stale_res.status, ActionStatus::RejectedStale);

    // 6. Optimistic UI revert caught by StableFor postcondition -> MUST return NOT_CONFIRMED!
    let (mock_tx, mut mock_rx) = mpsc::unbounded_channel::<String>();
    state.chrome.attach_client(mock_tx, "mock_test").await;

    let save_find: FindResult = serde_json::from_value(
        rpc_call(
            &sock_path,
            "ui.find",
            serde_json::to_value(FindRequest {
                locator: SemanticLocator {
                    within: Some("Account Settings".to_string()),
                    role: Some(UiRole::Button),
                    name: Some("Save".to_string()),
                    exact_name: true,
                    ..Default::default()
                },
                near_ref: None,
                spatial_relation: None,
                live_dom: false,
            })
            .unwrap(),
        )
        .await,
    )
    .unwrap();
    let save_ref = save_find.matches[0].r#ref.clone();

    let chrome_ref = state.chrome.clone();
    let ledger_ref = state.ledger.clone();
    tokio::spawn(async move {
        if let Some(raw_cmd) = mock_rx.recv().await {
            let v: serde_json::Value = serde_json::from_str(&raw_cmd).unwrap();
            let req_id = v["request_id"].as_str().unwrap().to_string();
            // Acknowledge dispatch
            chrome_ref
                .handle_inbound_json(
                    &serde_json::json!({
                        "type": "action_response",
                        "request_id": req_id,
                        "status": "ok",
                        "detail": "clicked"
                    })
                    .to_string(),
                )
                .await;
            // Optimistically show "Saved" immediately
            ledger_ref.ingest_surface_observation(
                make_chrome_surface(1),
                vec![
                    make_node("el_save_1", UiRole::Button, "Save", Some("Account Settings"), None, false, 1),
                    make_node("el_status", UiRole::Status, "Saved (optimistic)", Some("Account Settings"), Some("Saved (optimistic)"), false, 1),
                ],
                vec![],
            );
            // 120ms later, server rejects with 409 and reverts UI!
            tokio::time::sleep(Duration::from_millis(120)).await;
            ledger_ref.ingest_surface_observation(
                make_chrome_surface(1),
                vec![
                    make_node("el_save_1", UiRole::Button, "Save", Some("Account Settings"), None, false, 1),
                    make_node("el_status", UiRole::Status, "Save Rejected: reverted", Some("Account Settings"), Some("Save Rejected: reverted"), false, 1),
                ],
                vec![],
            );
        }
    });

    let opt_req_id = Uuid::new_v4();
    let opt_req = ActionRequest {
        request_id: opt_req_id,
        based_on_sequence: None,
        target: ActionTarget::Ref(save_ref),
        action: UiAction::Activate,
        preconditions: vec![],
        postconditions: vec![Postcondition::StableFor {
            inner: Box::new(Postcondition::TextContains {
                locator: SemanticLocator {
                    role: Some(UiRole::Status),
                    exact_name: false,
                    ..Default::default()
                },
                substring: "Saved".to_string(),
            }),
            stable_ms: 300,
        }],
        timeout_ms: 2000,
        prefer_physical: false,
        approval: None,
    };
    let opt_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&opt_req).unwrap()).await).unwrap();
    assert_eq!(opt_res.status, ActionStatus::NotConfirmed);
    assert!(opt_res.evidence_level.is_none());
    assert!(opt_res.diagnostic.contains("Optimistic UI revert"));

    // 7. At-most-once deduplication: re-sending exact same request_id returns cached result!
    let dup_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&opt_req).unwrap()).await).unwrap();
    assert!(dup_res.deduplicated);
    assert_eq!(dup_res.status, ActionStatus::NotConfirmed);

    // 8. Emergency stop (`ui.stop`) blocks subsequent actions immediately
    let _ = rpc_call(&sock_path, "ui.stop", serde_json::json!({})).await;
    let stopped_req = ActionRequest {
        request_id: Uuid::new_v4(),
        ..opt_req
    };
    let stopped_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&stopped_req).unwrap()).await).unwrap();
    assert_eq!(stopped_res.status, ActionStatus::Cancelled);

    // 9. Provider disconnect mid-action -> MUST return OUTCOME_UNKNOWN!
    let _ = rpc_call(&sock_path, "ui.resume", serde_json::json!({})).await;
    let (drop_tx, mut drop_rx) = mpsc::unbounded_channel::<String>();
    state.chrome.attach_client(drop_tx, "drop_test").await;
    let fresh_snap: UiSnapshot = serde_json::from_value(
        rpc_call(
            &sock_path,
            "ui.inspect",
            serde_json::to_value(InspectRequest {
                surface_id: Some("tab_test".to_string()),
                ..Default::default()
            })
            .unwrap(),
        )
        .await,
    )
    .unwrap();
    let fresh_save_ref = fresh_snap
        .nodes
        .iter()
        .find(|n| n.name.as_deref() == Some("Save"))
        .unwrap()
        .r#ref
        .clone();

    let chrome_drop = state.chrome.clone();
    tokio::spawn(async move {
        if drop_rx.recv().await.is_some() {
            chrome_drop.detach_client("simulated crash mid-dispatch").await;
        }
    });

    let unk_req = ActionRequest {
        request_id: Uuid::new_v4(),
        based_on_sequence: None,
        target: ActionTarget::Ref(fresh_save_ref),
        action: UiAction::Activate,
        preconditions: vec![],
        postconditions: vec![],
        timeout_ms: 1000,
        prefer_physical: false,
        approval: None,
    };
    let unk_res: ActionResult =
        serde_json::from_value(rpc_call(&sock_path, "ui.act", serde_json::to_value(&unk_req).unwrap()).await).unwrap();
    assert_eq!(unk_res.status, ActionStatus::OutcomeUnknown);
    assert_ne!(unk_res.evidence_level, Some(EvidenceLevel::E1UiConfirmed));

    server_task.abort();
    let _ = std::fs::remove_dir_all(&sock_dir);
}
