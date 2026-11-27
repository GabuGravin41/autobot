use crate::ledger::{EvidenceLedger, HandleEntry};
use crate::providers::DispatchOutcome;
use atspi::proxy::accessible::{AccessibleProxy, ObjectRefExt};
use atspi::proxy::action::ActionProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::editable_text::EditableTextProxy;
use atspi::proxy::text::TextProxy;
use atspi::{AccessibilityConnection, CoordType, ObjectRefOwned, Role, State};
use autobot_protocol::action::{ExecutorKind, UiAction};
use autobot_protocol::ir::{
    Capability, CoordinateSpace, EvidenceEnvelope, EvidenceFreshness, NodeRef, NodeState,
    PropertyObs, ProviderKind, Rect, SurfaceKind, TriState, UiNode, UiRole, UiSurface,
};
use std::process::Command;
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

const MAX_DEPTH: usize = 7;
const MAX_NODES_PER_APP: usize = 250;

/// Option B strictly enforced: read-only check of Mint's global toolkit-accessibility.
/// NEVER modifies GSettings!
pub fn check_global_accessibility_readonly() -> Option<bool> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "toolkit-accessibility"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match txt.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub struct AtSpiProvider {
    conn: AccessibilityConnection,
}

impl AtSpiProvider {
    pub async fn connect() -> Result<Self, String> {
        let conn = AccessibilityConnection::new()
            .await
            .map_err(|e| format!("AT-SPI2 D-Bus connection failed: {e}"))?;
        Ok(Self { conn })
    }

    /// Bounded on-demand refresh of accessible native desktop apps.
    /// Explicitly skips Chrome/Chromium web content subtrees (owned by Chrome extension).
    pub async fn refresh_into_ledger(&self, ledger: &Arc<EvidenceLedger>) -> Result<usize, String> {
        let zbus_conn = self.conn.connection();
        let registry = AccessibleProxy::builder(zbus_conn)
            .destination("org.a11y.atspi.Registry")
            .map_err(|e| e.to_string())?
            .path("/org/a11y/atspi/accessible/root")
            .map_err(|e| e.to_string())?
            .build()
            .await
            .map_err(|e| e.to_string())?;

        let apps = registry
            .get_children()
            .await
            .map_err(|e| format!("AT-SPI get_children on root failed: {e}"))?;

        let mut total_apps = 0usize;

        for app_ref in apps {
            let Ok(Ok(app_proxy)) = tokio::time::timeout(
                std::time::Duration::from_millis(300),
                app_ref.as_accessible_proxy(zbus_conn),
            )
            .await
            else {
                continue;
            };
            let app_name = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                app_proxy.name(),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
            let lower = app_name.to_ascii_lowercase();

            // CRITICAL RULE: Skip Chrome/Chromium (web content is owned by Chrome provider!)
            if lower.contains("chrome") || lower.contains("chromium") || lower.is_empty() {
                continue;
            }

            let Ok(Ok(children)) = tokio::time::timeout(
                std::time::Duration::from_millis(300),
                app_proxy.get_children(),
            )
            .await
            else {
                continue;
            };

            for win_ref in children {
                let Ok(win_proxy) = win_ref.as_accessible_proxy(zbus_conn).await else {
                    continue;
                };
                let win_title = win_proxy.name().await.unwrap_or_else(|_| app_name.clone());
                let win_states = win_proxy.get_state().await.unwrap_or_default();
                let active = win_states.contains(State::Active);

                let surface_id = format!(
                    "atspi_{}_{}",
                    sanitize_id(&app_name),
                    sanitize_id(win_ref.path().as_str())
                );

                let mut nodes = Vec::new();
                self.walk_subtree(
                    &win_ref,
                    &surface_id,
                    0,
                    &mut nodes,
                )
                .await;

                if nodes.is_empty() {
                    continue;
                }

                let surface = UiSurface {
                    id: surface_id,
                    kind: SurfaceKind::Window,
                    title: win_title,
                    app_name: app_name.clone(),
                    pid: None,
                    provider: ProviderKind::AtSpi,
                    epoch: 1,
                    is_active_window: TriState::from_bool(active),
                    has_keyboard_focus: TriState::from_bool(active),
                    url: None,
                    bounds: None,
                    stale: false,
                    observed_sequence: 0,
                };

                ledger.ingest_surface_observation(surface, nodes, Vec::new());
                total_apps += 1;
            }
        }

        ledger.set_provider_health(
            ProviderKind::AtSpi,
            true,
            false,
            Some(format!("Option B per-process; {total_apps} accessible window(s) observed")),
        );
        Ok(total_apps)
    }

    fn walk_subtree<'a>(
        &'a self,
        obj_ref: &'a ObjectRefOwned,
        surface_id: &'a str,
        depth: usize,
        out: &'a mut Vec<UiNode>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_DEPTH || out.len() >= MAX_NODES_PER_APP {
                return;
            }
            let zbus_conn = self.conn.connection();
            let Ok(proxy) = obj_ref.as_accessible_proxy(zbus_conn).await else {
                return;
            };

            let role = proxy.get_role().await.unwrap_or(Role::Invalid);
            // Skip DocumentWeb subtrees completely
            if role == Role::DocumentWeb {
                return;
            }

            let name = proxy.name().await.ok().filter(|s| !s.is_empty());
            let desc = proxy.description().await.ok().filter(|s| !s.is_empty());
            let states = proxy.get_state().await.unwrap_or_default();
            let interfaces = proxy.get_interfaces().await.unwrap_or_default();

            let ui_role = map_atspi_role(role);
            let is_sensitive = matches!(ui_role, UiRole::PasswordField);

            let mut capabilities = Vec::new();
            if interfaces.contains(atspi::Interface::Action) {
                capabilities.push(Capability::Activate);
                if matches!(ui_role, UiRole::CheckBox | UiRole::RadioButton) {
                    capabilities.push(Capability::SetChecked);
                }
            }
            if states.contains(State::Focusable) {
                capabilities.push(Capability::Focus);
            }
            if interfaces.contains(atspi::Interface::EditableText) {
                capabilities.push(Capability::SetValue);
                capabilities.push(Capability::TypeText);
            }

            let geometry = if interfaces.contains(atspi::Interface::Component) {
                if let Some(bus_name) = obj_ref.name() {
                    if let Ok(builder) = ComponentProxy::builder(zbus_conn)
                        .destination(bus_name.as_str())
                        .and_then(|b| b.path(obj_ref.path().as_str()))
                    {
                        if let Ok(comp) = builder.build().await {
                            comp.get_extents(CoordType::Screen).await.ok().map(|(x, y, w, h)| Rect {
                                x,
                                y,
                                width: w.max(0) as u32,
                                height: h.max(0) as u32,
                                coordinate_space: CoordinateSpace::X11RootPixels,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let keep_node = !capabilities.is_empty()
                || name.is_some()
                || matches!(
                    ui_role,
                    UiRole::Dialog | UiRole::Status | UiRole::Heading | UiRole::Button | UiRole::CheckBox | UiRole::TextField
                );

            if keep_node {
                let bus_str = obj_ref.name().map(|n| n.as_str()).unwrap_or("");
                let source_object_id = format!("{}|{}", bus_str, obj_ref.path());

                let value = if is_sensitive {
                    PropertyObs::redacted("atspi_password")
                } else if interfaces.contains(atspi::Interface::Text)
                    && matches!(
                        ui_role,
                        UiRole::TextField | UiRole::TextArea | UiRole::Status
                    )
                {
                    if let Some(bus_name) = obj_ref.name() {
                        if let Ok(builder) = TextProxy::builder(zbus_conn)
                            .destination(bus_name.as_str())
                            .and_then(|b| b.path(obj_ref.path().as_str()))
                        {
                            if let Ok(tp) = builder.build().await {
                                match tp.get_text(0, -1).await {
                                    Ok(txt) => PropertyObs::observed(txt, "atspi_text"),
                                    Err(_) => PropertyObs::not_exposed(),
                                }
                            } else {
                                PropertyObs::not_exposed()
                            }
                        } else {
                            PropertyObs::not_exposed()
                        }
                    } else {
                        PropertyObs::not_exposed()
                    }
                } else {
                    PropertyObs::not_exposed()
                };

                out.push(UiNode {
                    r#ref: NodeRef::new("pending", 1, 1),
                    surface_id: surface_id.to_string(),
                    frame_id: None,
                    parent: None,
                    children: Vec::new(),
                    landmark: None,
                    role: ui_role,
                    name,
                    description: desc,
                    value,
                    state: NodeState {
                        visible: TriState::from_bool(
                            states.contains(State::Visible) && states.contains(State::Showing),
                        ),
                        enabled: TriState::from_bool(
                            states.contains(State::Enabled) && states.contains(State::Sensitive),
                        ),
                        focused: TriState::from_bool(states.contains(State::Focused)),
                        checked: if states.contains(State::Checkable)
                            || states.contains(State::Checked)
                        {
                            TriState::from_bool(states.contains(State::Checked))
                        } else {
                            TriState::Unknown
                        },
                        selected: if states.contains(State::Selectable)
                            || states.contains(State::Selected)
                        {
                            TriState::from_bool(states.contains(State::Selected))
                        } else {
                            TriState::Unknown
                        },
                        expanded: if states.contains(State::Expandable)
                            || states.contains(State::Expanded)
                        {
                            TriState::from_bool(states.contains(State::Expanded))
                        } else {
                            TriState::Unknown
                        },
                        busy: TriState::from_bool(states.contains(State::Busy)),
                        modal: TriState::from_bool(states.contains(State::Modal)),
                        occluded: TriState::Unknown,
                    },
                    capabilities,
                    geometry,
                    sensitive: is_sensitive,
                    evidence: EvidenceEnvelope {
                        observation_id: format!("obs_{}", &Uuid::new_v4().to_string()[..8]),
                        provider: ProviderKind::AtSpi,
                        provider_session: surface_id.to_string(),
                        source_object_id,
                        surface_id: surface_id.to_string(),
                        epoch: 1,
                        sequence: 0,
                        observed_at_monotonic_ns: 0,
                        freshness: EvidenceFreshness::Fresh,
                        evidence_source: "atspi2_dbus".to_string(),
                    },
                    visual: None,
                });
            }

            if let Ok(children) = proxy.get_children().await {
                for child in children {
                    if out.len() >= MAX_NODES_PER_APP {
                        break;
                    }
                    self.walk_subtree(&child, surface_id, depth + 1, out).await;
                }
            }
        })
    }

    /// Just-in-time D-Bus validation + accessible action execution (zero mouse movement!).
    pub async fn dispatch_action(
        &self,
        handle: &HandleEntry,
        action: &UiAction,
    ) -> DispatchOutcome {
        let Some((bus_name, obj_path)) = handle.source_object_id.split_once('|') else {
            return DispatchOutcome::NotDispatched {
                reason: "Invalid AT-SPI source_object_id format".to_string(),
            };
        };

        let zbus_conn = self.conn.connection();
        let acc = match AccessibleProxy::builder(zbus_conn)
            .destination(bus_name.to_string())
            .and_then(|b| b.path(obj_path.to_string()))
        {
            Ok(builder) => match builder.build().await {
                Ok(p) => p,
                Err(e) => {
                    return DispatchOutcome::NotDispatched {
                        reason: format!("AT-SPI proxy build failed: {e}"),
                    }
                }
            },
            Err(e) => {
                return DispatchOutcome::NotDispatched {
                    reason: format!("AT-SPI destination/path invalid: {e}"),
                }
            }
        };

        // Just-in-time D-Bus revalidation (catches vanished/destroyed widgets even if remove signal was dropped!)
        let states = match acc.get_state().await {
            Ok(s) => s,
            Err(e) => {
                return DispatchOutcome::RejectedStale {
                    reason: format!("AT-SPI object no longer reachable on D-Bus: {e}"),
                };
            }
        };
        if states.contains(State::Defunct) {
            return DispatchOutcome::RejectedStale {
                reason: "AT-SPI object is DEFUNCT".to_string(),
            };
        }
        if !states.contains(State::Enabled) || !states.contains(State::Showing) {
            return DispatchOutcome::NotDispatched {
                reason: "AT-SPI object is not enabled/showing at dispatch time".to_string(),
            };
        }

        match action {
            UiAction::Activate | UiAction::SetChecked { .. } => {
                let act_proxy = match ActionProxy::builder(zbus_conn)
                    .destination(bus_name.to_string())
                    .and_then(|b| b.path(obj_path.to_string()))
                {
                    Ok(b) => match b.build().await {
                        Ok(p) => p,
                        Err(e) => {
                            return DispatchOutcome::NotDispatched {
                                reason: format!("AT-SPI ActionProxy error: {e}"),
                            }
                        }
                    },
                    Err(e) => {
                        return DispatchOutcome::NotDispatched {
                            reason: format!("AT-SPI ActionProxy builder error: {e}"),
                        }
                    }
                };

                if let UiAction::SetChecked { checked } = action {
                    let already = states.contains(State::Checked);
                    if already == *checked {
                        return DispatchOutcome::Acknowledged {
                            executor: ExecutorKind::AtSpi,
                            detail: format!("checkbox already checked={checked}"),
                        };
                    }
                }

                match act_proxy.do_action(0).await {
                    Ok(true) => DispatchOutcome::Acknowledged {
                        executor: ExecutorKind::AtSpi,
                        detail: "AT-SPI do_action(0) returned true".to_string(),
                    },
                    Ok(false) => DispatchOutcome::NotDispatched {
                        reason: "AT-SPI do_action(0) returned false".to_string(),
                    },
                    Err(e) => {
                        warn!(error = %e, "AT-SPI do_action error");
                        DispatchOutcome::OutcomeUnknown {
                            reason: format!("AT-SPI do_action D-Bus error: {e}"),
                        }
                    }
                }
            }
            UiAction::SetValue { value, .. } => {
                let edit_proxy = match EditableTextProxy::builder(zbus_conn)
                    .destination(bus_name.to_string())
                    .and_then(|b| b.path(obj_path.to_string()))
                {
                    Ok(b) => match b.build().await {
                        Ok(p) => p,
                        Err(e) => {
                            return DispatchOutcome::NotDispatched {
                                reason: format!("AT-SPI EditableTextProxy error: {e}"),
                            }
                        }
                    },
                    Err(e) => {
                        return DispatchOutcome::NotDispatched {
                            reason: format!("AT-SPI EditableTextProxy builder error: {e}"),
                        }
                    }
                };
                match edit_proxy.set_text_contents(value).await {
                    Ok(true) => DispatchOutcome::Acknowledged {
                        executor: ExecutorKind::AtSpi,
                        detail: "AT-SPI EditableText::set_text_contents succeeded (zero focus race)".to_string(),
                    },
                    Ok(false) => DispatchOutcome::NotDispatched {
                        reason: "AT-SPI set_text_contents returned false".to_string(),
                    },
                    Err(e) => DispatchOutcome::OutcomeUnknown {
                        reason: format!("AT-SPI set_text_contents D-Bus error: {e}"),
                    },
                }
            }
            UiAction::TypeText { text, .. } => {
                if !states.contains(State::Focused) {
                    return DispatchOutcome::RejectedFocusMismatch {
                        reason: "AT-SPI target does not hold State::Focused at dispatch time".to_string(),
                    };
                }
                let edit_proxy = match EditableTextProxy::builder(zbus_conn)
                    .destination(bus_name.to_string())
                    .and_then(|b| b.path(obj_path.to_string()))
                {
                    Ok(b) => match b.build().await {
                        Ok(p) => p,
                        Err(e) => {
                            return DispatchOutcome::NotDispatched {
                                reason: format!("AT-SPI EditableTextProxy error: {e}"),
                            }
                        }
                    },
                    Err(e) => {
                        return DispatchOutcome::NotDispatched {
                            reason: format!("AT-SPI EditableTextProxy builder error: {e}"),
                        }
                    }
                };
                let caret = if let Ok(builder) = TextProxy::builder(zbus_conn)
                    .destination(bus_name.to_string())
                    .and_then(|b| b.path(obj_path.to_string()))
                {
                    if let Ok(tp) = builder.build().await {
                        tp.caret_offset().await.unwrap_or(0)
                    } else {
                        0
                    }
                } else {
                    0
                };
                match edit_proxy.insert_text(caret, text, text.len() as i32).await {
                    Ok(true) => DispatchOutcome::Acknowledged {
                        executor: ExecutorKind::AtSpi,
                        detail: "AT-SPI EditableText::insert_text succeeded".to_string(),
                    },
                    Ok(false) => DispatchOutcome::NotDispatched {
                        reason: "AT-SPI insert_text returned false".to_string(),
                    },
                    Err(e) => DispatchOutcome::OutcomeUnknown {
                        reason: format!("AT-SPI insert_text D-Bus error: {e}"),
                    },
                }
            }
            UiAction::Focus => {
                let comp = match ComponentProxy::builder(zbus_conn)
                    .destination(bus_name.to_string())
                    .and_then(|b| b.path(obj_path.to_string()))
                {
                    Ok(b) => b.build().await.ok(),
                    Err(_) => None,
                };
                if let Some(c) = comp {
                    match c.grab_focus().await {
                        Ok(true) => DispatchOutcome::Acknowledged {
                            executor: ExecutorKind::AtSpi,
                            detail: "AT-SPI Component::grab_focus succeeded".to_string(),
                        },
                        _ => DispatchOutcome::NotDispatched {
                            reason: "AT-SPI grab_focus failed".to_string(),
                        },
                    }
                } else {
                    DispatchOutcome::NotDispatched {
                        reason: "Component interface unavailable".to_string(),
                    }
                }
            }
            other => DispatchOutcome::NotDispatched {
                reason: format!("AT-SPI native adapter does not yet implement '{}'", other.name()),
            },
        }
    }
}

fn sanitize_id(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn map_atspi_role(role: Role) -> UiRole {
    match role {
        Role::Frame | Role::Window => UiRole::Window,
        Role::Dialog | Role::Alert => UiRole::Dialog,
        Role::Panel | Role::Filler => UiRole::Panel,
        Role::Button | Role::ToggleButton => UiRole::Button,
        Role::CheckBox => UiRole::CheckBox,
        Role::RadioButton => UiRole::RadioButton,
        Role::Entry | Role::Text => UiRole::TextField,
        Role::PasswordText => UiRole::PasswordField,
        Role::ComboBox => UiRole::ComboBox,
        Role::Menu => UiRole::Menu,
        Role::MenuItem => UiRole::MenuItem,
        Role::PageTab => UiRole::Tab,
        Role::PageTabList => UiRole::TabList,
        Role::Link => UiRole::Link,
        Role::Label | Role::StatusBar => UiRole::Status,
        Role::Heading => UiRole::Heading,
        Role::Table => UiRole::Table,
        Role::Canvas => UiRole::Canvas,
        Role::DocumentWeb | Role::DocumentFrame => UiRole::Document,
        other => UiRole::Other(format!("{other:?}").to_ascii_lowercase()),
    }
}
