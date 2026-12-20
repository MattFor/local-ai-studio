#!/usr/bin/env python3
"""Tray icon for Local AI Studio: click to show or hide it; the icon changes while it works; exits with the app."""

import os
import shutil
import signal
import subprocess
import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

app_pid = int(sys.argv[1])
runtime = os.environ.get("XDG_RUNTIME_DIR") or os.path.expanduser("~/.local/state/local-ai-studio")
busy_file = os.path.join(runtime, "local-ai-studio-busy")
toggle = shutil.which("local-ai-studio-toggle") or os.path.expanduser("~/.local/bin/local-ai-studio-toggle")

icon = Gtk.StatusIcon()
icon.set_title("Local AI Studio")


def tick():
	try:
		os.kill(app_pid, 0)
	except OSError:
		Gtk.main_quit()
		return False
	busy = os.path.exists(busy_file)
	icon.set_from_icon_name("emblem-synchronizing" if busy else "utilities-terminal")
	icon.set_tooltip_text("Local AI Studio: working…" if busy else "Local AI Studio: click to show or hide")
	return True


def show(*_):
	subprocess.Popen(
		[toggle],
		stdin=subprocess.DEVNULL,
		stdout=subprocess.DEVNULL,
		stderr=subprocess.DEVNULL,
		start_new_session=True,
	)


def quit_app(*_):
	os.kill(app_pid, signal.SIGTERM)


def menu(status_icon, button, time):
	popup = Gtk.Menu()
	for label, action in (("Show / hide", show), ("Quit Local AI Studio", quit_app)):
		item = Gtk.MenuItem(label=label)
		item.connect("activate", action)
		popup.append(item)
	popup.show_all()
	popup.popup(None, None, Gtk.StatusIcon.position_menu, status_icon, button, time)


icon.connect("activate", show)
icon.connect("popup-menu", menu)
tick()
GLib.timeout_add_seconds(1, tick)
Gtk.main()
