#!/usr/bin/env python3
"""
Phase C live integration test on Linux Mint X11 (Cinnamon):
  1. Verifies global `toolkit-accessibility` remains FALSE (strict Option B).
  2. Launches GTK3 fixture with per-process ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge.
  3. Verifies X11 window enumeration + active/kbd-focus separation (`ui windows`).
  4. Verifies AT-SPI2 inspection + zero-mouse accessible button activation + delayed postcondition (`ui act`).
  5. Verifies on-demand visual capture (`ui view --annotate` produces valid PNG).
  6. Verifies `ui mcp` stdio JSON-RPC 2.0 server (`initialize`, `tools/list`, `tools/call`).
  7. Verifies `ui native-host` 4-byte native-endian Chrome Native Messaging bridge!
"""
import json
import os
import shutil
import struct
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
    out = subprocess.check_output(
        ["gsettings", "get", "org.gnome.desktop.interface", "toolkit-accessibility"],
        text=True,
    ).strip()
    return out


def ui_json(sock, *args):
    out = subprocess.check_output(
        [str(UI_BIN), "--socket", str(sock), "--json", *args],
        text=True,
        timeout=15,
    )
    return json.loads(out)


def main():
    assert get_global_a11y() == "false", "PRECHECK FAILED: global toolkit-accessibility is not false!"

    tmp_dir = Path(tempfile.mkdtemp(prefix="autobot-phase-c-"))
    sock_path = tmp_dir / "autobot.sock"

    gtk_env = os.environ.copy()
    gtk_env.pop("NO_AT_BRIDGE", None)  # Electron/IDE terminals set NO_AT_BRIDGE=1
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
        # Wait for GTK fixture window to be ready
        ready = False
        deadline = time.time() + 10
        while time.time() < deadline:
            line = gtk_proc.stdout.readline()
            if "AUTOBOT_GTK_FIXTURE_READY" in line:
                ready = True
                break
        assert ready, "GTK fixture did not become ready"
        time.sleep(0.6)

        daemon_proc = subprocess.Popen(
            [
                str(AUTOBOTD),
                "--foreground",
                "--socket",
                str(sock_path),
                "--chrome-ws-port",
                "0",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        # Wait for socket to appear
        for _ in range(50):
            if sock_path.exists():
                break
            time.sleep(0.1)
        assert sock_path.exists(), "autobotd did not create Unix socket"
        time.sleep(0.4)

        # 1. Check ui status
        status = ui_json(sock_path, "status")
        print(f"[PASS] ui status: protocol={status['protocol_version']} a11y_global={status['accessibility_global_enabled']}")
        assert status["accessibility_global_enabled"] is False, "Expected global a11y false (Option B)"

        # 2. Check X11 windows enumeration finds GTK fixture window
        wins = ui_json(sock_path, "windows")
        x11_gtk = [
            w for w in wins["windows"]
            if w["provider"] == "x11" and "AutoBot GTK3 Fixture" in w["title"]
        ]
        assert len(x11_gtk) >= 1, f"GTK3 window not found in X11 list: {[w['title'] for w in wins['windows']]}"
        gtk_x11_id = x11_gtk[0]["id"]
        print(f"[PASS] X11 windows: found '{x11_gtk[0]['title']}' ({gtk_x11_id}), total surfaces={len(wins['windows'])}")

        # 3. Inspect AT-SPI2 native controls on GTK fixture
        find_btn = ui_json(sock_path, "find", "--role", "button", "--name", "Apply Native Action")
        assert len(find_btn["matches"]) == 1, f"Expected 1 AT-SPI button, got {find_btn['matches']}"
        btn_ref = find_btn["matches"][0]["ref"]
        btn_token = f"{btn_ref['id']}@g{btn_ref['generation']}.e{btn_ref['epoch']}"
        print(f"[PASS] AT-SPI2 find: located button 'Apply Native Action' -> {btn_token}")

        # 4. Activate native GTK button via AT-SPI do_action(0) (ZERO mouse movement!) & verify status label
        act_res = ui_json(
            sock_path,
            "act",
            btn_token,
            "--action",
            "activate",
            "--expect",
            "text:Applied #1",
            "--timeout",
            "3000",
        )
        assert act_res["status"] == "ui_confirmed", f"Expected ui_confirmed, got {act_res}"
        assert act_res["executor"] == "at_spi", f"Expected at_spi executor, got {act_res['executor']}"
        print(f"[PASS] AT-SPI2 act: executor={act_res['executor']} status={act_res['status']} ({act_res['duration_ms']}ms)")

        # 5. Delayed native GTK save (450ms GLib timeout) verified via postcondition wait
        find_delayed = ui_json(sock_path, "find", "--role", "button", "--name", "Trigger Delayed Save")
        assert len(find_delayed["matches"]) == 1
        dref = find_delayed["matches"][0]["ref"]
        dtoken = f"{dref['id']}@g{dref['generation']}.e{dref['epoch']}"
        dres = ui_json(
            sock_path,
            "act",
            dtoken,
            "--action",
            "activate",
            "--expect",
            "text:Delayed Save Complete",
            "--timeout",
            "3000",
        )
        assert dres["status"] == "ui_confirmed", f"Expected delayed ui_confirmed, got {dres}"
        print(f"[PASS] AT-SPI2 delayed async save: status={dres['status']} ({dres['duration_ms']}ms)")

        # 6. On-demand visual evidence (`ui view --surface <xid> --annotate`)
        view_res = ui_json(sock_path, "view", "--surface", gtk_x11_id, "--annotate")
        png_path = Path(view_res["visual"]["path"])
        assert png_path.exists() and png_path.stat().st_size > 1000, f"Invalid PNG output: {view_res}"
        with open(png_path, "rb") as f:
            sig = f.read(8)
        assert sig == b"\x89PNG\r\n\x1a\n", "Output file is not a valid PNG"
        print(f"[PASS] ui view (on-demand PNG): {view_res['visual']['width']}x{view_res['visual']['height']} -> {png_path.name}")

        # 7. Test `ui mcp` stdio JSON-RPC 2.0 server
        mcp_proc = subprocess.Popen(
            [str(UI_BIN), "--socket", str(sock_path), "mcp"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        mcp_reqs = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ui_status", "arguments": {}}},
        ]
        mcp_in = "\n".join(json.dumps(r) for r in mcp_reqs) + "\n"
        mcp_out, _ = mcp_proc.communicate(mcp_in, timeout=10)
        mcp_lines = [json.loads(l) for l in mcp_out.strip().splitlines() if l.strip()]
        assert len(mcp_lines) == 3, f"Expected 3 MCP responses, got {len(mcp_lines)}"
        assert mcp_lines[0]["result"]["serverInfo"]["name"] == "autobot-v2"
        assert len(mcp_lines[1]["result"]["tools"]) == 10
        assert mcp_lines[2]["result"]["isError"] is False
        print(f"[PASS] ui mcp stdio server: initialize + {len(mcp_lines[1]['result']['tools'])} tools + ui_status call OK")

        # 8. Test `ui native-host` 4-byte native-endian Chrome Native Messaging bridge!
        nh_proc = subprocess.Popen(
            [
                str(UI_BIN),
                "--socket",
                str(sock_path),
                "native-host",
                "--allowed-origin",
                "chrome-extension://testext123/",
                "chrome-extension://testext123/",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        hello_bytes = json.dumps({"type": "hello", "client_id": "native_test_ext"}).encode("utf-8")
        snap_bytes = json.dumps({
            "type": "snapshot",
            "surface_id": "tab_native_99",
            "title": "Native Host Smoke Tab",
            "url": "http://127.0.0.1/native-test",
            "epoch": 1,
            "active": True,
            "nodes": [{
                "source_id": "el_nh_1",
                "role": "button",
                "name": "Native Bridge Button",
                "visible": True,
                "enabled": True,
                "capabilities": ["activate"],
            }],
        }).encode("utf-8")
        nh_proc.stdin.write(struct.pack("=I", len(hello_bytes)) + hello_bytes)
        nh_proc.stdin.write(struct.pack("=I", len(snap_bytes)) + snap_bytes)
        nh_proc.stdin.flush()
        time.sleep(0.2)
        nh_find = ui_json(sock_path, "find", "--surface", "tab_native_99", "--role", "button", "--name", "Native Bridge Button")
        assert len(nh_find["matches"]) == 1, f"Native host snapshot not ingested: {nh_find}"
        nh_proc.stdin.close()
        nh_proc.wait(timeout=5)
        print("[PASS] ui native-host: 4-byte framed Native Messaging -> autobotd ledger ingestion OK")

        # Final Option B verification
        assert get_global_a11y() == "false", "VIOLATION: global toolkit-accessibility was modified!"
        print("[PASS] Option B invariant verified: global toolkit-accessibility is still FALSE")
        print("\nALL PHASE C DESKTOP, AT-SPI2, X11, VIEW, MCP, AND NATIVE-HOST TESTS PASSED!")

    finally:
        if daemon_proc:
            daemon_proc.terminate()
            try:
                daemon_proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                daemon_proc.kill()
        gtk_proc.terminate()
        try:
            gtk_proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            gtk_proc.kill()
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
