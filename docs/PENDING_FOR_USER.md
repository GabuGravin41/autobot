# Pending Items for User Review & Setup

Everything automated (Phases A, B, C, Rust unit/integration suites, live Linux Mint X11 + Option-B AT-SPI2 tests, 100-run stochasticity benchmark, held-out SPA validation, and release builds) is complete and committed locally on `main`.

Here are the only items intentionally left pending for your approval/input:

## 1. Connect & Push to Your GitHub Repository
All work is committed cleanly in atomic commits on local branch `main`. Paste your GitHub repo URL (or run):

```bash
git remote add origin <YOUR_GITHUB_REPO_URL>
git push -u origin main
```

## 2. Optional: Load the Chrome MV3 Extension into a Dedicated Test Chrome Profile
Per the Revised Design (Section 7.2), we did **not** modify your daily Chrome profile or `~/.config/google-chrome/NativeMessagingHosts/`. When you are ready to try the live Chrome extension:

1. Launch a dedicated Chrome test profile (or open `chrome://extensions` in your chosen profile), enable **Developer mode**, and click **Load unpacked** → select `extensions/chrome/`.
2. Copy the assigned Extension ID from `chrome://extensions`.
3. Register the exact-origin Native Messaging host manifest:
   ```bash
   ./extensions/chrome/install_native_host.sh <EXTENSION_ID>
   ```
4. Start the daemon in foreground:
   ```bash
   ./target/release/autobotd --foreground
   ```
5. Test from any terminal:
   ```bash
   ./target/release/ui status
   ./target/release/ui windows
   ./target/release/ui inspect --active
   ```

## 3. Optional: Connect AutoBot v2 as an MCP Server (Antigravity / Claude Code / Cursor)
Point your MCP client configuration to:
- **Command:** `<repo>/target/release/ui`
- **Args:** `["mcp"]`

This exposes all 10 typed tools (`ui_status`, `ui_windows`, `ui_inspect`, `ui_find`, `ui_act`, `ui_wait`, `ui_diff`, `ui_history`, `ui_stop`, `ui_view`) over stdio JSON-RPC 2.0 backed by the running `autobotd` daemon.

## 4. Next Research Experiment (Requires LLM API / Live Agent Evaluation)
Our Phase A–C benchmarks isolated deterministic runtime reliability (Arm A Playwright vs. Arm C AutoBot v2). The next falsifiable experiment is running the **same frontier LLM** through:
- **Arm A:** Playwright MCP / locators
- **Arm B:** Screenshot-only computer-use loop
- **Arm C:** AutoBot v2 (`ui mcp` + on-demand `ui view`)

on multi-step perturbed web + native Linux tasks to measure end-to-end LLM turns, token burn, and recovery rate.
