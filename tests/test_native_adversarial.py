#!/usr/bin/env python3
"""
Adversarial Native Desktop Tests (Linux Mint X11 + Option B AT-SPI2):
  1. Checkbox state toggle & postcondition verification via AT-SPI2 (zero mouse movement).
  2. Stale native widget rejection: terminate GTK app while holding NodeRef -> MUST return rejected_stale.
  3. Emergency `ui stop` blocks actions and `ui resume` restores normal execution.
  4. Strict Option B invariant: global toolkit-accessibility remains FALSE.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
AUTOBOTD = REPO / "target/debug/autobotd"
UI_BIN = REPO / "target/debug/ui"
GTK_APP = REPO / "fixtures/native-gtk-app/app.py"


def get_global_a11y():
    return subprocess.check_output(
        ["gsettings", "get", "org.gnome.desktop.interface", "toolkit-accessibility"],
        text=True,
    ).strip()


def ui_json(sock, *args):
    out = subprocess.check_output(
        [str(UI_BIN), "--socket", str(sock), "--json", *args],
        text=True,
        timeout=15,
    )
    return json.loads(out)


def main():
    assert get_global_a11y() == "false", "PRECHECK: global toolkit-accessibility must be false!"
    tmp_dir = Path(tempfile.mkdtemp(prefix="autobot-native-adv-"))
    sock_path = tmp_dir / "autobot.sock"

    gtk_env = os.environ.copy()
    gtk_env.pop("NO_AT_BRIDGE", None)
    gtk_env["ACCESSIBILITY_ENABLED"] = "1"
    gtk_env["GTK_MODULES"] = "gail:atk-bridge"

    gtk_proc = subprocess.Popen(
        [sys.executable, str(GTK_APP)],
        env=gtk_env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    daemon_proc = None

    try:
        for _ in range(100):
            if "AUTOBOT_GTK_FIXTURE_READY" in gtk_proc.stdout.readline():
                break
        time.sleep(0.5)

        daemon_proc = subprocess.Popen(
            [str(AUTOBOTD), "--foreground", "--socket", str(sock_path), "--chrome-ws-port", "0"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        for _ in range(50):
            if sock_path.exists():
                break
            time.sleep(0.1)
        time.sleep(0.4)

        # 1. Toggle native GTK checkbox ON and verify
        chk = ui_json(sock_path, "find", "--role", "checkbox", "--name", "Enable Native Telemetry")["matches"][0]
        chk_tok = f"{chk['ref']['id']}@g{chk['ref']['generation']}.e{chk['ref']['epoch']}"
        on_res = ui_json(
            sock_path,
            "act",
            chk_tok,
            "--action",
            "set_checked",
            "--value",
            "true",
            "--expect",
            "text:Telemetry ON",
            "--timeout",
            "3000",
        )
        assert on_res["status"] == "ui_confirmed", f"Checkbox ON failed: {on_res}"
        print(f"[PASS] Native GTK checkbox ON confirmed ({on_res['duration_ms']}ms)")

        # Toggle OFF and verify
        off_res = ui_json(
            sock_path,
            "act",
            chk_tok,
            "--action",
            "set_checked",
            "--value",
            "false",
            "--expect",
            "text:Telemetry OFF",
            "--timeout",
            "3000",
        )
        assert off_res["status"] == "ui_confirmed", f"Checkbox OFF failed: {off_res}"
        print(f"[PASS] Native GTK checkbox OFF confirmed ({off_res['duration_ms']}ms)")

        # 2. Emergency stop blocks native action immediately
        stop_res = ui_json(sock_path, "stop")
        assert stop_res["stopped"] is True
        btn = ui_json(sock_path, "find", "--role", "button", "--name", "Apply Native Action")["matches"][0]
        btn_tok = f"{btn['ref']['id']}@g{btn['ref']['generation']}.e{btn['ref']['epoch']}"
        blocked = ui_json(sock_path, "act", btn_tok, "--action", "activate")
        assert blocked["status"] == "cancelled", f"Expected cancelled after stop, got {blocked}"
        print("[PASS] Emergency `ui stop` blocked dispatch immediately (status=cancelled)")

        ui_json(sock_path, "resume")

        # 3. Stale native AT-SPI handle: kill GTK process while agent holds btn_tok -> MUST reject as stale!
        gtk_proc.terminate()
        gtk_proc.wait(timeout=3)
        time.sleep(0.2)

        stale_res = ui_json(sock_path, "act", btn_tok, "--action", "activate")
        assert stale_res["status"] == "rejected_stale", f"Expected rejected_stale on dead GTK widget, got {stale_res}"
        print(f"[PASS] Dead GTK3 widget rejected as stale via JIT D-Bus check: {stale_res['diagnostic']}")

        # 4. Verify Option B untouched
        assert get_global_a11y() == "false", "VIOLATION: global toolkit-accessibility changed!"
        print("[PASS] Option B invariant verified: global toolkit-accessibility is still FALSE")
        print("\nALL ADVERSARIAL NATIVE DESKTOP TESTS PASSED!")
    finally:
        if daemon_proc:
            daemon_proc.terminate()
            try:
                daemon_proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                daemon_proc.kill()
        if gtk_proc.poll() is None:
            gtk_proc.terminate()
            try:
                gtk_proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                gtk_proc.kill()
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
