# AutoBot v2 — Live 6-Stage Autonomous Computer Use Benchmark Report

**Date:** 2026-11-27  
**Environment:** Linux Mint 21.3 (X11 / Cinnamon), Rust `autobotd` + `ui` CLI + Chrome MV3 Extension (`bfoeehmjfllonbdhofpkanlmagaaldkh`)  
**Accessibility Invariant:** Option B strictly preserved (`gsettings get org.gnome.desktop.interface toolkit-accessibility` → `false`)  
**Browser Profile:** Persistent dedicated test profile (`~/.config/autobot-chrome-test`, X11 window `w_0x04c00003`)

## Overall Outcome

**COMPLETE SUCCESS (6 / 6 stages passed and independently verified).**

All six stages were executed live through the graphical Chrome interface across **Wikipedia**, **Google Docs**, and **Overleaf**, producing:
1. A live multi-section Google Docs research document:  
   `https://docs.google.com/document/d/19Uq2oIeEoJOmRKdL8uRc00otmjmTMABZ4IRTUlkGLuQ/edit?tab=t.0`
2. A live Overleaf LaTeX project (`Magnetism and Gravity Research`):  
   `https://www.overleaf.com/project/6b09e5c40f60e25fffd8f743`
3. A cleanly compiled (0 errors, 0 warnings) 5-page academic PDF downloaded directly through Overleaf's UI:  
   `/home/lindah/Downloads/Downloads/Magnetism_and_Gravity_Research.pdf` (207,561 bytes, `pdfTeX-1.40.29`, A4, 5 pages).

---

## Stage-by-Stage Report

### Stage 1: Browser Navigation and Document Creation
- **Status:** **SUCCEEDED**
- **Operations Performed:**
  1. Opened Wikipedia (`https://en.wikipedia.org/wiki/Main_Page`) in Tab 1 (`tab_40118455`).
  2. Located and activated Wikipedia's collapsed Vector 2022 search toggle (`link "Search Wikipedia [alt-f]"`), typed `"Magnetism"`, and submitted the search.
  3. Read `https://en.wikipedia.org/wiki/Magnetism` via `ui read`, including the *"Quantum-mechanical origin of magnetism"* section (Bohr–Van Leeuwen theorem, Heitler–London 1927 exchange symmetry, spin singlet/triplet wavefunctions, Heisenberg 1928 exchange model, exchange vs. magnetic dipole-dipole ratio of 100–1000×, and $\mathrm{O}_2$ $\pi$-orbital paramagnetism).
  4. Opened Tab 2 (`tab_40118456`), navigated to `https://docs.google.com/document/u/0/` (authenticated via persistent profile session).
  5. Captured an on-demand visual check (`ui view`) to disambiguate the Blank Document template card (`n_468@g1.e1`), activated it, and created a new blank Google Docs document.
- **Difficulties Encountered:**
  1. Wikipedia's full DOM snapshot initially exceeded Chrome Native Messaging's 512 KiB frame limit.
  2. Wikipedia's Vector 2022 layout at ~1076px window width collapses the search `<input>` behind an icon toggle link until clicked.
  3. On Google Docs Home, the `"Blank document"` template card is exposed as an unnamed `<div role="button">` (`name: null`) because its label text lives in a sibling DOM node.
- **Recovery / Engineering Fixes:**
  1. Implemented prioritized node budgeting (`MAX_SNAPSHOT_NODES = 350`) in `extensions/chrome/content.js`.
  2. Used semantic toggle activation on Wikipedia and `ui view` + geometry lookup (`x=172, y=124, 120×152`) to target the Blank Document card accurately without guessing.
- **Independent Verification:**
  - Confirmed live document URL `https://docs.google.com/document/d/19Uq2oIeEoJOmRKdL8uRc00otmjmTMABZ4IRTUlkGLuQ/edit?tab=t.0` and active editor surface (`textbox "Document content"`).

---

### Stage 2: Scientific Research and Sequential Document Editing
- **Status:** **SUCCEEDED**
- **Operations Performed:**
  1. Authored a 505-word essay on quantum magnetism grounded directly in the Wikipedia *Magnetism* article and pasted it into Google Docs via `ui paste`.
  2. Visually verified Pages 1–2 rendered cleanly in Google Docs (`view_018666b0.png`).
  3. Switched back to Wikipedia (`tab_40118455`), opened Search, queried `"Gravity"`, and read `https://en.wikipedia.org/wiki/Gravity` (equivalence principle, Galileo/Kepler/Newton, Cavendish, Neptune 1846, Einstein 1915, Eddington 1919, Pound–Rebka 1959, Shapiro 1964, Cygnus X-1 1971, Gravity Probe B 2011, LIGO 2015, Earth surface gravity range 9.780–9.832 m/s², quantum gravity).
  4. Switched back to Google Docs (`tab_40118456`), moved cursor to end of document (`--pre-keys "ctrl+end"`), left 4 blank lines, inserted heading `Gravity`, and appended a 988-word essay with equations and observational milestones.
- **Difficulties Encountered:**
  1. On the very first paste into Google Docs, `XTEST` sent `KeyPress(Control_L)` and `KeyPress(v)` in the same X11 flush with 0 ms spacing, so Chromium's XKB state did not register `Ctrl+V`.
- **Recovery / Engineering Fixes:**
  1. Fixed `X11Provider::send_hotkey` in `crates/autobot-daemon/src/providers/x11.rs` to flush and pause 30 ms / 25 ms / 20 ms around modifier press, key press, and modifier release; rebuilt and restarted `autobotd`. Subsequent pastes into Google Docs and Overleaf succeeded on the first try.
- **Independent Verification:**
  - Visually verified via `ui view` (`view_e44811d3.png`) showing **Page 4 of 4** with the Magnetism section intact at the top and the 4 blank lines + `Gravity` heading + ~988-word section cleanly appended below.

---

### Stage 3: Investigating the Relationship Between Gravity and Magnetism
- **Status:** **SUCCEEDED**
- **Operations Performed:**
  1. Switched to Wikipedia (`tab_40118455`), searched `gravitoelectromagnetism gravity magnetism`, and read both `https://en.wikipedia.org/wiki/Gravitoelectromagnetism` (Heaviside 1893, weak-field Lorentz-force analogue $\mathbf{F}_g = m(\mathbf{E}_g + \mathbf{v} \times 4\mathbf{B}_g)$, spin-2 vs. spin-1 distinction, Gravity Probe B frame-dragging confirmation) and `https://en.wikipedia.org/wiki/Kaluza%E2%80%93Klein_theory` (Kaluza 1921, Klein 1926, 5D metric unification).
  2. Switched to Google Docs (`tab_40118456`), appended blank lines, a clear subheading, and a 216-word scientifically qualified synthesis distinguishing established physics (Einstein–Maxwell stress-energy coupling & weak-field GEM) from theoretical frameworks (Kaluza–Klein, string theory) and speculative claims.
- **Difficulties Encountered:**
  1. Because the Wikipedia *Gravity* page contains >350 links, the 350-node snapshot cap pushed the Vector 2022 search toggle link out of the prioritized snapshot.
  2. Immediately calling `ui read` after navigating to `Kaluza–Klein_theory` returned `Receiving end does not exist` once because `document_idle` had not yet injected the content script.
- **Recovery:**
  1. Navigated directly to Wikipedia's search URL (`https://en.wikipedia.org/w/index.php?search=...`) in Tab 1 to perform the search and open both articles.
  2. Waited 1.5 s for page load completion and retried `ui read`, which succeeded cleanly.
- **Independent Verification:**
  - Visually verified via `ui view` (`view_431b9f95.png`) showing **Page 5 of 5** with all three sections preserved in exact order.

---

### Stage 4: Overleaf Project Creation
- **Status:** **SUCCEEDED**
- **Operations Performed:**
  1. Opened Tab 3 (`tab_40118519`) and navigated to `https://www.overleaf.com/project` (authenticated via persistent profile session).
  2. Activated `New project` → `Blank project`, filled project title `"Magnetism and Gravity Research"` in the modal dialog, and activated `Create`.
- **Difficulties Encountered:** None.
- **Recovery:** Not needed.
- **Independent Verification:**
  - Confirmed live Overleaf project opened at `https://www.overleaf.com/project/6b09e5c40f60e25fffd8f743` with `main.tex` active in the editor.

---

### Stage 5: LaTeX Research Paper Production
- **Status:** **SUCCEEDED**
- **Operations Performed:**
  1. Located Overleaf's CodeMirror 6 editor (`textbox "Source Editor editing"`, `n_e28@g1.e1`).
  2. Authored a complete 13,866-byte LaTeX research paper (`main.tex`) using `geometry`, `amsmath`, `amssymb`, `booktabs`, and `hyperref`, containing Title, Abstract, Introduction, Quantum Magnetism (Bohr–Van Leeuwen, Heitler–London, Heisenberg Hamiltonian), Gravitation & General Relativity (Newtonian gravity, Einstein field equations, geodesic equation, experimental tests), Mathematical Comparison Table (`booktabs`), Established vs. Theoretical/Speculative Relationships (Einstein–Maxwell, GEM, Kaluza–Klein, quantum gravity), Conclusion, and 11 academic & Wikipedia references.
  3. Focused `n_e28@g1.e1` and replaced the default template via `ui paste --window w_0x04c00003 --pre-keys "ctrl+a,BackSpace" --file main.tex`.
- **Difficulties Encountered:** None.
- **Recovery:** Not needed.
- **Independent Verification:**
  - Verified editor content updated to the full LaTeX source and Overleaf's File Outline populated all sections (`Introduction`, `Magnetism ...`, `Gravity and ...`, `Mathematic...`, `Conclusion`).

---

### Stage 6: Compilation and PDF Export
- **Status:** **SUCCEEDED**
- **Operations Performed:**
  1. Located `button "Recompile"` (`n_e17@g1.e1`) and activated it via `ui act`.
  2. Waited for compilation to complete and captured a visual inspection (`view_0e96f3fe.png`), confirming clean PDF rendering in Overleaf's preview pane.
  3. Opened `button "View logs"` (`n_e1b@g1.e1`) and visually inspected the compiler diagnostics (`view_0e695f95.png`): **0 Errors, 0 Warnings, 2 benign box Info notices** (`Overfull \hbox` on line 55 and `Underfull \hbox` on URL line 120).
  4. Returned to PDF view via `button "Back to PDF"` (`n_eb4@g1.e1`), located `link "Download PDF"` (`n_ebd@g1.e1`), and activated it to trigger Chrome's download.
- **Difficulties Encountered:** None. (Minor note: Chrome's configured default download directory in the profile is `~/Downloads/Downloads/`.)
- **Recovery:** Not needed.
- **Independent Verification:**
  - Confirmed `/home/lindah/Downloads/Downloads/Magnetism_and_Gravity_Research.pdf` on disk (created `2026-11-27 23:23:20 +0300`, **207,561 bytes**).
  - Verified with `pdfinfo`: `Creator: LaTeX with hyperref`, `Producer: pdfTeX-1.40.29`, `Pages: 5`, `Page size: 595.276 x 841.89 pts (A4)`, `PDF version: 1.5`, unencrypted.
  - Verified with `pdftotext`: all sections, equations, abstract, and all 11 references extracted cleanly.

---

## Concrete Improvements Identified for AutoBot v2
1. **Priority-1 Search & Landmark Budgeting (`extensions/chrome/content.js`):** Always prioritize `role="search"`, `<header>`, and `[aria-label*="Search"]` elements ahead of body links so dense pages like Wikipedia *Gravity* never evict the search bar past the 350-node cap.
2. **Sibling-Label Accessible Name Fallback (`extensions/chrome/content.js`):** For canvas/card UIs like Google Docs Home where a `role="button"` card has `name: null` and its text sits in a sibling caption element, synthesize an accessible name from the nearest labeled sibling or `title`/`data-tooltip`.
3. **Readiness Wait on Navigation (`ui navigate` / `ui read`):** Wait for `chrome.tabs` status `"complete"` plus a brief content-script handshake retry before returning from `ui navigate` to prevent transient `Receiving end does not exist` errors on fresh navigations.
