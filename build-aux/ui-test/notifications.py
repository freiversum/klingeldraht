#!/usr/bin/env python3
"""Stand-in for the shell's notification service in UI tests.

Owns org.gtk.Notifications on the test session bus (GApplication uses it
outside the sandbox) and appends every call as one JSON line to the file
given as argument.
"""
import json
import sys

from gi.repository import Gio, GLib

LOG = sys.argv[1]
XML = """
<node>
  <interface name="org.gtk.Notifications">
    <method name="AddNotification">
      <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
    </method>
    <method name="RemoveNotification">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
    </method>
  </interface>
</node>
"""


def call(conn, sender, path, iface, method, params, invocation):
    args = params.unpack()
    entry = {"method": method, "app": args[0], "id": args[1]}
    if method == "AddNotification":
        # Scalars as they are, anything else (e.g. a tuple target) as text.
        entry.update({k: v if isinstance(v, (str, int, bool)) else str(v) for k, v in args[2].items()})
    with open(LOG, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    invocation.return_value(None)


def acquired(conn, name):
    info = Gio.DBusNodeInfo.new_for_xml(XML)
    conn.register_object("/org/gtk/Notifications", info.interfaces[0], call, None, None)


Gio.bus_own_name(Gio.BusType.SESSION, "org.gtk.Notifications", Gio.BusNameOwnerFlags.NONE, acquired, None, None)
GLib.MainLoop().run()
