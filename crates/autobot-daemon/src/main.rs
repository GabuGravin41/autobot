use autobot_daemon::server::{
    bind_secure_unix_socket, build_daemon_state, default_socket_path, run_unix_server,
};
use autobot_protocol::policy::PolicyMode;
use clap::{Parser, ValueEnum};
use std::path::PathBuf;
use tracing::info;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPolicyMode {
    Strict,
    Balanced,
    Trusted,
}

impl From<CliPolicyMode> for PolicyMode {
    fn from(m: CliPolicyMode) -> Self {
        match m {
            CliPolicyMode::Strict => PolicyMode::Strict,
            CliPolicyMode::Balanced => PolicyMode::Balanced,
            CliPolicyMode::Trusted => PolicyMode::Trusted,
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "autobotd", about = "AutoBot v2 local computer-use runtime daemon")]
struct Args {
    /// Run in foreground (always logs to stderr)
    #[arg(long, default_value_t = true)]
    foreground: bool,

    /// Unix socket path (defaults to $XDG_RUNTIME_DIR/autobot/autobot.sock)
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Optional local WebSocket port for Chrome bridge (0 = ephemeral, omit to disable)
    #[arg(long, default_value_t = 9229)]
    chrome_ws_port: u16,

    /// Disable X11 provider (useful for headless protocol tests)
    #[arg(long, default_value_t = false)]
    no_x11: bool,

    /// Disable AT-SPI2 provider
    #[arg(long, default_value_t = false)]
    no_atspi: bool,

    /// Governance policy mode
    #[arg(long, value_enum, default_value_t = CliPolicyMode::Balanced)]
    policy_mode: CliPolicyMode,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let socket_path = args.socket.unwrap_or_else(default_socket_path);
    let views_dir = socket_path
        .parent()
        .map(|p| p.join("views"))
        .unwrap_or_else(|| PathBuf::from("/tmp/autobot-views"));

    let listener = bind_secure_unix_socket(&socket_path)?;
    let state = build_daemon_state(
        args.policy_mode.into(),
        Some(args.chrome_ws_port),
        !args.no_x11,
        !args.no_atspi,
        views_dir,
    )
    .await;

    info!(
        socket = %socket_path.display(),
        ws_port = ?state.chrome.ws_port().await,
        "autobotd ready"
    );

    tokio::select! {
        _ = run_unix_server(listener, state) => {},
        _ = tokio::signal::ctrl_c() => {
            info!("autobotd shutting down on SIGINT");
        }
    }

    let _ = std::fs::remove_file(&socket_path);
    Ok(())
}
