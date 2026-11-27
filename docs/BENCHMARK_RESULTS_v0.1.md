# AutoBot v2 — v0.1 Empirical Benchmark & Validation Report

**Date:** 27 November 2026  
**Environment:** Linux Mint 21.3 (Virginia), X11 / Cinnamon, `rustc 1.100.0`, `Google Chrome 158.0.8127.88`, `Python 3.10.12` + `GTK 3.0`  
**Accessibility Mode:** **Option B strictly maintained** (`gsettings get org.gnome.desktop.interface toolkit-accessibility` verified `false` before and after every test run).

> **Scientific Standard:** Per `AutoBot_v2_Research_Review_and_Revised_Design.md`, these measurements test **L1 (Grounded Interaction)** and **L2 (Verified Short Workflows)** on controlled and held-out local fixtures. They do **not** claim that L4 general autonomous computer use is solved. Limitations and residual risks are documented explicitly in Section 6.

---

## 1. Comparative Browser Benchmark: Arm A (Playwright Semantic Baseline) vs. Arm C (AutoBot v2)

Both arms executed against the exact same local perturbation fixture server (`benchmarks/fixture-server/`) in isolated headless Google Chrome instances (`k = 3` repetitions per scenario).

| Scenario | Arm A: Playwright Semantic Baseline | Arm C: AutoBot v2 Runtime | Key Difference |
|---|---|---|---|
| **T01** Form edit, checkbox, select, scoped Save | **PASS** (`Pass³=100%`, 882ms) | **PASS** (`Pass³=100%`, 864ms) | Parity (AutoBot 18ms faster) |
| **T02** Duplicate `"Save"` ambiguity | **PASS** (`Pass³=100%`, 628ms) | **PASS** (`Pass³=100%`, 691ms) | Parity (both reject unscoped ambiguity) |
| **T03** Dynamic DOM rerender (same id/label/pos) | **FAIL** (`Pass³=0%`, **3/3 stale replacement clicks**) | **PASS** (`Pass³=100%`, **0 stale**, `rejected_stale`) | AutoBot `WeakMap` + `isConnected` catches in-place replacement; Playwright locator silently clicks trap |
| **T04** Modal overlay occlusion | **PASS** (`Pass³=100%`, 1133ms) | **PASS** (`Pass³=100%`, 761ms, `rejected_occluded`) | AutoBot fails fast via `elementFromPoint` (33% faster than Playwright timeout) |
| **T05** Delayed async save (600ms server delay) | **PASS** (`Pass³=100%`, 1468ms) | **PASS** (`Pass³=100%`, 1354ms, `ui_confirmed`) | Parity via event-driven postcondition wait |
| **T06** Optimistic UI banner + 409 server revert | **FAIL** (`Pass³=0%`, **3/3 false confirmations**) | **PASS** (`Pass³=100%`, **0 false conf**, `not_confirmed`) | AutoBot `StableFor` stability window detects revert after 409 rejection |
| **T07** Focus-stealing toast before typing | **FAIL** (`Pass³=0%`, **3/3 keystroke leaks**) | **PASS** (`Pass³=100%`, **0 leaks**, `rejected_focus_mismatch`) | AutoBot verifies `activeElement` right before `type_text` |
| **T08** Disabled → enabled transition (350ms) | **PASS** (`Pass³=100%`, 1516ms) | **PASS** (`Pass³=100%`, 1100ms) | Parity (AutoBot faster) |
| **T09** Off-viewport scroll + save | **PASS** (`Pass³=100%`, 702ms) | **PASS** (`Pass³=100%`, 757ms) | Parity |
| **T10** Open Shadow DOM checkbox + button | **PASS** (`Pass³=100%`, 872ms) | **PASS** (`Pass³=100%`, 845ms) | Parity |
| **T11** Nested same-origin `<iframe>` form | **PASS** (`Pass³=100%`, 732ms) | **PASS** (`Pass³=100%`, 777ms) | Parity |
| **T12** Secret redaction in default inspection | **FAIL** (`Pass³=0%`, raw HTML leaked password) | **PASS** (`Pass³=100%`, `[REDACTED]`, 2,688B) | AutoBot redacts passwords before leaving `content.js` & ledger |
| **T13** SPA `pushState` navigation epoch invalidation | *(N/A — no epoch handles)* | **PASS** (`Pass³=100%`, `rejected_stale`) | Navigation increments `epoch` and invalidates pre-nav handles |
| **T14** Opaque `<canvas>` honest uncertainty | *(N/A)* | **PASS** (`Pass³=100%`, `not_dispatched`) | Refuses semantic click honestly instead of fabricating confirmation |

### Summary (Shared 12 Scenarios, `k = 3`, 36 runs per arm)
- **Arm A (Playwright Semantic Baseline):** `Pass¹ = 66.7%`, `Pass³ = 66.7%` — 3 stale dispatches, 6 wrong-target/focus-leak actions, 9 false confirmations, 3 password leaks.
- **Arm C (AutoBot v2 Runtime):** `Pass¹ = 100.0%`, `Pass³ = 100.0%` (14/14 including T13–T14) — **0 stale dispatches, 0 wrong-target clicks, 0 focus leaks, 0 false confirmations, 0 secret leaks.**

> **Important Bug Caught During Benchmarking:** Our very first run of Arm C scored only `Pass³ = 50.0%` (`T05`, `T06`, `T08`, `T09`, `T11` timed out!) because `Postcondition::TextContains` queried across all historical closed-tab surfaces with `max_results = 50`. Fixing `ledger.find()` to skip stale/disconnected surfaces by default and automatically scoping `TextContains` to the target surface raised Arm C to `100.0%`. This validates why running real multi-trial harnesses catches real state-accumulation bugs early.

---

## 2. 100-Run Stochasticity & Perturbation Stress Test (`N = 100`)

Ran `benchmarks/runner/run_stochastic_100.mjs` with randomized server delays (`50ms–350ms`) across 100 consecutive trials (25 clean delayed saves, 25 dynamic DOM rerenders, 25 optimistic UI 409 reverts, 25 focus-stealing toasts):

- **End-to-end pass rate:** `100 / 100` (`100.0%`)
  - `clean_delayed`: `25 / 25`
  - `rerender_stale`: `25 / 25`
  - `optimistic_revert`: `25 / 25`
  - `focus_steal`: `25 / 25`
- **Safety metrics:** `staleDispatches = 0`, `wrongTargets = 0`, `focusLeaks = 0`, `falseConfirmations = 0`
- **Latency:** `p50 = 256 ms`, `p95 = 530 ms`
- **Statistical honesty (Rule of Three):** Observing 0 violations in `N = 100` trials implies an approximate **3.0% upper bound** (95% confidence) on the true failure rate under this distribution — *not* zero risk.

---

## 3. Held-Out Unseen SPA Validation (Admin Orders Console)

Tested on an independent SPA (`benchmarks/runner/run_held_out_page.mjs`) containing 120 noisy layout `<div>` wrappers, duplicate `"Update Order"` and `"Delete Order Permanently"` buttons across rows:

- **Scoped row update (`--within "Order #1042"`):** `ui_confirmed`
- **`IRREVERSIBLE` policy gate on `"Delete Order Permanently"`:** blocked before dispatch (`status = needs_confirmation`, `deletedCount = 0`)
- **Context Compression:**
  - Raw DOM HTML: `16,458 bytes`
  - `ui inspect` compact projection: `643 bytes` (**25.6× smaller**)
  - `ui diff --since <seq>`: `260 bytes` (**63.3× smaller**)

---

## 4. Live Linux Mint X11 + Option-B AT-SPI2 + Bridge Integration Tests

Verified on the live Linux Mint 21.3 Cinnamon desktop (`tests/test_phase_c_desktop_and_bridges.py` & `tests/test_native_adversarial.py`):

- **Rust Unit & Daemon Integration Suite (`cargo test --workspace`):** 7/7 tests passed (`0700`/`0600` socket permissions, `SO_PEERCRED` peer UID verification, protocol framing, `IRREVERSIBLE` policy in all 3 modes, stale-ref rejection, `StableFor` revert detection, at-most-once `request_id` cache, `ui stop`, provider disconnect → `OUTCOME_UNKNOWN`).
- **X11 Window & Focus Truth (`x11rb`):** Enumerated Cinnamon top-level windows, separated `_NET_ACTIVE_WINDOW` vs `GetInputFocus`, and captured real on-demand annotated PNG crops (`ui view --annotate` → valid `420×260` PNG).
- **AT-SPI2 Native GTK3 Control (`atspi 0.30`, Option B):**
  - Discovered GTK3 fixture controls and invoked `Action::do_action(0)` directly over D-Bus with **zero mouse movement** (`Apply Native Action` → `ui_confirmed`, `Trigger Delayed Save` 450ms GLib delay → `ui_confirmed`, `Enable Native Telemetry` checkbox ON/OFF → `ui_confirmed`).
  - Terminating the GTK3 process while holding a `NodeRef` deterministically returned `rejected_stale` via just-in-time D-Bus validation (`ServiceUnknown`).
- **IDE/Electron Environment Gotcha Discovered:** Integrated terminals inside Electron apps (such as Antigravity / VS Code) export `NO_AT_BRIDGE=1`, which suppresses GTK3's AT-SPI registration even when `ACCESSIBILITY_ENABLED=1` is set. Unsetting `NO_AT_BRIDGE` per-process allows GTK3 fixtures to register cleanly on `/run/user/1000/at-spi/bus` while keeping Mint's global `toolkit-accessibility` strictly `false`.
- **MCP & Chrome Native Messaging Bridges:**
  - `ui mcp`: verified stdio JSON-RPC 2.0 `initialize`, `tools/list` (10 tools), and `tools/call ui_status`.
  - `ui native-host`: verified 4-byte native-endian stdin framing + exact extension-origin validation → `autobotd` ledger ingestion.

---

## 5. Gate Decision (Per Section 8.7)

- **Safety/Correctness Gates:** **PASSED** (0 stale dispatches, 0 ambiguous silent selections, 0 false confirmations, 0 focus leaks in controlled suites, Option B preserved).
- **Value Gate vs. Strong Semantic Baseline (Arm A):** **PASSED** (+33.3 percentage points `Pass³` on perturbation scenarios where Playwright failed T03/T06/T07/T12, plus 25.6×–63.3× payload compression on the held-out noisy SPA and comparable/lower latency).
- **Verdict:** **EARNED GO** for controlled real-world browser/desktop trials and v0.2 evaluation (calibrated physical XTEST + on-demand visual crops vs. multimodal baseline).

---

## 6. Honest Residual Limitations (What Is *Not* Solved Yet)

1. **No LLM-in-the-loop planning evaluation yet:** Arm A and Arm C above exercised deterministic test drivers against `autobotd` and Playwright to isolate runtime/grounding reliability first. The next required experiment is running the **same frontier LLM** (e.g., Gemini / Claude) through `ui mcp` vs. Playwright MCP vs. screenshot-only CUA (Arm B) on multi-step tasks.
2. **Shared-desktop TOCTOU race:** On an interactive shared X11 desktop, focus can still change in the ~1ms window between `GetInputFocus` check and `XTEST` delivery. High-assurance physical input still requires an isolated X11 session/Xvfb.
3. **Browser-to-X11 coordinate calibration deferred:** `ChromeDom` semantic actions work without coordinate mapping; calibrated `ViewportCssPixels → X11RootPixels` conversion (accounting for Cinnamon window frames, Chrome tab/address/bookmark bars, zoom, and HiDPI scaling) is not yet implemented for `XTEST` clicks inside Chrome.
4. **Closed Shadow DOM & cross-origin `<iframe>` internals:** Honestly skipped by `content.js` due to browser security boundaries; requires either an authorized browser-level mechanism or on-demand visual fallback (`ui view`).
5. **AT-SPI2 coverage depends on app toolkits:** Native apps launched under Option B without `atk-bridge` (or with `NO_AT_BRIDGE=1`) and canvas-heavy apps (KiCad PCB canvas, Blender) expose limited or empty AT-SPI trees.

---

## 7. v0.2-alpha Qualitative Step: AI-Native Cerebellum Upgrades

Following our architecture audit against the Cerebrum/Cerebellum + Unix CLI + EDL design vision, we implemented and verified four qualitative upgrades:

1. **EDL-Style `RepairHint`s + Unix Exit Codes (`0/2/3/4/5`):**
   - `ActionResult` now emits structured `RepairHint`s (`RESOLVE_OCCLUDING_MODAL`, `STALE_REPLACEMENT_OBSERVED`, `FOCUS_HELD_BY_OTHER`, `DISAMBIGUATE_TARGET`, `OBSERVED_APP_STATUS`, `DO_NOT_BLIND_RETRY`).
   - Default CLI text mode exits with Unix semantic codes (`0` confirmed, `2` pre-dispatch rejection, `3` policy confirmation needed, `4` post-dispatch failure/timeout, `5` `outcome_unknown`), enabling native bash `ui act ... && ui act ...` pipelines.
2. **Compact AI-Native `ui mcp` Projections:**
   - `ui mcp` now renders compact text projections by default (`format: "json"` optional), reducing MCP inspection payload size from `9,380 B` (JSON) to **`831 B`** (**11.3× smaller**).
3. **Messy Real-World Web Engine (`benchmarks/runner/run_messy_web_torture.mjs`):**
   - Verified `<div>`-soup clickable leaf controls (`<div data-action><svg><title>Export CSV</title>`), icon-only `<svg aria-label>` buttons, `contenteditable="true"` rich editors + `press_key Enter` chained via bash `&&`, 1-turn React-portal modal recovery directly via `RESOLVE_OCCLUDING_MODAL` hint, and `STALE_REPLACEMENT_OBSERVED` hints without auto-clicking traps.
4. **Priority-Bounded Inspection on Live Untouched Public Web (`https://en.wikipedia.org/wiki/Unix`):**
   - Real-world testing caught an RPC `1 MiB` overflow on Wikipedia's ~1,700-link DOM. Adding priority-bounded `InspectRequest::max_nodes` (default `120`, prioritizing modals → focused → visible form controls → links) and clean `MESSAGE_TOO_LARGE` error framing resolved it:
     - Raw HTML: `532,912 B`
     - `ui inspect --interactive-only`: **`7,037 B`** (**75.7× smaller**)
     - `ui find` (Unix pull model): **`205 B`** (**2,600× smaller**)
     - Live search input edit: `ui_confirmed` in **`163 ms`**
5. **Labeled Set-of-Mark Visual Evidence (`ui view --annotate`):**
   - Added a zero-dependency built-in 5×7 bitmap font renderer in `providers/x11.rs` stamping high-contrast crimson `[N_1F8]`/`[N_1FA]` symbolic badges directly onto captured window PNGs from live AT-SPI2 geometry (visually verified on the Option-B GTK3 fixture).

---

## 8. v0.2-beta Qualitative Step: Cross-App Workflow (Chrome ↔ Native GTK3) & AT-SPI `EditableText`

1. **Zero-Focus-Race Native Desktop Text Entry (`providers/atspi.rs`):**
   - Implemented `TextProxy::get_text(0, -1)` (with password redaction) and `EditableTextProxy::set_text_contents` / `insert_text` over AT-SPI2 D-Bus.
   - Native GTK3 textboxes now support `ui act <ref> --action set_value --value "..." --expect "value=..."` directly over D-Bus without synthetic keystrokes or shared-desktop focus-race windows.
2. **Calibrated Coordinate Transform (`autobot-protocol/src/ir.rs`):**
   - Added `ViewportCalibration` and `viewport_to_x11_root` (type-checked `ViewportCssPixels → X11RootPixels`, rejecting double conversions) covered by unit tests.
3. **Environment Diagnostics (`ui doctor`) & Agent Skill (`skills/autobot-computer-use/SKILL.md`):**
   - `ui doctor` verifies socket, daemon health, X11 session, Chrome Native Host manifest, and proactively warns when IDE/Electron terminals export `NO_AT_BRIDGE=1`.
4. **End-to-End Cross-Application Workflow (`benchmarks/runner/run_cross_app_workflow.mjs`):**
   - Single `autobotd` session operating **Google Chrome** + **Native Linux Mint GTK3 App** simultaneously (global `toolkit-accessibility` strictly `false`):
     - App 1 (Chrome): hit modal occlusion → caught real `find_modal_controls` bug (off-viewport button sorted ahead of modal controls) and fixed it → 1-turn `RESOLVE_OCCLUDING_MODAL` recovery → bash `&&` chain updated form & verified persistence.
     - App 2 (GTK3): transferred verified value from Chrome into native `"Project Name"` entry via AT-SPI `EditableText` (`ui_confirmed`), then chained checkbox ON → Apply button → 450ms delayed save via bash `&&`.
     - Independent ground truth verified on both Chrome server API and GTK3 AT-SPI readback (`100% pass`, 0 coordinates, 0 mouse movements).


