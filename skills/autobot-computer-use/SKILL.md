---
name: autobot-computer-use
description: Operate Chrome web apps and Linux Mint X11/GTK desktop applications reliably through AutoBot v2 (`ui` CLI or `ui mcp`) without pixel coordinate guessing.
---

# AutoBot v2 — AI-Native Computer-Use Skill

AutoBot v2 acts as the **cerebellum** between you (the reasoning agent) and the Linux desktop + browser. Follow this Unix-style workflow instead of dumping raw DOMs or guessing `(x, y)` coordinates.

## Core Rules

1. **Pull, don't dump:** Start with `ui windows`, then narrow with `ui find --within "<region>" --role <role> --name "<name>"` or `ui inspect --surface <id> --interactive-only`.
2. **Never guess coordinates:** Always act on versioned `NodeRef` handles (`n_1a@g1.e1`).
3. **Declare explicit postconditions:** Pass `--expect` (e.g., `--expect "checked=true"`, `--expect "value=foo"`, `--expect "text:Saved"`) so AutoBot verifies the transition (`ui_confirmed`) rather than only acknowledging dispatch (`E0`).
4. **Catch optimistic UI reverts:** For critical saves, add `--stable-ms 500` so AutoBot verifies the UI does not revert after an async server rejection (`effect_confirmed` vs `not_confirmed`).
5. **Follow `REPAIR_HINTS` in 1 turn:**
   - `RESOLVE_OCCLUDING_MODAL` → act on the suggested modal dismiss/confirm ref, then retry.
   - `STALE_REPLACEMENT_OBSERVED` → original DOM/widget element was replaced; inspect before acting on the new candidate (never assume it's identical).
   - `FOCUS_HELD_BY_OTHER` → explicitly focus the target (`ui act <ref> --action focus --expect focused=true`) before `type_text`.
   - `DO_NOT_BLIND_RETRY` (`exit 5` / `outcome_unknown`) → transport dropped across dispatch; run `ui inspect` to check whether the side effect already happened before retrying.
6. **Respect `NEEDS_CONFIRMATION` (`exit 3`):** `IRREVERSIBLE` actions (Delete, Pay, Publish, Send) always require human confirmation. Never attempt to bypass or self-approve.
7. **Use `ui view --surface <id> --annotate` on demand:** When facing an opaque `<canvas>` or unlabeled visual cluster, capture a Set-of-Mark PNG crop stamped with `[N_...]` IDs rather than guessing.
8. **Chain safely with Unix `&&`:** In default text mode, `ui act` exits `0` on confirmation and non-zero (`2`/`3`/`4`/`5`) on rejections/failures, so `ui act ... && ui act ...` halts immediately on the first unsafe state.

## Canonical Command Reference

```bash
# Check environment, daemon, Option-B accessibility, and NO_AT_BRIDGE
ui doctor
ui status

# Discover surfaces & inspect compactly
ui windows
ui inspect --active --interactive-only
ui find --within "Account Settings" --role button --name "Save"

# Execute verified actions (chains cleanly with &&)
ui act n_4@g1.e1 --action set_value --value "alice@example.com" --expect "value=alice@example.com" \
  && ui act n_7@g1.e1 --action activate --expect "text:Changes persisted" --stable-ms 400

# Incremental state changes (low token cost)
ui diff --since 84

# On-demand labeled Set-of-Mark screenshot crop
ui view --surface w_0x04800003 --annotate

# Emergency stop
ui stop
```

## Linux Mint Option-B Accessibility Note

Global Mint `toolkit-accessibility` stays `false`. When launching a native GTK3 app you want AutoBot to inspect via AT-SPI2, unset `NO_AT_BRIDGE` (IDE/Electron terminals often export `NO_AT_BRIDGE=1`) and enable accessibility per-process:

```bash
env -u NO_AT_BRIDGE ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge <your-gtk-app>
```
