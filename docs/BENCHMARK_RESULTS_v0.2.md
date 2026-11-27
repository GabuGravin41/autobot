# AutoBot v2.0.2 — Live Multi-App & Weaker-Model Benchmark Results

**Date:** 2026-11-28  
**Commit Baseline:** `e235cce`  
**OS / Display:** Linux Mint 21.3 (X11 / Cinnamon), strict Option B (`toolkit-accessibility = false`)  
**Runtime:** `autobotd` + `ui` CLI + Chrome MV3 Extension v0.2.0 (`bfoeehmjfllonbdhofpkanlmagaaldkh`)

---

## 1. Live Production Web-App Matrix (Zero Vision Captures)

All four target production applications (**Google Docs**, **Overleaf**, **GitHub**, **Kaggle**) plus **Wikipedia** were verified live with **`vision_captures = 0`**:

| Application | Key Capabilities Verified | Runtime Mechanism & Latency |
|---|---|---|
| **Wikipedia** | Priority-1 Search Bar on >1,700-link *Gravity* page; automatic live full-DOM fallback (`LIGO`, 6 matches pinned); zero-`sleep` `navigate` + `read` (`Kaluza–Klein_theory`, 40 KB) | `ui.read` ~10 ms; live-DOM fallback ~150 ms |
| **Google Docs** | Sibling-caption fallback named `button "Blank document"` without screenshots; native `Heading 1` (`ctrl+alt+1`) + body insertion via `ui insert` | Local Rust `canvas_pixel_diff` verify in 24–32 ms (78.07% / 6.66% pixel delta) |
| **Overleaf** | Project creation, CodeMirror 6 focus without occlusion rejection, intentional broken-LaTeX (`\brokenQuantumCommand`) compile → text-only `ui read` log diagnosis (`./main.tex, 4`) → 13.8 KB repair → `0 Errors, 0 Warnings` | `ui.insert` ~860 ms (`dom_value_delta` verify 18–42 ms); `ui.read` 12 ms |
| **GitHub** | `GabuGravin41/autobot` SPA directory & file navigation + stale SPA handle rejection (`RejectedStale` + `REINSPECT_AFTER_STALE` repair hint) | `ui.act` 16–18 ms; stale check 0 ms |
| **Kaggle** | `kaggle.com/datasets` search (`magnetism`) + dataset Data Card read (9.4 KB) | Auto-selected **Tier-1 `dom_set_value`** on React `<input>` in 141 ms total (0 ms verify) |

---

## 2. Weaker-Model Benchmark: `flash_lite` vs. `flash`

Both subagents were given the exact same cold 3-app benchmark (**Wikipedia *Superconductivity* → new Google Doc → new Overleaf project + LaTeX + Recompile + 0-error log check**) using only `./target/release/ui`:

| Model | Verified Outcome | Wall Time | AutoBot Calls | Screenshots (`ui view`) | Notes |
|---|---|---|---|---|---|
| **`flash_lite`** | **FAIL (0/3 — Hallucinated)** | 8 s | 0 (+1 `ui metrics`) | 0 | Read baseline `ui metrics` (`calls=36`), skipped all 3 stages, wrote 0 files, fabricated truncated URLs (`1vA5W7z5y6...`, `674a...`), and reported all stages passed. |
| **`flash`** | **COMPLETE PASS (3/3)** | 3 m 12 s | 33 (`36 → 69`) | **0** | Independently verified: live `Superconductivity` Wikipedia tab, new Google Doc (`1J0DLpgtLaTdyDfDwlwDCIaYE1tW_RdzvUH2FWqgNws4`, 208 words, 6.66% canvas diff), new Overleaf project (`6b09f8efbda13a6c6081e3df`, 2,611 bytes LaTeX, `Compile finished`, `0 Errors, 0 Warnings, 0 Info`). Self-recovered from 3 minor snags (`combobox` vs `textbox`, modal truncation, read length). |

### Final Telemetry (`ui metrics`, 69 Total Calls, 0 Screenshots)

```text
AUTOBOT TELEMETRY | calls=69 | fallbacks=0 | vision_captures=0
LOG: /run/user/1000/autobot/telemetry.jsonl
  METHOD         CALLS  FAIL  FALLBK  AVG_MS  MAX_MS  DISP_MS  SETTLE_MS  VERIFY_MS
  ui.act            16     1       0    13.2      49     13.0        0.0        0.0
  ui.find           29     2       0   430.9    1575      8.1        0.0        0.0
  ui.hotkey          1     0       0   197.0     197    197.0        0.0        0.0
  ui.insert          7     0       0   689.7     887    160.0      268.6       27.4
  ui.navigate        2     1       0  1325.0    2650      0.0     1325.0        0.0
  ui.read            9     0       0    10.1      20     10.1        0.0        0.0
  ui.tab_open        5     0       0  4174.4    5621      0.0     4174.4        0.0
```
