#!/usr/bin/env python3
"""
Controlled GTK3 native fixture application for AutoBot v2 Phase C tests.

IMPORTANT (Option B per-process accessibility):
Launch this fixture with:
  ACCESSIBILITY_ENABLED=1 GTK_MODULES=gail:atk-bridge python3 fixtures/native-gtk-app/app.py
Global Mint `toolkit-accessibility` stays FALSE.
"""
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, GLib
import sys


class AutoBotFixtureWindow(Gtk.Window):
    def __init__(self):
        super().__init__(title="AutoBot GTK3 Fixture")
        self.set_default_size(420, 260)
        self.set_border_width(14)

        vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.add(vbox)

        self.status_label = Gtk.Label(label="Status: Ready")
        self.status_label.set_xalign(0.0)
        vbox.pack_start(self.status_label, False, False, 0)

        self.entry = Gtk.Entry()
        self.entry.set_placeholder_text("Project Name")
        self.entry.get_accessible().set_name("Project Name")
        vbox.pack_start(self.entry, False, False, 0)

        self.checkbox = Gtk.CheckButton(label="Enable Native Telemetry")
        self.checkbox.connect("toggled", self.on_checkbox_toggled)
        vbox.pack_start(self.checkbox, False, False, 0)

        self.apply_btn = Gtk.Button(label="Apply Native Action")
        self.apply_btn.connect("clicked", self.on_apply_clicked)
        vbox.pack_start(self.apply_btn, False, False, 0)

        self.delayed_btn = Gtk.Button(label="Trigger Delayed Save")
        self.delayed_btn.connect("clicked", self.on_delayed_clicked)
        vbox.pack_start(self.delayed_btn, False, False, 0)

        self.click_count = 0

    def on_checkbox_toggled(self, btn):
        state = "ON" if btn.get_active() else "OFF"
        self.status_label.set_text(f"Status: Telemetry {state}")

    def on_apply_clicked(self, _btn):
        self.click_count += 1
        self.status_label.set_text(f"Status: Applied #{self.click_count}")

    def on_delayed_clicked(self, _btn):
        self.status_label.set_text("Status: Saving...")
        GLib.timeout_add(450, self._finish_delayed_save)

    def _finish_delayed_save(self):
        self.status_label.set_text("Status: Delayed Save Complete")
        return False


def main():
    win = AutoBotFixtureWindow()
    win.connect("destroy", Gtk.main_quit)
    win.show_all()
    print("AUTOBOT_GTK_FIXTURE_READY", flush=True)
    Gtk.main()


if __name__ == "__main__":
    main()
