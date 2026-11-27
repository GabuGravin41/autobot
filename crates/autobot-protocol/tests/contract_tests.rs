use autobot_protocol::action::{
    ActionRequest, ActionStatus, ActionTarget, EvidenceLevel, IdempotencyClass, Postcondition,
    Precondition, UiAction,
};
use autobot_protocol::ir::{
    compute_spatial_relations, viewport_to_x11_root, Capability, CoordinateSpace, EvidenceEnvelope,
    EvidenceFreshness, NodeRef, NodeState, PropertyObs, PropertyStatus, ProviderKind, Rect,
    SpatialRelation, TriState, UiNode, UiRole, ViewportCalibration,
};
use autobot_protocol::policy::{classify_action_risk, PolicyMode, RiskTier};
use autobot_protocol::rpc::{
    decode_rpc_request, encode_rpc_line, ErrorCode, FramingError, RpcRequest, RpcResponse,
    MAX_RPC_LINE_BYTES,
};
use std::str::FromStr;

fn sample_node(name: &str, sensitive: bool) -> UiNode {
    UiNode {
        r#ref: NodeRef::new("n_42", 3, 7),
        surface_id: "tab_1".to_string(),
        frame_id: Some("frame_0".to_string()),
        parent: None,
        children: vec![],
        landmark: Some("Account Settings".to_string()),
        role: UiRole::Button,
        name: Some(name.to_string()),
        description: None,
        value: PropertyObs::not_exposed(),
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
        capabilities: vec![Capability::Activate, Capability::Focus],
        geometry: Some(Rect {
            x: 100,
            y: 200,
            width: 80,
            height: 32,
            coordinate_space: CoordinateSpace::ViewportCssPixels,
        }),
        sensitive,
        evidence: EvidenceEnvelope {
            observation_id: "obs_1".to_string(),
            provider: ProviderKind::ChromeDom,
            provider_session: "tab_1_e7".to_string(),
            source_object_id: "el_42".to_string(),
            surface_id: "tab_1".to_string(),
            epoch: 7,
            sequence: 12,
            observed_at_monotonic_ns: 123456,
            freshness: EvidenceFreshness::Fresh,
            evidence_source: "dom_aria".to_string(),
        },
        visual: None,
    }
}

#[test]
fn node_ref_round_trip_token() {
    let r = NodeRef::new("n_8f42", 4, 19);
    let token = r.to_token();
    assert_eq!(token, "n_8f42@g4.e19");
    let parsed = NodeRef::from_str(&token).expect("must parse");
    assert_eq!(parsed, r);
    assert!(NodeRef::from_str("invalid_token").is_err());
    assert!(NodeRef::from_str("@g1.e1").is_err());
}

#[test]
fn tristate_and_property_obs_preserve_unknown() {
    let state = NodeState::default();
    assert_eq!(state.visible, TriState::Unknown);
    assert_eq!(state.enabled, TriState::Unknown);
    assert!(!state.visible.is_false());
    assert!(!state.visible.is_true());

    let redacted: PropertyObs<String> = PropertyObs::redacted("dom_password");
    assert_eq!(redacted.status, PropertyStatus::Redacted);
    assert!(redacted.value.is_none());
}

#[test]
fn spatial_relations_reject_mismatched_coordinate_spaces() {
    let a = Rect {
        x: 10,
        y: 10,
        width: 40,
        height: 20,
        coordinate_space: CoordinateSpace::ViewportCssPixels,
    };
    let b = Rect {
        x: 60,
        y: 10,
        width: 40,
        height: 20,
        coordinate_space: CoordinateSpace::X11RootPixels,
    };
    assert!(compute_spatial_relations(&a, &b).is_empty());

    let b_same = Rect {
        coordinate_space: CoordinateSpace::ViewportCssPixels,
        ..b
    };
    let rels = compute_spatial_relations(&a, &b_same);
    assert!(rels.contains(&SpatialRelation::LeftOf));
    assert!(rels.contains(&SpatialRelation::AlignedWith));
    assert!(rels.contains(&SpatialRelation::Near));
}

#[test]
fn irreversible_actions_require_confirmation_in_all_policy_modes() {
    let delete_btn = sample_node("Delete Account Permanently", false);
    for mode in [PolicyMode::Strict, PolicyMode::Balanced, PolicyMode::Trusted] {
        let dec = classify_action_risk(&delete_btn, &UiAction::Activate, mode);
        assert_eq!(dec.tier, RiskTier::Irreversible);
        assert!(dec.requires_confirmation);
        assert!(!dec.allowed);
    }

    let save_btn = sample_node("Save", false);
    let balanced = classify_action_risk(&save_btn, &UiAction::Activate, PolicyMode::Balanced);
    assert_eq!(balanced.tier, RiskTier::Caution);
    assert!(balanced.allowed);

    let strict = classify_action_risk(&save_btn, &UiAction::Activate, PolicyMode::Strict);
    assert!(strict.requires_confirmation);
}

#[test]
fn rpc_framing_enforces_size_limit_and_version() {
    let req = RpcRequest::new(1, "ui.status", serde_json::json!({}));
    let line = encode_rpc_line(&req).expect("encode");
    assert!(line.ends_with('\n'));
    let decoded = decode_rpc_request(&line).expect("decode");
    assert_eq!(decoded.method, "ui.status");

    let bad_ver = r#"{"jsonrpc":"1.0","id":1,"method":"ui.status"}"#;
    assert!(matches!(
        decode_rpc_request(bad_ver),
        Err(FramingError::UnsupportedVersion(_))
    ));

    let oversized = "a".repeat(MAX_RPC_LINE_BYTES + 10);
    assert!(matches!(
        decode_rpc_request(&oversized),
        Err(FramingError::TooLarge { .. })
    ));

    let err = RpcResponse::err(
        serde_json::json!(99),
        ErrorCode::StaleReference,
        "handle expired",
        Some("epoch changed".to_string()),
    );
    let json = serde_json::to_string(&err).unwrap();
    assert!(json.contains("STALE_REFERENCE"));
}

#[test]
fn action_request_and_evidence_level_serialization() {
    let req = ActionRequest {
        request_id: uuid::Uuid::new_v4(),
        based_on_sequence: Some(42),
        target: ActionTarget::Ref(NodeRef::new("n_1", 2, 1)),
        action: UiAction::SetChecked { checked: true },
        preconditions: vec![Precondition::TargetEnabled, Precondition::TargetNotOccluded],
        postconditions: vec![Postcondition::StableFor {
            inner: Box::new(Postcondition::PropertyEquals {
                target: None,
                property: "checked".to_string(),
                value: serde_json::json!(true),
            }),
            stable_ms: 400,
        }],
        timeout_ms: 5000,
        prefer_physical: false,
        approval: None,
    };
    let serialized = serde_json::to_string(&req).unwrap();
    let roundtrip: ActionRequest = serde_json::from_str(&serialized).unwrap();
    assert_eq!(roundtrip, req);
    assert_eq!(
        req.action.idempotency_class(),
        IdempotencyClass::ConditionallyIdempotent
    );
    assert!(ActionStatus::UiConfirmed.is_confirmed());
    assert!(ActionStatus::EffectConfirmed.is_confirmed());
    assert!(!ActionStatus::DispatchAcknowledged.is_confirmed());
    assert!(ActionStatus::RejectedStale.is_rejected_before_dispatch());
    assert!(EvidenceLevel::E2EffectConfirmed > EvidenceLevel::E1UiConfirmed);
}

#[test]
fn viewport_to_x11_root_calibration_math() {
    let css_rect = Rect {
        x: 100,
        y: 50,
        width: 80,
        height: 30,
        coordinate_space: CoordinateSpace::ViewportCssPixels,
    };
    let cal = ViewportCalibration {
        window_x: 200,
        window_y: 40,
        viewport_offset_x: 0,
        viewport_offset_y: 88, // Chrome tab + address bar
        device_pixel_ratio: 1.5,
    };
    let root = viewport_to_x11_root(&css_rect, &cal).expect("convert");
    assert_eq!(root.coordinate_space, CoordinateSpace::X11RootPixels);
    assert_eq!(root.x, 350);
    assert_eq!(root.y, 203);
    assert_eq!(root.width, 120);
    assert_eq!(root.height, 45);

    // Must reject already-X11 rects to prevent double conversion!
    assert!(viewport_to_x11_root(&root, &cal).is_err());
}
