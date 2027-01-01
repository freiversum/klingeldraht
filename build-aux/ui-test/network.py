#!/usr/bin/env python3
"""A pretend NetworkManager for drive.py, with nothing but what the app asks
for. Writes what it was told to a file, without keys."""
import sys

from gi.repository import Gio, GLib

NM = "org.freedesktop.NetworkManager"
ROOT = "/org/freedesktop/NetworkManager"
XML = f"""<node>
<interface name="{NM}">
<method name="ActivateConnection"><arg direction="in" type="o"/><arg direction="in" type="o"/>
<arg direction="in" type="o"/><arg direction="out" type="o"/></method>
<method name="DeactivateConnection"><arg direction="in" type="o"/></method>
<property name="ActiveConnections" type="ao" access="read"/>
<property name="Version" type="s" access="read"/>
</interface>
<interface name="{NM}.Settings">
<method name="AddConnection"><arg direction="in" type="a{{sa{{sv}}}}"/><arg direction="out" type="o"/></method>
<method name="ListConnections"><arg direction="out" type="ao"/></method>
<method name="GetConnectionByUuid"><arg direction="in" type="s"/><arg direction="out" type="o"/></method>
</interface>
<interface name="{NM}.Settings.Connection">
<method name="GetSettings"><arg direction="out" type="a{{sa{{sv}}}}"/></method>
<method name="GetSecrets"><arg direction="in" type="s"/><arg direction="out" type="a{{sa{{sv}}}}"/></method>
<method name="Update"><arg direction="in" type="a{{sa{{sv}}}}"/></method>
<method name="Delete"/>
</interface>
<interface name="{NM}.Connection.Active">
<property name="Uuid" type="s" access="read"/>
<property name="State" type="u" access="read"/>
</interface>
</node>"""
node = Gio.DBusNodeInfo.new_for_xml(XML)
out = open(sys.argv[1], "w", buffering=1)
CONNECTION, ACTIVE = f"{ROOT}/Settings/1", f"{ROOT}/ActiveConnection/1"
kept, active, bus = None, False, None


def made(name, target):
    """A connection that was there before."""
    text = GLib.Variant
    peer = {"endpoint": text("s", target + ":51820"), "public-key": text("s", "x"),
            "allowed-ips": text("as", ["0.0.0.0/0"])}
    return text("a{sa{sv}}", {
        "connection": {"id": text("s", name), "uuid": text("s", "uuid-" + name), "type": text("s", "wireguard")},
        "wireguard": {"peers": text("aa{sv}", [peer])}})


WORK = f"{ROOT}/Settings/2"
work = made("Arbeit", "192.0.2.7")
if "found" in sys.argv:
    kept = made("Heimweg", "beispiel.example.net")


def take(settings):
    global kept
    kept = settings.get_child_value(0)
    plain = kept.unpack()
    wireguard, peer = plain["wireguard"], plain["wireguard"]["peers"][0]
    out.write("allowed " + " ".join(peer["allowed-ips"]) + "\n")
    return plain, bool(wireguard.get("private-key") and peer.get("preshared-key"))


def signal(path, interface, name, values):
    bus.emit_signal(None, path, interface, name, values)


def tell():
    paths = GLib.Variant("ao", [ACTIVE] if active else [])
    signal(ROOT, "org.freedesktop.DBus.Properties", "PropertiesChanged",
           GLib.Variant("(sa{sv}as)", (NM, {"ActiveConnections": paths}, [])))


def called(_bus, _sender, path, _interface, method, arguments, invocation):
    global kept, active
    result = None
    if method == "AddConnection":
        plain, keys = take(arguments)
        about = plain["connection"]
        out.write(f"add {about['id']} {about['type']} autoconnect={about['autoconnect']} "
                  f"permissions={about['permissions']} keys={keys}\n")
        result = GLib.Variant("(o)", (CONNECTION,))
    elif method == "ListConnections":
        result = GLib.Variant("(ao)", ([WORK] + ([CONNECTION] if kept else []),))
    elif path == WORK:
        result = GLib.Variant.new_tuple(work)
    elif method == "GetConnectionByUuid":
        if not kept or arguments.unpack()[0] != kept.unpack()["connection"]["uuid"]:
            invocation.return_dbus_error(f"{NM}.Settings.InvalidConnection", "No such connection")
            return
        result = GLib.Variant("(o)", (CONNECTION,))
    elif method in ("GetSettings", "GetSecrets"):
        # As a whole, the keys only matter to the real one.
        result = GLib.Variant.new_tuple(kept)
    elif method == "Update":
        if not take(arguments)[1]:
            out.write("keys lost\n")
    elif method == "Delete":
        kept, active = None, False
        out.write("delete\n")
        signal(f"{ROOT}/Settings", f"{NM}.Settings", "ConnectionRemoved", GLib.Variant("(o)", (CONNECTION,)))
    elif method == "ActivateConnection":
        active = True
        out.write("on\n")
        result = GLib.Variant("(o)", (ACTIVE,))
    elif method == "DeactivateConnection":
        active = False
        out.write("off\n")
    invocation.return_value(result)
    tell()


def read(_bus, _sender, _path, _interface, name):
    if name == "ActiveConnections":
        return GLib.Variant("ao", [ACTIVE] if active else [])
    if name == "Version":
        return GLib.Variant("s", "1.0")
    if name == "State":
        return GLib.Variant("u", 2)
    return GLib.Variant("s", kept.unpack()["connection"]["uuid"])


def ready(connection, _name):
    global bus
    bus = connection
    for path, index in ((ROOT, 0), (f"{ROOT}/Settings", 1), (CONNECTION, 2), (WORK, 2), (ACTIVE, 3)):
        bus.register_object(path, node.interfaces[index], called, read, None)


Gio.bus_own_name(Gio.BusType.SESSION, NM, 0, ready, None, None)
GLib.MainLoop().run()
