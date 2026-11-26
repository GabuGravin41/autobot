# AutoBot v2

A local, model-independent computer-use runtime for Linux Mint (X11) built in Rust.

AutoBot v2 explores a narrower, falsifiable engineering hypothesis rather than promising universal autonomous computer use:

> A local execution runtime combining provider-scoped observations, an **Evidence Ledger**, short-lived epoch-bound handles, an **Action Attempt Protocol**, event-driven waits, and explicit **Evidence Levels** (`E0`–`E3`) can make supported browser and desktop interactions measurably safer, more observable, and more repeatable than blind screenshot-and-click loops or naive semantic wrappers.

## Honest Scope & Status

AutoBot v2 targets **L1 (Grounded Interaction)** and **L2 (Verified Short Workflows)** first, with explicit measurement against strong baselines before expanding to L3/L4.

### Implemented in v0.1
- **3-Crate Rust Workspace:**
  - `crates/autobot-protocol`: Evidence Ledger envelopes, `PropertyObs<T>`, `NodeRef` (id + generation + epoch), typed `CoordinateSpace`, `ActionAttempt` lifecycle, Evidence Levels (`E0`–`E3`), `UiDiff`, 4-tier `Policy`, and JSON-RPC 2.0 wire contracts.
  - `crates/autobot-daemon` (`autobotd`): Persistent local daemon over a user-private Unix domain socket (`0700`/`0600` + `SO_PEERCRED`), Evidence Ledger, handle invalidation registry, at-most-once `request_id` journal, event-driven wait engine, policy gates, emergency `ui stop`, X11 (`x11rb` + `XTEST` + cropped `ui view`), per-process AT-SPI2 (`atspi 0.30`), and Chrome browser bridge.
  - `crates/autobot-cli` (`ui`): Single CLI binary providing `ui <cmd>`, `ui native-host` (Chrome Native Messaging bridge), and `ui mcp` (stdio JSON-RPC 2.0 MCP server).
- **Chrome Manifest V3 Extension (`extensions/chrome/`):** Live DOM/ARIA extraction, open Shadow DOM traversal, `WeakMap` handles + `document_epoch`, `el.isConnected` pre-dispatch check, `document.elementFromPoint` occlusion detection, `MutationObserver`, secret redaction.
- **Controlled Evaluation & Perturbation Harness (`benchmarks/`):** Repeatable fixture server + 14 task/perturbation scenarios (rerenders, duplicate labels, modals, async delays, optimistic UI server-rejection revert, Shadow DOM, iframe, opaque canvas) comparing Arm A (Playwright Semantic Baseline) vs. Arm C (AutoBot v2).
- **Native GTK3 Fixture (`fixtures/native-gtk-app/`):** Strictly **Option B (per-process accessibility)** via `ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge` — global Mint `toolkit-accessibility` is never modified.

### Explicitly Deferred (v0.2+)
- Local ML visual perception pipeline (OCR/YOLO/OmniParser detectors) — `ProviderKind::Vision` and `ui view` screenshot/crop hooks exist in the protocol; ML detectors are deferred until semantic failure modes are measured.
- Cross-provider heuristic deduplication (merging Chrome DOM and Chrome AT-SPI nodes).
- Verified skill compilation / trajectory distillation.
- Wayland (`xdg-desktop-portal` + `libei`) and drag-and-drop synthesis.

## Quickstart

```bash
# Build workspace
cargo build --workspace

# Run unit & integration tests
cargo test --workspace

# Start daemon in foreground (uses $XDG_RUNTIME_DIR/autobot/autobot.sock)
cargo run -p autobot-daemon -- --foreground

# Inspect status / windows via CLI
cargo run -p autobot-cli -- status
cargo run -p autobot-cli -- windows
```

See [docs/ARCHITECTURE_AND_ROADMAP.md](docs/ARCHITECTURE_AND_ROADMAP.md) for the full technical design, safety invariants, and long-term phased plan, and [docs/BENCHMARK_RESULTS_v0.1.md](docs/BENCHMARK_RESULTS_v0.1.md) for empirical measurements.
