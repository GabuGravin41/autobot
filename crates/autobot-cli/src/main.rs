mod client;
mod format;
mod mcp;
mod native_host;

use autobot_protocol::action::{ActionRequest, ActionResult, ActionTarget, Postcondition, UiAction, WaitRequest};
use autobot_protocol::diff::UiDiff;
use autobot_protocol::ir::{NodeRef, SemanticLocator, UiRole, UiSnapshot};
use autobot_protocol::rpc::{
    DiffRequest, FindRequest, FindResult, HotkeyRequest, InputOpResult, InsertTextRequest,
    InsertTextResult, InspectRequest, MetricsSummary, NavigateRequest, PasteRequest,
    ReadPageRequest, ReadPageResult, StopResult, TabOpResult, TabOpenRequest, TabSwitchRequest,
    UiStatus, ViewRequest, ViewResult, WindowsResult,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::str::FromStr;
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(name = "ui", about = "AutoBot v2 CLI, MCP server, and Chrome Native Messaging host")]
struct Cli {
    /// Override daemon Unix socket path
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    /// Output raw JSON
    #[arg(long, global = true, default_value_t = false)]
    json: bool,

    /// Return semantic non-zero exit codes even in --json mode (always enabled in default text mode for `&&` chaining)
    #[arg(long, global = true, default_value_t = false)]
    strict_exit: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Check daemon health, sequence, accessibility status, and connected providers
    Status,
    /// Run local environment diagnostics (daemon socket, Option B a11y, NO_AT_BRIDGE, Chrome native host)
    Doctor,
    /// List observable windows and browser surfaces
    Windows,
    /// Inspect a surface with compact semantic projection
    Inspect {
        #[arg(long)]
        surface: Option<String>,
        #[arg(long, default_value_t = false)]
        active: bool,
        #[arg(long, default_value_t = 4)]
        depth: usize,
        #[arg(long, default_value_t = false)]
        interactive_only: bool,
        #[arg(long, default_value_t = false)]
        include_geometry: bool,
        #[arg(long, default_value_t = 120)]
        max_nodes: usize,
    },
    /// Find UI controls matching semantic attributes
    Find {
        #[arg(long)]
        surface: Option<String>,
        #[arg(long)]
        within: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = false)]
        fuzzy: bool,
        #[arg(long, default_value_t = false)]
        visible_only: bool,
        #[arg(long, default_value_t = false)]
        enabled_only: bool,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Force a full live-DOM search in the active/target browser tab bypassing the 350-node snapshot cap
        #[arg(long, default_value_t = false)]
        live: bool,
    },
    /// Execute a checked Action Attempt against a NodeRef (`n_1@g1.e1`)
    Act {
        /// Target NodeRef token (e.g. n_4@g1.e1)
        node_ref: String,
        /// Action: activate | focus | set_checked | set_value | select_option | type_text | scroll_into_view
        #[arg(long)]
        action: String,
        /// Value argument for set_value / select_option / type_text / set_checked (true|false)
        #[arg(long)]
        value: Option<String>,
        /// Mark value/text as sensitive so it is redacted from logs and history
        #[arg(long, default_value_t = false)]
        sensitive: bool,
        /// Simple postcondition: `checked=true`, `value=foo`, or `text:Changes persisted`
        #[arg(long)]
        expect: Option<String>,
        /// Optional stability window in ms to detect optimistic UI reverts (elevates to E2)
        #[arg(long)]
        stable_ms: Option<u64>,
        /// Timeout in ms
        #[arg(long, default_value_t = 5000)]
        timeout: u64,
        /// Optional explicit UUID for at-most-once idempotency testing
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Event-driven wait for a node or text condition
    Wait {
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long, default_value_t = 5000)]
        timeout: u64,
    },
    /// Fetch incremental UI diff since a sequence number
    Diff {
        #[arg(long)]
        since: u64,
    },
    /// Fetch recent action attempt history
    History {
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// Emergency stop: halt all dispatches and cancel active waits
    Stop,
    /// Clear emergency stop state
    Resume,
    /// Capture on-demand visual evidence PNG (optionally annotated)
    View {
        #[arg(long)]
        surface: Option<String>,
        #[arg(long)]
        region: Option<String>,
        #[arg(long, default_value_t = false)]
        annotate: bool,
    },
    /// Open a new browser tab at a URL
    TabOpen {
        url: String,
    },
    /// Switch active Chrome tab & focus its browser window
    TabSwitch {
        surface_id: String,
    },
    /// Navigate an existing browser tab to a URL
    Navigate {
        surface_id: String,
        url: String,
    },
    /// Pull clean readable article/page text from a browser tab
    Read {
        surface_id: String,
        #[arg(long, default_value_t = 12000)]
        max_chars: usize,
    },
    /// Send a focus-checked physical X11 hotkey (e.g. ctrl+v, ctrl+a, ctrl+end, Return)
    Hotkey {
        keys: String,
        #[arg(long)]
        window: Option<String>,
        #[arg(long, default_value_t = 1)]
        repeat: u32,
    },
    /// Set clipboard and paste text into a focused X11 window (for canvas/CodeMirror editors like Google Docs & Overleaf)
    Paste {
        #[arg(long)]
        window: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        /// Optional pre-keys before Ctrl+V (comma-separated, e.g. "ctrl+end,Return,Return")
        #[arg(long)]
        pre_keys: Option<String>,
    },
    /// Tiered, self-verifying text insertion (DOM set_value -> Clipboard+Ctrl+V -> Focus-retry fallback with local canvas pixel-diff!)
    Insert {
        /// Optional target NodeRef (e.g. n_e28@g1.e1) to focus/inspect
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        surface: Option<String>,
        #[arg(long)]
        window: Option<String>,
        /// Insertion mode: insert | append | replace
        #[arg(long, default_value = "insert")]
        mode: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        /// Optional extra pre-keys (comma-separated, e.g. "Return,Return")
        #[arg(long)]
        pre_keys: Option<String>,
        /// Skip local verification (DOM delta / canvas pixel-diff)
        #[arg(long, default_value_t = false)]
        no_verify: bool,
    },
    /// Show phase-level latency telemetry and fallback metrics recorded by autobotd
    Metrics,
    /// Run stdio JSON-RPC 2.0 MCP server adapter
    Mcp,
    /// Run Chrome Native Messaging stdio bridge
    NativeHost {
        /// Optional exact Chrome extension origin allowlist (e.g. chrome-extension://<id>/)
        #[arg(long)]
        allowed_origin: Option<String>,
        /// Trailing arguments passed by Chrome (including caller extension origin)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        chrome_args: Vec<String>,
    },
}

fn main() {
    let cli = Cli::parse();
    let socket = cli.socket.unwrap_or_else(client::default_socket_path);

    let res = match cli.command {
        Commands::Mcp => mcp::run_mcp_stdio(&socket).map(|()| 0),
        Commands::NativeHost {
            allowed_origin,
            chrome_args,
        } => native_host::run_native_host(&socket, allowed_origin.as_deref(), &chrome_args)
            .map(|()| 0),
        cmd => run_cli_command(&socket, cli.json, cli.strict_exit, cmd),
    };

    match res {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

fn run_cli_command(
    socket: &PathBuf,
    as_json: bool,
    strict_exit: bool,
    cmd: Commands,
) -> Result<i32, String> {
    match cmd {
        Commands::Doctor => {
            run_doctor(socket, as_json);
            return Ok(0);
        }
        Commands::Status => {
            let val = client::call_rpc(socket, "ui.status", serde_json::json!({}))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let s: UiStatus = serde_json::from_value(val).map_err(|e| e.to_string())?;
                print!("{}", format::format_status(&s));
            }
        }
        Commands::Windows => {
            let val = client::call_rpc(socket, "ui.windows", serde_json::json!({}))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let w: WindowsResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                print!("{}", format::format_windows(&w));
            }
        }
        Commands::Inspect {
            surface,
            active,
            depth,
            interactive_only,
            include_geometry,
            max_nodes,
        } => {
            let req = InspectRequest {
                surface_id: surface,
                active,
                depth,
                include_geometry,
                interactive_only,
                max_nodes,
            };
            let val = client::call_rpc(socket, "ui.inspect", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let snap: UiSnapshot = serde_json::from_value(val).map_err(|e| e.to_string())?;
                print!("{}", format::format_snapshot(&snap));
            }
        }
        Commands::Find {
            surface,
            within,
            role,
            name,
            fuzzy,
            visible_only,
            enabled_only,
            limit,
            live,
        } => {
            let req = FindRequest {
                locator: SemanticLocator {
                    surface_id: surface,
                    within,
                    role: role.as_deref().map(UiRole::from_loose_str),
                    name,
                    exact_name: !fuzzy,
                    require_visible: visible_only,
                    require_enabled: enabled_only,
                    max_results: limit,
                },
                near_ref: None,
                spatial_relation: None,
                live_dom: live,
            };
            let val = client::call_rpc(socket, "ui.find", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let res: FindResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                print!("{}", format::format_find(&res));
            }
        }
        Commands::Act {
            node_ref,
            action,
            value,
            sensitive,
            expect,
            stable_ms,
            timeout,
            request_id,
        } => {
            let nr = NodeRef::from_str(&node_ref)?;
            let ui_action = match action.as_str() {
                "activate" => UiAction::Activate,
                "focus" => UiAction::Focus,
                "scroll_into_view" => UiAction::ScrollIntoView,
                "set_checked" => {
                    let b = value
                        .as_deref()
                        .ok_or("--value true|false required for set_checked")?
                        .parse::<bool>()
                        .map_err(|_| "--value must be true or false")?;
                    UiAction::SetChecked { checked: b }
                }
                "set_value" => UiAction::SetValue {
                    value: value.ok_or("--value required for set_value")?,
                    sensitive,
                },
                "select_option" => UiAction::SelectOption {
                    value: value.ok_or("--value required for select_option")?,
                },
                "type_text" => UiAction::TypeText {
                    text: value.ok_or("--value required for type_text")?,
                    sensitive,
                },
                "press_key" => UiAction::PressKey {
                    key: value.ok_or("--value required for press_key (e.g. Enter, Escape, Tab)")?,
                },
                other => return Err(format!("Unsupported action '{other}'")),
            };

            let mut postconditions = Vec::new();
            if let Some(exp) = expect {
                let base = parse_expect_expr(&exp)?;
                if let Some(ms) = stable_ms {
                    postconditions.push(Postcondition::StableFor {
                        inner: Box::new(base),
                        stable_ms: ms,
                    });
                } else {
                    postconditions.push(base);
                }
            }

            let req_uuid = match request_id {
                Some(s) => Uuid::parse_str(&s).map_err(|e| e.to_string())?,
                None => Uuid::new_v4(),
            };

            let req = ActionRequest {
                request_id: req_uuid,
                based_on_sequence: None,
                target: ActionTarget::Ref(nr),
                action: ui_action,
                preconditions: vec![],
                postconditions,
                timeout_ms: timeout,
                prefer_physical: false,
                approval: None,
            };

            let val = client::call_rpc(socket, "ui.act", serde_json::to_value(req).unwrap())?;
            let res: ActionResult = serde_json::from_value(val.clone()).map_err(|e| e.to_string())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
                if strict_exit {
                    return Ok(res.status.exit_code());
                }
            } else {
                print!("{}", format::format_action_result(&res));
                return Ok(res.status.exit_code());
            }
        }
        Commands::Wait {
            role,
            name,
            text,
            timeout,
        } => {
            let condition = if let Some(substr) = text {
                Postcondition::TextContains {
                    locator: SemanticLocator {
                        role: role.as_deref().map(UiRole::from_loose_str),
                        name,
                        exact_name: false,
                        max_results: 500,
                        ..Default::default()
                    },
                    substring: substr,
                }
            } else {
                Postcondition::NodeExists {
                    locator: SemanticLocator {
                        role: role.as_deref().map(UiRole::from_loose_str),
                        name,
                        exact_name: true,
                        max_results: 10,
                        ..Default::default()
                    },
                }
            };
            let req = WaitRequest {
                condition,
                timeout_ms: timeout,
            };
            let val = client::call_rpc(socket, "ui.wait", serde_json::to_value(req).unwrap())?;
            println!("{}", serde_json::to_string_pretty(&val).unwrap());
            let status_str = val.get("status").and_then(|s| s.as_str()).unwrap_or("");
            if (!as_json || strict_exit) && status_str != "satisfied" {
                return Ok(4);
            }
        }
        Commands::Diff { since } => {
            let req = DiffRequest {
                from_sequence: since,
            };
            let val = client::call_rpc(socket, "ui.diff", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let d: UiDiff = serde_json::from_value(val).map_err(|e| e.to_string())?;
                print!("{}", format::format_diff(&d));
            }
        }
        Commands::History { limit } => {
            let val = client::call_rpc(socket, "ui.history", serde_json::json!({ "limit": limit }))?;
            println!("{}", serde_json::to_string_pretty(&val).unwrap());
        }
        Commands::Stop => {
            let val = client::call_rpc(socket, "ui.stop", serde_json::json!({}))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let s: StopResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!(
                    "EMERGENCY STOP ACTIVE (seq={}, cancelled_waits={})",
                    s.sequence, s.cancelled_waits
                );
            }
        }
        Commands::Resume => {
            let val = client::call_rpc(socket, "ui.resume", serde_json::json!({}))?;
            println!("{}", serde_json::to_string_pretty(&val).unwrap());
        }
        Commands::View {
            surface,
            region,
            annotate,
        } => {
            let region_ref = match region {
                Some(r) => Some(NodeRef::from_str(&r)?),
                None => None,
            };
            let req = ViewRequest {
                surface_id: surface,
                region_ref,
                annotate,
            };
            let val = client::call_rpc(socket, "ui.view", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let vr: ViewResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!(
                    "VIEW: {} ({}x{}, annotated={}) -> {}",
                    vr.visual.frame_id,
                    vr.visual.width,
                    vr.visual.height,
                    vr.visual.annotated,
                    vr.visual.path
                );
            }
        }
        Commands::TabOpen { url } => {
            let req = TabOpenRequest { url };
            let val = client::call_rpc(socket, "ui.tab_open", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let r: TabOpResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!("TAB_OPEN: ok={} surface={:?} ({})", r.ok, r.surface_id, r.detail);
                if !r.ok { return Ok(4); }
            }
        }
        Commands::TabSwitch { surface_id } => {
            let req = TabSwitchRequest { surface_id };
            let val = client::call_rpc(socket, "ui.tab_switch", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let r: TabOpResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!("TAB_SWITCH: ok={} surface={:?} ({})", r.ok, r.surface_id, r.detail);
                if !r.ok { return Ok(4); }
            }
        }
        Commands::Navigate { surface_id, url } => {
            let req = NavigateRequest { surface_id, url };
            let val = client::call_rpc(socket, "ui.navigate", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let r: TabOpResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!("NAVIGATE: ok={} surface={:?} ({})", r.ok, r.surface_id, r.detail);
                if !r.ok { return Ok(4); }
            }
        }
        Commands::Read { surface_id, max_chars } => {
            let req = ReadPageRequest { surface_id, max_chars };
            let val = client::call_rpc(socket, "ui.read", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let r: ReadPageResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!("TITLE: {}\nURL: {}\nCHARS: {} (truncated={})\n---\n{}", r.title, r.url, r.total_chars, r.truncated, r.text);
            }
        }
        Commands::Hotkey { keys, window, repeat } => {
            let req = HotkeyRequest { window_id: window, keys, repeat };
            let val = client::call_rpc(socket, "ui.hotkey", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let r: InputOpResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!("HOTKEY: ok={} ({})", r.ok, r.detail);
            }
        }
        Commands::Paste { window, text, file, pre_keys } => {
            let body = if let Some(p) = file {
                std::fs::read_to_string(&p).map_err(|e| format!("Failed reading {}: {e}", p.display()))?
            } else if let Some(t) = text {
                t
            } else {
                return Err("Provide either --text or --file for `ui paste`".to_string());
            };
            let pre: Vec<String> = pre_keys
                .map(|s| s.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect())
                .unwrap_or_default();
            let req = PasteRequest { window_id: window, text: body, pre_keys: pre };
            let val = client::call_rpc(socket, "ui.paste", serde_json::to_value(req).unwrap())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let r: InputOpResult = serde_json::from_value(val).map_err(|e| e.to_string())?;
                println!("PASTE: ok={} ({})", r.ok, r.detail);
            }
        }
        Commands::Insert {
            target,
            surface,
            window,
            mode,
            text,
            file,
            pre_keys,
            no_verify,
        } => {
            let body = if let Some(p) = file {
                std::fs::read_to_string(&p)
                    .map_err(|e| format!("Failed reading {}: {e}", p.display()))?
            } else if let Some(t) = text {
                t
            } else {
                return Err("Provide either --text or --file for `ui insert`".to_string());
            };
            let target_ref = match target {
                Some(t) => Some(NodeRef::from_str(&t)?),
                None => None,
            };
            let pre: Vec<String> = pre_keys
                .map(|s| {
                    s.split(',')
                        .map(|k| k.trim().to_string())
                        .filter(|k| !k.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let req = InsertTextRequest {
                surface_id: surface,
                window_id: window,
                target_ref,
                text: body,
                mode,
                pre_keys: pre,
                verify: !no_verify,
            };
            let val = client::call_rpc(socket, "ui.insert", serde_json::to_value(req).unwrap())?;
            let r: InsertTextResult =
                serde_json::from_value(val.clone()).map_err(|e| e.to_string())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
                if strict_exit && !r.ok {
                    return Ok(4);
                }
            } else {
                print!("{}", format::format_insert(&r));
                if !r.ok {
                    return Ok(4);
                }
            }
        }
        Commands::Metrics => {
            let val = client::call_rpc(socket, "ui.metrics", serde_json::json!({}))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                let m: MetricsSummary = serde_json::from_value(val).map_err(|e| e.to_string())?;
                print!("{}", format::format_metrics(&m));
            }
        }
        Commands::Mcp | Commands::NativeHost { .. } => unreachable!(),
    }
    Ok(0)
}

fn run_doctor(socket: &PathBuf, as_json: bool) {
    let no_at_bridge = std::env::var("NO_AT_BRIDGE").ok();
    let display = std::env::var("DISPLAY").ok();
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let home = std::env::var("HOME").unwrap_or_default();
    let nm_manifest = PathBuf::from(&home)
        .join(".config/google-chrome/NativeMessagingHosts/com.autobot.native.json");
    let nm_registered = nm_manifest.exists();
    let daemon_status = client::call_rpc(socket, "ui.status", serde_json::json!({}));

    let report = serde_json::json!({
        "socket_path": socket.display().to_string(),
        "socket_exists": socket.exists(),
        "daemon_reachable": daemon_status.is_ok(),
        "display": display,
        "xdg_session_type": session_type,
        "no_at_bridge_env": no_at_bridge,
        "no_at_bridge_warning": no_at_bridge.as_deref() == Some("1"),
        "chrome_native_host_registered": nm_registered,
        "chrome_native_host_manifest": nm_manifest.display().to_string(),
        "daemon_status": daemon_status.ok(),
    });

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return;
    }

    println!("AUTOBOT DOCTOR");
    println!("  Socket:        {} (exists={})", socket.display(), socket.exists());
    println!("  Daemon:        {}", if report["daemon_reachable"].as_bool().unwrap_or(false) { "REACHABLE" } else { "NOT RUNNING (start with `autobotd --foreground`)" });
    println!("  Display:       {:?} (session={:?})", display, session_type);
    if report["no_at_bridge_warning"].as_bool().unwrap_or(false) {
        println!("  WARNING:       NO_AT_BRIDGE=1 is set in this shell (common in IDE/Electron terminals).");
        println!("                 Unset NO_AT_BRIDGE when launching per-process Option-B GTK3 apps!");
    } else {
        println!("  NO_AT_BRIDGE:  clean (unset or 0)");
    }
    println!("  Chrome Host:   {} ({})", if nm_registered { "REGISTERED" } else { "NOT REGISTERED (optional; run extensions/chrome/install_native_host.sh)" }, nm_manifest.display());
}

fn parse_expect_expr(expr: &str) -> Result<Postcondition, String> {
    if let Some(substr) = expr.strip_prefix("text:") {
        return Ok(Postcondition::TextContains {
            locator: SemanticLocator {
                exact_name: false,
                max_results: 50,
                ..Default::default()
            },
            substring: substr.to_string(),
        });
    }
    if let Some((k, v)) = expr.split_once('=') {
        let val = match v {
            "true" => serde_json::json!(true),
            "false" => serde_json::json!(false),
            other => serde_json::json!(other),
        };
        return Ok(Postcondition::PropertyEquals {
            target: None,
            property: k.trim().to_string(),
            value: val,
        });
    }
    Err(format!(
        "Could not parse --expect '{expr}': use `prop=val` (e.g. checked=true) or `text:<substring>`"
    ))
}
