# AutoBot v2 — Unified Architecture, Invariants & Long-Term Roadmap

**Version:** 0.2 (Merged Baseline: Technical Spec v0.1 + Gemini Neon Lean Workspace + Research Review v0.2)  
**Target Platform:** Linux Mint 21.3+ (X11 / Cinnamon)  
**Accessibility Policy:** **Option B strictly enforced** — per-process accessibility (`ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge` / `QT_ACCESSIBILITY=1`) for test apps and opted-in processes; global `org.gnome.desktop.interface toolkit-accessibility` is **never** automatically enabled.

---

## 1. Falsifiable Thesis & Capability Levels

Computer-use reliability is not solved by a single trick. OSWorld 2.0 (Nov 2026: 44.33% binary full-task completion vs. 77.67% partial) and repeated-run reliability studies (Pass¹ 70.2% → Pass³ 61.2%) demonstrate that long-horizon failures stem from verification/feedback gaps (~39%), planning (~35%), and grounding/state loss (~14%), alongside benchmark evaluator noise.

Therefore, AutoBot v2 does **not** claim to solve L4 general autonomous computer use. It targets **L1 (Grounded Interaction)** and **L2 (Verified Short Workflows)** first, earning further investment only through controlled empirical comparison against strong baselines:

| Level | Scope | AutoBot v2 Target |
|---|---|---|
| **L0** | OS primitives (windows, focus, input, crops) | Built & tested in v0.1 |
| **L1** | Grounded semantic interaction with epoch/generation identity | **Primary v0.1 target** |
| **L2** | Verified short workflows with explicit evidence levels (`E0`–`E3`) | **Primary v0.1 target** |
| **L3** | Unfamiliar apps via hybrid on-demand visual evidence + app adapters | v0.2–v0.3 (gated on v0.1 results) |
| **L4** | Multi-hour multi-app autonomous workflows | Out of scope for runtime alone (requires agent planning + memory) |

---

## 2. Core Architectural Shifts (Incorporated from Research Review v0.2)

1. **Evidence Ledger > Universal Ontology:** Instead of forcing Chrome DOM, AT-SPI2, X11, and Vision into one merged scene graph on Day 1, AutoBot stores **provider-scoped observations** wrapped in a common `EvidenceEnvelope` (`provider`, `surface_id`, `epoch`, `sequence`, `observed_at_monotonic_ns`, `freshness`) and projects compact, task-scoped views for the LLM. Cross-provider deduplication is explicitly deferred; Chrome Extension owns web page viewports, AT-SPI2 owns native desktop widgets (explicitly skipping Chrome web-content subtrees), and X11 owns window/focus truth.
2. **Action Attempt Protocol > "ACID GUI Transactions":** GUI actions cannot generally be rolled back and acknowledgements can drop after a side effect already occurred. AutoBot implements an honest **Action Attempt Lifecycle**:
   `CREATED → RESOLVING → VALIDATING → READY_TO_DISPATCH → DISPATCH_STARTED → WAITING_FOR_EVIDENCE → EVALUATING_POSTCONDITIONS`
   - Deduplicates local RPC retries via an at-most-once `request_id` journal.
   - Never automatically retries after `OUTCOME_UNKNOWN`; forces fresh inspection/reconciliation first.
3. **Explicit Evidence Levels (Never Fabricate `VERIFIED`):**
   - `E0_DISPATCH_ACK`: Adapter accepted/delivered the input (does **not** prove UI or app change).
   - `E1_UI_CONFIRMED`: Fresh UI observation matches expected postcondition (e.g., DOM/AT-SPI state updated).
   - `E2_EFFECT_CONFIRMED`: Authoritative application state confirms persistence (e.g., reload/API/non-optimistic server ack).
   - `E3_EXTERNAL_CONFIRMED`: Downstream external receipt confirmed.
   - Quiescence (silence for N ms) is **never** promoted to `UI_CONFIRMED` or `EFFECT_CONFIRMED`.
4. **Honest Focus & TOCTOU Model:** X11 `_NET_ACTIVE_WINDOW` and `GetInputFocus` are tracked separately and checked immediately before keyboard/physical dispatch. We explicitly acknowledge that on a shared desktop a time-of-check/time-of-use race still exists; high-assurance automation belongs in an isolated desktop/display session.
5. **Visual Evidence & Spatial Relations Without Bloat:**
   - Visual capture (`ui view --surface <id> [--region <ref>] [--annotate]`) is strictly **pull-based / on-demand** (zero continuous background CV burning laptop CPU).
   - `SpatialRelation` (`Inside`, `Above`, `Below`, `LeftOf`, `RightOf`, `Overlaps`, `Near`, `AlignedWith`) is computed **lazily on demand** from internal `Rect`s rather than stored as $O(N^2)$ graph edges.
   - `CoordinateSpace` (`X11RootPixels` vs `ViewportCssPixels`) is type-checked to prevent coordinate-space confusion.

---

## 3. Non-Negotiable Safety & Correctness Invariants

1. **No false confirmation:** Never report `UI_CONFIRMED` or `EFFECT_CONFIRMED` without fresh supporting postcondition evidence.
2. **No stale-target substitution:** A `NodeRef` whose `generation` or `document_epoch` is invalidated is deterministically rejected (`REJECTED_STALE`); never rebind silently.
3. **No blind retry on `OUTCOME_UNKNOWN`:** If transport drops across the dispatch boundary, require inspection before any new attempt.
4. **No unintended keyboard delivery:** Text entry requires verified active top-level window + verified target focus (checked immediately prior to dispatch).
5. **Explicit uncertainty:** Missing properties are `Unknown` / `NotExposed` / `Redacted` / `Stale` — never silently coerced to `false`.
6. **Secret redaction by default:** Password, OTP, and sensitive values are redacted before leaving the provider boundary and excluded from projections, logs, and history.
7. **User-scoped security:** Daemon runs unprivileged as the logged-in user; Unix socket at `$XDG_RUNTIME_DIR/autobot/autobot.sock` (`0700` dir, `0600` socket, `SO_PEERCRED` peer UID verification, 1 MiB message cap).
8. **Human-gated `IRREVERSIBLE` policy:** Destructive/irreversible actions always return `NEEDS_CONFIRMATION` across all policy modes (`strict`, `balanced`, `trusted`); LLMs cannot self-mint approval tokens.
9. **Emergency stop (`ui stop`):** Immediately halts new dispatches, cancels active waits, and marks uncertain in-flight dispatches as `OUTCOME_UNKNOWN`.
10. **Option B accessibility discipline:** Never flip global Linux Mint `toolkit-accessibility`.

---

## 4. Lean 3-Crate Workspace Layout

```text
autobot/
├── Cargo.toml
├── crates/
│   ├── autobot-protocol/       # Shared IR, Evidence Ledger types, Action Attempt Protocol, RPC, Policy (zero OS deps)
│   ├── autobot-daemon/         # Persistent `autobotd`: Unix socket RPC, ledger, executor, waits, x11, atspi, chrome, vision stub
│   └── autobot-cli/            # Single `ui` binary: CLI + `ui native-host` (Chrome) + `ui mcp` (stdio MCP server)
├── extensions/
│   └── chrome/                 # Manifest V3 extension (background.js, content.js, native host installer)
├── fixtures/
│   └── native-gtk-app/         # Controlled GTK3 fixture app (launched strictly with per-process Option B env vars)
├── benchmarks/
│   ├── fixture-server/         # Local SPA + authoritative server-state API + 14 perturbation scenarios
│   └── runner/                 # Comparative multi-run harness (Arm A Playwright Baseline vs Arm C AutoBot v2)
└── docs/
    ├── ARCHITECTURE_AND_ROADMAP.md
    └── BENCHMARK_RESULTS_v0.1.md
```

---

## 5. Long-Term Phased Roadmap & Go/No-Go Gates

### Phase A — Controlled Evaluation & Perturbation Harness (First)
- Build local SPA fixture server with independent machine-checkable ground-truth state (`/api/state`, `/api/reset`) and 14 realistic perturbation templates (dynamic rerender, duplicate labels, modal occlusion, async delay, SPA navigation, off-viewport scroll, disabled transition, optimistic-UI server-rejection revert, Shadow DOM, iframe, opaque canvas, mid-action removal).
- Run **Arm A (Strong Semantic Baseline — Playwright)** across repeated trials (`Pass¹`, `Pass³`, `Pass¹⁰`) to establish honest baseline failure modes and metrics.
- **Gate A:** Reproducible baseline metrics and failure traces recorded.

### Phase B — Browser-First AutoBot Vertical Slice (`autobot-protocol`, `autobot-daemon`, `autobot-cli`, Chrome MV3)
- Implement Evidence Ledger, `HandleRegistry`, Action Attempt Protocol, `request_id` at-most-once cache, event-driven wait engine, policy engine, emergency `ui stop`, Unix socket RPC, CLI, `ui native-host`, `ui mcp`, and Chrome MV3 extension.
- Run **Arm C (AutoBot v2)** against the exact same fixture & perturbation suite in an isolated Chrome test profile.
- **Gate B (Investment Decision):**
  - 0 stale handles dispatched in invalidation suite.
  - 0 ambiguous targets silently clicked.
  - 0 `EFFECT_CONFIRMED` false confirmations (including catching optimistic UI reverts).
  - Measurable reduction (target ≥20% relative reduction) in avoidable interaction failures under perturbations vs. Arm A, without prohibitive latency/token overhead.

### Phase C — Linux Mint Desktop Providers (X11 + Option-B AT-SPI2)
- Implement `providers/x11.rs` (`x11rb` EWMH windows, separate active window vs keyboard focus, opt-in cropped `ui view` capture, gated `XTEST` input).
- Implement `providers/atspi.rs` (`atspi 0.30`, skipping Chrome web subtrees, bounded traversal, just-in-time D-Bus validation, accessible `Action` execution).
- Verify live against `fixtures/native-gtk-app/app.py` launched strictly under Option B (`ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge`).
- **Gate C:** Same external `ui` / MCP contract operates both Chrome web pages and native GTK3 widgets with verified postconditions and focus-steal protection.

### Phase D — On-Demand Visual Evidence & Hybrid Fallback (v0.2, Gated on Phase B/C)
- Add annotated Set-of-Mark crops (`ui view --annotate`) using existing semantic boxes first, then benchmark whether pluggable local OCR/icon detection (`ProviderKind::Vision`) beats simply handing cropped regions to a frontier multimodal model.
- Build coordinate calibration harness for Cinnamon window decorations + Chrome chrome height + DPI scaling before enabling XTEST fallback inside browser viewports.

### Phase E — Application-Specific Adapters & Verified Skills (v0.3–v1.0, Gated on Phase D)
- Add high-value V4 native adapters (e.g., KiCad board/IPC model, LibreOffice UNO, VS Code) where domain truth matters more than pixels.
- Introduce parameterized, replay-verified semantic skills only after base primitives hit repeated-run consistency targets (`Pass³` / `Pass¹⁰`).
- Add Wayland adapter (`xdg-desktop-portal` RemoteDesktop + `libei`) when Linux Mint transitions to Wayland.
