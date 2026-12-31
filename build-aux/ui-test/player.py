#!/usr/bin/env python3
"""A pretend music player on the session bus, for drive.py. Writes every
change of its state to a file."""
import sys

from gi.repository import Gio, GLib

XML = """<node><interface name="org.mpris.MediaPlayer2.Player">
<method name="Play"/><method name="Pause"/>
<property name="PlaybackStatus" type="s" access="read"/>
</interface></node>"""
name, state, out = sys.argv[1], sys.argv[2], open(sys.argv[3], "a", buffering=1)


def called(_bus, _sender, _path, _interface, method, _arguments, invocation):
    global state
    state = {"Play": "Playing", "Pause": "Paused"}[method]
    out.write(f"{name} {state}\n")
    invocation.return_value(None)


def ready(bus, _name):
    bus.register_object("/org/mpris/MediaPlayer2", Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0],
                        called, lambda *_: GLib.Variant("s", state), None)


Gio.bus_own_name(Gio.BusType.SESSION, f"org.mpris.MediaPlayer2.{name}", 0, ready, None, None)
GLib.MainLoop().run()
