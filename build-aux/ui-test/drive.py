#!/usr/bin/env python3
"""Goes through the setup and some calls, for run.sh."""
import datetime
import json
import os
import re
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib  # noqa: E402

binary, box, out = sys.argv[1:4]
APP = "de.linuxundich.Klingeldraht"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
fake = open(box, "w", buffering=1)
START = time.monotonic()


# The names are German here, the screenshots for the README are not.
english = {}
if os.environ.get("SHOTS"):
    with open(os.path.dirname(__file__) + "/../../po/de.po") as f:
        pairs = re.findall(r'^msgid "(.+)"\nmsgstr "(.+)"$', f.read(), re.M)
    english = {german: source for source, german in reversed(pairs)}


def ok(text):
    print("ok", text, f"[{time.monotonic() - START:.1f}]" if os.environ.get("TIMES") else "", flush=True)


def until(check, what, timeout=10):
    end = time.time() + timeout
    while time.time() < end:
        try:
            if found := check():
                return found
        except GLib.Error:
            pass
        time.sleep(0.1)
    sys.exit(f"FAILED {what}; visible: {texts()}")


def nodes():
    desktop = Atspi.get_desktop(0)
    todo = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
    todo = [a for a in todo if a and "lingeldraht" in (a.get_name() or "")]
    while todo:
        node = todo.pop()
        if node is None:
            continue
        yield node
        todo += [node.get_child_at_index(i) for i in reversed(range(node.get_child_count()))]


def showing(node):
    return node.get_state_set().contains(Atspi.StateType.SHOWING)


def texts():
    return [(n.get_role_name(), n.get_name().replace("\u00a0", " ")) for n in nodes() if n.get_name() and showing(n)]


def see(text):
    text = english.get(text, text)
    until(lambda: any(text in n for _, n in texts()), f"no text {text!r}")
    ok(f"shows {text!r}")


def node(name, *roles):
    name = english.get(name, name)
    return until(
        lambda: next((n for n in nodes() if n.get_name() == name and n.get_role_name() in roles and showing(n)), None),
        f"no {roles} {name!r}",
    )


def press(name):
    node(name, "button", "push button", "radio button", "toggle button", "page tab").get_action_iface().do_action(0)


def press_in_dialog(name):
    """The window below has buttons with the same name; the dialog comes last."""
    node(name, "button")
    found = [n for n in nodes() if n.get_name() == name and n.get_role_name() == "button" and showing(n)]
    found[-1].get_action_iface().do_action(0)
    time.sleep(0.5)


def action(name, parameter=None):
    bus.call_sync(APP, "/" + APP.replace(".", "/"), "org.gtk.Actions", "Activate",
                  GLib.Variant("(sava{sv})", (name, [] if parameter is None else [parameter], {})), None, 0, 5000, None)


def focused():
    """The buttons with the focus, the dialog comes last."""
    return [n.get_name() for n in nodes() if n.get_role_name() == "button" and showing(n)
            and n.get_state_set().contains(Atspi.StateType.FOCUSED)]


def careful():
    """Return must not do what cannot be undone."""
    time.sleep(0.5)
    found = focused()
    assert found[-1:] == ["Abbrechen"], f"Return would press {found}"
    ok("Return cancels")


def shot(name):
    time.sleep(0.6)
    file = f"{out}/{name}.png"
    before = os.stat(file).st_mtime_ns if os.path.exists(file) else 0
    action("shot", GLib.Variant("s", file))
    until(lambda: os.path.exists(file) and os.stat(file).st_mtime_ns != before, f"no image {name}")


def notes():
    with open(f"{out}/notifications.jsonl") as f:
        return [json.loads(line) for line in f]


def note(method, text, since):
    until(lambda: any(n["method"] == method and text in json.dumps(n, ensure_ascii=False) for n in notes()[since:]),
          f"no {method} {text!r} in {notes()[since:]}")
    ok(f"{method} {text!r}")


def running():
    return bus.call_sync("org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner",
                         GLib.Variant("(s)", (APP,)), None, 0, 5000, None).unpack()[0]


def password(text):
    field = node("Kennwort", "text", "entry", "password text")
    field.get_editable_text_iface().set_text_contents(text)


def switch(name):
    """The row and the switch in it have the same name; the inner one comes last."""
    node(name, "switch")
    found = [n for n in nodes() if n.get_name() == name and n.get_role_name() == "switch" and showing(n)]
    found[-1].get_action_iface().do_action(0)


def gone(text):
    until(lambda: not any(text in n for _, n in texts()), f"still shows {text!r}")
    ok(f"no longer shows {text!r}")


def go(title):
    """Picks a page in the sidebar."""
    if os.environ.get("LOOK") or any(map(os.environ.get, ("DELETE", "SPAM"))) and os.environ.get("DARK"):
        press("Zurück")
        time.sleep(0.5)
    item = node(title, "label")  # the first one is in the sidebar
    while item.get_role_name() != "list item":
        item = item.get_parent()
    place, row = item.get_parent(), item.get_index_in_parent()
    for _ in range(120):  # every call has a menu to pass
        focus = next((n for n in nodes() if n.get_state_set().contains(Atspi.StateType.FOCUSED)), None)
        if focus and focus.get_parent() == place:
            at = focus.get_index_in_parent()
            if at == row:
                break
            key(0xFF54 if at < row else 0xFF52)  # Down, Up
        else:
            key(0xFF09)  # Tab
        time.sleep(0.1)
    else:
        sys.exit(f"FAILED the keyboard does not reach {title!r}")
    key(0xFF0D)
    time.sleep(0.5)


def write(name, text):
    field = node(name, "text", "entry")
    field.get_editable_text_iface().set_text_contents(text)


def faxes():
    go("Fax")
    see("Die Box hat das letzte Fax nicht abgelegt")
    fake.write("fax\n")
    note("AddNotification", "Fax von Marlene Vogt", 0)
    assert not any("Verpasst" in json.dumps(n) for n in notes()), "the fax counts as a missed call"
    see("Neu")
    gone("Die Box hat das letzte Fax nicht abgelegt")
    shot("30-fax")
    since = len(notes())
    action("open-fax", GLib.Variant("u", 7))
    node("Speichern …", "button", "push button")
    note("RemoveNotification", "fax-7", since)
    time.sleep(0.5)
    shot("31-fax-open")
    press("Zurück")
    gone("Neu")

    # Print into the app, as CUPS does.
    preferences()
    press("Fax")
    time.sleep(0.5)
    shot("38-preferences")
    press("Einrichten …")
    see("Drucker ist eingerichtet")
    close("Absendername")
    asked = open(f"{os.environ['HOME']}/pkexec").read()
    assert "-p Klingeldraht_Fax" in asked and "-m everywhere" in asked, asked
    letter = f"{os.environ['HOME']}/Mietvertrag.ps"
    with open(letter, "w") as f:
        f.write("%!PS\n/Helvetica findfont 26 scalefont setfont 72 720 moveto (Mietvertrag) show showpage\n"
                "72 720 moveto /Helvetica findfont 14 scalefont setfont (Seite 2) show showpage\n")
    pdf = letter.replace(".ps", ".pdf")
    subprocess.run(["gs", "-q", "-dBATCH", "-dNOPAUSE", "-sDEVICE=pdfwrite", f"-sOutputFile={pdf}", letter], check=True)
    port = os.environ["KLINGELDRAHT_PRINTER"]
    subprocess.run(["ipptool", "-q", "-V", "1.1", "-f", pdf, f"ipp://localhost:{port}/ipp/print", "print-job.test"],
                   check=False)
    see("2 Seiten")
    write("An", "040 66969-118")
    see("An Marlene Vogt")
    time.sleep(0.5)
    shot("32-send")
    press("Senden")
    see("Seite 1 von 2")
    shot("33-sending")
    see("Fax zugestellt")
    shot("34-sent")
    press_in_dialog("Schließen")
    gone("Fax zugestellt")
    see("2 Seiten · Zugestellt")

    # Nobody there, and the window of the fax is closed meanwhile.
    since = len(notes())
    action("resend-fax", GLib.Variant("u", 1))
    see("2 Seiten")
    write("An Marlene Vogt", "030 23125999")
    time.sleep(0.6)
    press("Senden")
    see("Fax nicht zugestellt")
    see("Besetzt")
    press_in_dialog("Schließen")
    see("2 Seiten · Besetzt")
    action("resend-fax", GLib.Variant("u", 1))
    # The preview takes a while on a busy computer.
    until(lambda: node("Senden", "button").get_state_set().contains(Atspi.StateType.SENSITIVE), "not ready to send")
    press("Senden")
    time.sleep(0.3)
    key(0xFF1B)
    see("An Marlene Vogt")
    note("AddNotification", "Fax zugestellt", since)
    shot("35-faxes")
    action("open-sent-fax", GLib.Variant("u", 2))
    see("Seite 1 von 2")
    shot("36-open-sent")
    action("delete-fax", GLib.Variant("u", 2))
    see("Fax löschen?")
    press("Löschen")
    gone("Besetzt")
    preferences()
    press("Fax")
    time.sleep(0.5)
    press("Entfernen …")
    see("Drucker entfernt")

    # From one own number to the other, the last fax came in on the second.
    see("Schickt eine Testseite von einer deiner Nummern an die andere")
    action("test-fax")
    see("Testseite · 1 Seite")
    shot("37-test-fax")
    press_in_dialog("Senden")
    see("Fax zugestellt")
    press_in_dialog("Schließen")
    close("Absendername")
    see("1 Seite · Zugestellt")

    # Not wanted any more.
    preferences()
    switch("Empfangene Faxe")
    close("Benachrichtigungen")
    time.sleep(0.5)
    preferences()
    assert not is_on("Empfangene Faxe") and is_on("Verpasste Anrufe")
    ok("keeps what to report")


def config():
    go("Box-Einstellungen")
    see("Nimmt nach 20 Sekunden ab")
    see("4711 → 01713920021")
    see("Mo. bis Fr. · 06:30 · Mobilteil 1")
    shot("40-settings")
    switch("Rufumleitung")
    switch("Anrufbeantworter")
    time.sleep(0.5)
    assert is_on("Rufumleitung") and not is_on("Anrufbeantworter")
    go("Übersicht")
    go("Box-Einstellungen")
    time.sleep(0.5)
    assert is_on("Rufumleitung") and not is_on("Anrufbeantworter")
    ok("switches are kept by the router")
    switch("WLAN")
    see("WLAN ausschalten?")
    press("Abbrechen")
    time.sleep(0.4)
    assert is_on("WLAN")
    switch("WLAN")
    see("WLAN ausschalten?")
    press("Ausschalten")
    time.sleep(0.8)
    assert not is_on("WLAN")
    switch("WLAN")
    ok("asks before the Wi-Fi goes off")

    open_row("Gastzugang")
    see("Den Namen kannst du nur ändern")
    password("kurz")
    press("Speichern")
    see("Das Kennwort braucht 8 bis 63 Zeichen")
    shot("41-guest")
    password("Beispiel-Neu-2027")
    press("Speichern")
    see("Gastzugang gespeichert")

    open_row("Entsperren")
    see("Volle Rechte nötig")
    time.sleep(0.6)
    password("falsch")
    press("Entsperren")
    see("Benutzername oder Kennwort ist falsch")
    shot("42-unlock")
    password("Beispiel-1")
    press("Entsperren")
    see("FRITZ!OS 8.54")
    # The buttons in rows have the name of the row.
    press("Updates")
    see("FRITZ!OS 8.60")
    see("Installieren …")
    see("Adressen von 192.168.178.20 bis 192.168.178.200")
    see("SMB an · FTP aus")
    open_row("Zeitserver")
    write("Zweiter Server", "zeit.example.org")
    press("Speichern")
    see("ntp.example.org, zeit.example.org")
    open_row("Heimnetz")
    write("Letzte Adresse", "192.168.178.10")
    press("Speichern")
    see("Die erste Adresse liegt hinter der letzten")
    shot("43-network")
    write("Letzte Adresse", "192.168.178.150")
    press("Speichern")
    see("Adressen von 192.168.178.20 bis 192.168.178.150")
    open_row("Portfreigaben")
    see("Portfreigabe hinzufügen …")
    shot("44-system")
    open_row("Portfreigabe hinzufügen …")
    see("Jeder im Internet")
    write("Name", "Test")
    write("Port im Internet", "443")
    press("Hinzufügen")
    see("Dieser Port ist schon freigegeben")
    shot("45-port")
    write("Port im Internet", "8443")
    press("Hinzufügen")
    see("2 aktiv")
    open_row("Einstellungen sichern")
    see("Kennwort wiederholen")
    shot("46-backup")
    key(0xFF1B)
    time.sleep(0.5)
    file = f"{os.environ['HOME']}/box.export"
    action("test-backup", GLib.Variant("(ss)", ("Geheim-1", file)))
    see("Einstellungen gesichert")
    assert "END OF EXPORT" in open(file).read() and os.stat(file).st_mode & 0o777 == 0o600
    press("Router")
    see("Box neu starten?")
    careful()
    shot("47-restart")
    press("Neu starten")
    see("Die Box startet neu")
    press("Sperren")
    see("Entsperren")
    gone("FRITZ!OS 8.54")
    action("rename-device", GLib.Variant("(ss)", ("02:00:5E:10:00:30", "Arbeitszimmer-PC")))
    write("Name", "Werkstatt-PC")
    press("Umbenennen")
    see("Gerät umbenannt")
    go("Geräte")
    see("Werkstatt-PC")


def pick_profile(now, direction, steps):
    see(now)
    open_row("Zugangsprofil")
    for _ in range(steps):
        key(direction)
    key(0xFF0D)
    time.sleep(0.5)


def mesh():
    press("Mesh")
    see("WLAN 5 GHz · Signal 71 %")
    see("Kabel zu fritz.box · FRITZ!OS 8.54 · 1 verbunden")
    see("FRITZ!OS 8.54 · 3 verbunden")
    see("Nicht erreichbar")
    gone("Arbeitszimmer-PC")
    shot("68-mesh")


def devices():
    go("Geräte")
    mesh()
    action("search")
    time.sleep(0.5)
    for letter in "tablet":
        key(ord(letter))
    gone("Heimserver")
    see("Tablet Ida")
    see("Mesh Repeater")
    shot("69-mesh-search")
    key(0xFF1B)
    see("Heimserver")
    press("Update installieren …")
    see("Repeater Flur aktualisieren?")
    shot("70-mesh-update")
    press("Installieren")
    see("Repeater Flur installiert sein Update")
    gone("Update installieren …")
    press("Liste")
    see("192.168.178.36 · WLAN 5 GHz · über Repeater Flur")
    open_row("Tablet Ida")
    see("Internet erlauben")
    see("1:24 von 2:00 Stunden")
    see("71 %")
    see("Kinder & Co")
    shot("60-device")
    switch("Internet erlauben")
    see("Internet gesperrt")
    time.sleep(0.8)
    assert not is_on("Internet erlauben")
    press("45 Minuten mehr")
    see("45 Zusatzminuten laufen")
    time.sleep(0.5)
    press("45 Minuten mehr")
    see("45 Zusatzminuten warten")
    shot("61-device-blocked")
    switch("Bei Zugriff aufwecken")
    see("Die Box weckt das Gerät bei Zugriff")
    time.sleep(0.8)
    assert is_on("Bei Zugriff aufwecken")
    action("ticket")
    see("428 317")
    shot("62-ticket")
    press_in_dialog("Kopieren")
    time.sleep(0.5)
    got = subprocess.run(["wl-paste", "-n"], capture_output=True, text=True, timeout=5).stdout
    assert got == "428317", got
    for _ in range(11):
        action("ticket")
        time.sleep(0.25)
        key(0xFF1B)
    time.sleep(0.5)
    action("ticket")
    see("Alle Tickets verwerfen?")
    shot("63-discard")
    press("Verwerfen")
    see("428 317")
    key(0xFF1B)
    time.sleep(0.5)
    pick_profile("Kinder & Co", 0xFF52, 2)  # Up
    see("Profil geändert")
    see("Standard")
    gone("45 Minuten mehr")
    press("Zurück")
    see("Internet gesperrt")
    shot("64-devices")

    # This computer: only after a question.
    open_row("Notebook Küche")
    see("Internet erlauben")
    see("Standard")
    gone("45 Minuten mehr")
    pick_profile("Standard", 0xFF54, 1)  # Down
    see("Profil dieses Rechners ändern?")
    press("Abbrechen")
    time.sleep(0.5)
    gone("Unbeschränkt")
    see("Standard")
    switch("Internet erlauben")
    see("Diesen Rechner sperren?")
    shot("65-own")
    press("Abbrechen")
    time.sleep(0.5)
    assert is_on("Internet erlauben")
    switch("Internet erlauben")
    see("Diesen Rechner sperren?")
    press("Sperren")
    see("Internet gesperrt")
    time.sleep(0.8)
    assert not is_on("Internet erlauben")
    switch("Internet erlauben")
    see("Internet erlaubt")
    press("Zurück")

    # No parental controls for a repeater.
    open_row("Repeater Flur")
    see("LAN 2")
    gone("Internet erlauben")
    press("Zurück")
    open_row("Arbeitszimmer-PC")
    see("Offline")
    shot("66-offline")
    press("Zurück")


def new_device():
    """What was there at first is not new, also after a restart."""
    go("Geräte")
    see("Arbeitszimmer-PC")
    press("Schließen")
    until(lambda: not texts(), "window still there")
    assert not any("Neues Gerät" in json.dumps(n, ensure_ascii=False) for n in notes())
    ok("does not report known devices")
    since = len(notes())
    fake.write("join\n")
    note("AddNotification", "Neues Gerät im Heimnetz", since)
    note("AddNotification", "Handy Jonas · WLAN", since)
    mac = GLib.Variant("s", "02:00:5E:10:00:40")
    action("block-device", mac)
    note("AddNotification", "Internet gesperrt für Handy Jonas", since)
    time.sleep(2.5)
    assert len([n for n in notes()[since:] if "Neues Gerät" in json.dumps(n, ensure_ascii=False)]) == 1
    ok("reports a new device once")
    action("device", mac)
    see("192.168.178.40")
    see("Internet erlauben")
    assert not is_on("Internet erlauben")
    shot("67-from-notification")


def is_on(name):
    found = [n for n in nodes() if n.get_name() == name and n.get_role_name() == "switch" and showing(n)]
    return found[-1].get_state_set().contains(Atspi.StateType.CHECKED)


def shortcuts():
    node("Hauptmenü", "toggle button").get_action_iface().do_action(0)
    see("Tastenkürzel")
    found = [n for _, n in texts()]
    assert "Beenden" not in found and not any("_" in n for n in found), found
    key(0xFF1B)
    action("shortcuts")
    see("Fenster schließen")
    shot("13-shortcuts")
    key(0xFF1B)
    time.sleep(0.5)


def start():
    """What the router said last is there before it answers again."""
    global app
    cache = os.environ["XDG_CACHE_HOME"] + "/klingeldraht/router"
    enabled = lambda n: n.get_state_set().contains(Atspi.StateType.SENSITIVE)
    go("Geräte")
    see("Arbeitszimmer-PC")
    until(lambda: len(os.listdir(cache)) == 3, "not kept")
    for name in os.listdir(cache):
        assert os.stat(f"{cache}/{name}").st_mode & 0o77 == 0, name
    action("quit")
    app.wait(5)

    fake.write("missed 02214710277\npause\n")
    time.sleep(0.3)
    # As if the app had crashed during a call.
    with open(f"{os.environ['XDG_CONFIG_HOME']}/klingeldraht/settings.ini", "a") as f:
        f.write("\n[Phone]\ndo-not-disturb-now=true\n")
    banners(False)
    app = subprocess.Popen([binary])
    see("Letzte Anrufe")
    until(banners, "no notifications after a crash")
    assert "Wird geladen …" not in [n for _, n in texts()], texts()
    shot("120-start")
    for page, text in (("Anrufe", "Eingehend · 01713920021 · 4 Min."), ("Telefonbuch", "Jonas Albrecht"), ("Geräte", "Arbeitszimmer-PC"), ("WLAN", "Gastzugang"), ("Internet", "IPv4-Adresse")):
        go(page)
        see(text)
    go("Anrufbeantworter")
    assert not enabled(node("Abspielen", "button")), "an old entry can be played"
    shot("121-start-messages")
    fake.write("resume\n")
    until(lambda: enabled(node("Abspielen", "button")), "stays disabled")
    ok("old entries cannot be changed")
    go("Anrufe")
    see("02214710277")

    # Away from home, the calls stay, but nobody knows who is connected.
    action("quit")
    app.wait(5)
    fake.write("quit\n")
    time.sleep(0.5)
    app = subprocess.Popen([binary])
    go("Geräte")
    see("Keine Geräte")
    go("Anrufe")
    see("02214710277")
    go("Übersicht")
    shot("122-away")
    action("forget")
    see("Verbindung zur Box trennen?")
    careful()
    press_in_dialog("Trennen")
    until(lambda: not os.listdir(cache), "still kept")
    ok("forgets what the router said")
    action("quit")
    app.wait(5)


def chosen():
    """The rows that stand out, without those of the sidebar."""
    found = [n for n in nodes() if n.get_role_name() == "list item" and showing(n)
             and n.get_state_set().contains(Atspi.StateType.SELECTED)]
    return [n.get_name() for n in found][1:]


def wide():
    """A large window: what is chosen stands next to the list."""
    action("maximize", GLib.Variant("b", True))
    time.sleep(0.8)
    shot("130-overview")
    go("Anrufe")
    see("Nachrichten und Faxe")
    node("Anrufen", "button")
    shot("131-calls")
    open_row("Marlene Vogt")
    until(lambda: chosen() == ["Marlene Vogt"], f"chosen {chosen()}")
    shot("132-person")
    go("Telefonbuch")
    see("Letzte Anrufe")
    shot("133-contacts")
    open_row("Jonas Albrecht")
    see("Rufnummern")
    shot("134-contact")
    action("search")
    time.sleep(0.5)
    for letter in "lindner":
        key(ord(letter))
    gone("Alle (Rundruf)")
    see("Rufnummern")
    key(0xFF1B)
    go("Geräte")
    see("Internet erlauben")
    assert len(chosen()) == 1, chosen()
    open_row("Tablet Ida")
    see("1:24 von 2:00 Stunden")
    see("Arbeitszimmer-PC")
    time.sleep(0.5)
    shot("135-devices")
    press("Mesh")
    time.sleep(0.5)
    shot("136-mesh")
    press("Liste")
    action("quit")
    app.wait(5)


def stored(file):
    path = f"{os.environ['XDG_DATA_HOME']}/klingeldraht/{file}"
    return open(path).read() if os.path.exists(path) else ""


def start_again():
    action("quit")
    app.wait(5)
    start_again_from_end()


def start_again_from_end():
    global app
    app = subprocess.Popen([binary])
    see("Letzte Anrufe")
    time.sleep(1.5)


def delete_calls():
    """Calls leave the lists here, messages also the router."""
    preferences()
    press("Telefon")
    switch("Anrufe behalten")
    close("Anrufe und Namen")
    go("Anrufe")
    jonas = "Eingehend · 01713920021 · 4 Min."
    see(jonas)
    first = json.loads(stored("calls.json"))
    call = next(c for c in first if c["number"] == "01713920021")
    key_of = f"{call['id']} {call['date'].replace('T', ' ')}"
    more = [n for n in nodes() if n.get_name() == "Mehr" and n.get_role_name() == "toggle button" and showing(n)]
    more[0].get_action_iface().do_action(0)
    see("Alle mit dieser Nummer löschen …")
    shot("160-call-menu")
    key(0xFF1B)
    time.sleep(0.4)
    action("delete-call", GLib.Variant("s", key_of))
    see("Anruf gelöscht")
    gone(jonas)
    shot("161-undo")
    assert "01713920021" not in stored("hidden.json") and key_of in stored("hidden.json"), stored("hidden.json")
    assert "01713920021" not in stored("calls.json"), "still in the archive"
    press("Rückgängig")
    see(jonas)
    assert json.loads(stored("calls.json")) == first and not stored("hidden.json")
    ok("undone")

    action("delete-call", GLib.Variant("s", key_of))
    gone(jonas)
    action("refresh")
    time.sleep(1)
    gone(jonas)
    start_again()
    go("Anrufe")
    see("Praxis Dr. Lindner")
    assert not any(jonas in n for _, n in texts()), "came back"
    ok("stays deleted")

    action("delete-calls-of", GLib.Variant("(ss)", ("03023125014", "Praxis Dr. Lindner")))
    see("Anrufe mit Praxis Dr. Lindner löschen?")
    careful()
    press("Löschen")
    see("Anrufe gelöscht")
    see("Box öffnen")
    gone("Praxis Dr. Lindner")
    node("Weitere Optionen", "toggle button").get_action_iface().do_action(0)
    see("Alle Anrufe löschen …")
    shot("162-page-menu")
    key(0xFF1B)
    time.sleep(0.4)
    action("delete-calls")
    see("Anrufe löschen?")
    careful()
    shot("163-ask")
    press("Löschen")
    see("Keine Anrufe")
    shot("164-empty")
    assert not stored("calls.json"), "the archive is still there"
    fake.write("missed 02214710233\n")
    time.sleep(0.3)
    action("refresh")
    see("02214710233")
    ok("new calls appear")

    go("Anrufbeantworter")
    see("Jonas Albrecht")
    action("delete-heard")
    see("löschen?")
    careful()
    press("Löschen")
    see("Nachrichten gelöscht")
    gone("Jonas Albrecht")
    see("Praxis Dr. Lindner")
    ok("new messages stay")
    shot("165-messages")
    action("quit")
    app.wait(5)


def delete_faxes():
    """Received ones leave the lists here, sent ones are gone for good."""
    folder = f"{os.environ['XDG_DATA_HOME']}/klingeldraht"
    fake.write("fax\n")
    go("Fax")
    see("Empfangen")
    see("Marlene Vogt")
    shot("170-faxes")
    first = [n for role, n in texts() if role == "label"]
    more = [n for n in nodes() if n.get_name() == "Mehr" and n.get_role_name() == "toggle button" and showing(n)]
    more[0].get_action_iface().do_action(0)
    see("Löschen")
    shot("171-fax-menu")
    node("Löschen", "menu item").get_action_iface().do_action(0)
    see("Fax gelöscht")
    shot("172-undo")
    assert "gone" in stored("hidden.json")
    assert not any("nicht abgelegt" in n and "Box" in n for n in names()), "a wrong hint"
    press("Rückgängig")
    until(lambda: [n for role, n in texts() if role == "label" and n in first] == first, "not restored")
    ok("undone")

    # From the list of calls, the fax itself stays.
    go("Anrufe")
    see("Marlene Vogt")
    action("delete-calls")
    see("Empfangene Faxe bleiben auf der Seite „Fax“.")
    press("Löschen")
    see("Keine Anrufe")
    go("Fax")
    see("Marlene Vogt")
    ok("faxes stay")

    node("Weitere Optionen", "toggle button").get_action_iface().do_action(0)
    see("Alle Faxe löschen …")
    shot("173-page-menu")
    key(0xFF1B)
    time.sleep(0.4)
    action("delete-received")
    see("Alle empfangenen Faxe löschen?")
    careful()
    press("Löschen")
    see("Faxe gelöscht")
    see("Keine Faxe")

    # Made up, as if it had been sent from here.
    action("quit")
    app.wait(5)
    content = json.loads(stored("faxes.json"))
    content["sent"] = [{"id": i, "date": "2026-12-28T10:00:00", "number": "03023125014", "name": None, "line": "4711",
                        "title": "Brief", "pages": 1, "fine": True, "failure": None} for i in (2, 1)]
    for i in (1, 2):
        with open(f"{folder}/sent-{i}.pdf", "w") as f:
            f.write("x" * 30000)
    with open(f"{folder}/faxes.json", "w") as f:
        json.dump(content, f)
    record()
    start_again_from_end()
    preferences()
    press("Daten")
    see("2 Faxe")
    see("Seit ")
    shot("174-data")
    open_row("Alle Daten löschen …")
    see("Alle Daten löschen?")
    careful()
    shot("175-ask-all")
    press_in_dialog("Löschen")
    see("Daten gelöscht")
    see("Nichts gespeichert")
    assert not [f for f in os.listdir(folder) if f.startswith("sent-")], os.listdir(folder)
    shot("176-nothing")
    close("Auf diesem Rechner")
    action("forget")
    see("Verbindung zur Box trennen?")
    shot("177-disconnect")
    assert stored("hidden.json")
    box = node("Auch Anrufarchiv, gesendete Faxe und Aufzeichnungen auf diesem Rechner löschen", "check box")
    for _ in range(6):
        if box.get_state_set().contains(Atspi.StateType.FOCUSED):
            break
        key(0xFF09)  # Tab
        time.sleep(0.1)
    key(0x20)
    time.sleep(0.3)
    assert box.get_state_set().contains(Atspi.StateType.CHECKED), "not checked"
    press_in_dialog("Trennen")
    see("Mit der Box verbinden")
    assert not stored("hidden.json")
    ok("nothing left")
    action("quit")
    app.wait(5)


def names():
    return [n for _, n in texts()]


def news():
    """Everything new stands on the overview until it is done or dismissed."""
    global app
    action("maximize", GLib.Variant("b", True))
    see("Nachricht von Praxis Dr. Lindner")
    see("Update für Repeater Flur")
    time.sleep(0.5)
    shot("150-news")
    for line in ("missed 02214710233", "missed 02214710233", "anonymous", "", "fax", "join"):
        fake.write(line + "\n")
        time.sleep(0.3)
    see("2 Anrufe verpasst")
    see("Fax von Marlene Vogt")
    see("Neues Gerät: ")
    see("weitere anzeigen")
    assert "Update für Repeater Flur" not in names(), "more than five rows"
    time.sleep(0.5)
    shot("151-many")
    button = next(n for _, n in texts() if "weitere anzeigen" in n)
    open_row(button)
    see("Update für Repeater Flur")
    shot("152-all")
    action("maximize", GLib.Variant("b", False))
    time.sleep(0.8)
    shot("153-normal")
    action("maximize", GLib.Variant("b", True))
    time.sleep(0.5)

    # Done with one of them.
    device = next(n for _, n in texts() if n.startswith("Neues Gerät: "))
    open_row(device)
    see("Internet erlauben")
    go("Übersicht")
    gone("Neues Gerät: ")
    open_row("Update für Repeater Flur")
    see("Abbrechen")
    press_in_dialog("Abbrechen")

    action("quit")
    app.wait(5)


def old_news():
    """Dismissed once, and the switches next to it."""
    global app
    action("maximize", GLib.Variant("b", True))
    fake.write("missed 02214710233\nmissed 02214710233\n")
    time.sleep(0.3)
    fake.write("fax\n")
    see("2 Anrufe verpasst")
    see("Fax von Marlene Vogt")

    # The same switches are on two pages.
    switch("Rufumleitung")
    time.sleep(0.5)
    on = is_on("Rufumleitung")
    go("Box-Einstellungen")
    time.sleep(0.5)
    assert is_on("Rufumleitung") == on, "the pages differ"
    switch("Rufumleitung")
    time.sleep(0.5)
    go("Übersicht")
    assert is_on("Rufumleitung") != on, "the pages differ"
    ok("the switches agree")
    switch("Gastzugang")
    see("QR-Code anzeigen")
    time.sleep(0.5)
    shot("155-guest")
    press("QR-Code anzeigen")
    see("Kennwort anzeigen")
    key(0xFF1B)
    gone("Kennwort anzeigen")

    press("Alles gesehen")
    gone("Alles gesehen")
    gone("2 Anrufe verpasst")
    time.sleep(0.5)
    shot("154-nothing-new")
    go("Anrufbeantworter")
    see("Neu")
    go("Fax")
    see("Neu")
    ok("messages and faxes stay new")
    action("quit")
    app.wait(5)
    app = subprocess.Popen([binary])
    see("Letzte Anrufe")
    time.sleep(1.5)
    assert "Alles gesehen" not in names(), names()
    ok("stays dismissed")
    fake.write("missed 03023125014\n")
    time.sleep(0.3)
    action("refresh")
    see("1 Anruf verpasst")
    action("quit")
    app.wait(5)


def wide_faxes():
    """Nothing is read unasked, and nothing gets lost in a smaller window."""
    global app
    action("maximize", GLib.Variant("b", True))
    since = len(notes())
    fake.write("fax\n")
    note("AddNotification", "Fax von Marlene Vogt", since)
    go("Fax")
    see("Kein Fax ausgewählt")
    see("Neu")
    time.sleep(0.6)
    see("Neu")
    shot("137-fax-new")
    open_row("Marlene Vogt")
    until(lambda: any(r == "image" and n.startswith("Seite 1") for r, n in texts()), "no page")
    gone("Neu")
    until(lambda: chosen() == ["Marlene Vogt"], f"chosen {chosen()}")
    shot("138-fax")
    for name, number in (("Anrufbeantworter", 139), ("WLAN", 140), ("Internet", 141), ("Box-Einstellungen", 142)):
        go(name)
        time.sleep(0.5)
        shot(f"{number}-page")

    # Smaller again: what the user opened stays, and the list is behind it.
    go("Fax")
    action("maximize", GLib.Variant("b", False))
    time.sleep(1)
    shot("143-smaller")
    press("Zurück")
    see("Empfangen")
    assert not chosen(), chosen()
    shot("144-list")
    go("Anrufe")
    time.sleep(0.5)
    shot("145-calls")

    # A new fax that nobody has read is no news after the next start.
    action("unread-fax", GLib.Variant("u", 7))
    see("Als neu markiert")
    action("quit")
    app.wait(5)
    since = len(notes())
    app = subprocess.Popen([binary])
    go("Fax")
    see("Neu")
    time.sleep(1)
    assert not any("Fax von" in json.dumps(n, ensure_ascii=False) for n in notes()[since:]), notes()[since:]
    ok("reports a fax once")
    action("quit")
    app.wait(5)


def open_row(title):
    """Presses a row in a list."""
    see(title)
    action("press-row", GLib.Variant("s", title))
    time.sleep(0.5)


def preferences():
    action("preferences")
    see("Benachrichtigungen")
    time.sleep(0.5)


def close(title=None):
    time.sleep(0.4)
    key(0xFF1B)  # Escape
    if title:
        # With a toast in the dialog, the first one only takes that away.
        time.sleep(0.8)
        if any(title in n for _, n in texts()):
            key(0xFF1B)
        gone(title)
    time.sleep(0.5)


def field(name):
    return node(name, "text", "entry").get_editable_text_iface()


def banners(on=None):
    """The setting of the desktop, in the session of the test."""
    # A process of its own, or it would only see what it has read before.
    place = ["org.gnome.desktop.notifications", "show-banners"]
    if on is not None:
        subprocess.run(["gsettings", "set", *place, str(on).lower()], check=True)
    return subprocess.run(["gsettings", "get", *place], check=True, capture_output=True, text=True).stdout.strip() == "true"


def calling():
    """Calls out of the app, hanging up, and calls that others take."""
    go("Anrufe")
    see("Nimm „Mobilteil 1“ ab")
    press("Auflegen")
    gone("Nimm „Mobilteil 1“ ab")

    log = f"{os.environ['HOME']}/players"
    here = os.path.dirname(__file__)
    players = [subprocess.Popen(["python3", "-I", f"{here}/player.py", *p, log]) for p in (("one", "Playing"), ("two", "Paused"))]
    # An app for phone links that is there already.
    apps = f"{os.environ['XDG_DATA_HOME']}/applications"
    os.makedirs(apps)
    with open(f"{apps}/other.desktop", "w") as f:
        f.write("[Desktop Entry]\nType=Application\nName=Andere App\nExec=true %u\nMimeType=x-scheme-handler/tel;\n")
    subprocess.run(["xdg-mime", "default", "other.desktop", "x-scheme-handler/tel"], check=True)
    with open(os.path.dirname(__file__) + f"/../../data/{APP}.desktop") as f:
        text = f.read().replace("Exec=klingeldraht", f"Exec={binary}")
    with open(f"{apps}/{APP}.desktop", "w") as f:
        f.write(text)
    time.sleep(0.5)
    preferences()
    press("Telefon")
    see("Bisher mit Andere App geöffnet")
    shot("48-links")
    press("Klingeldraht verwenden")
    see("Klingeldraht wählt Nummern auf Webseiten")
    see("Wenn du aus der App anrufst")
    switch("Musik anhalten")
    switch("Nicht stören")
    shot("40-preferences-phone")
    close("Wenn du aus der App anrufst")

    # A click on a website
    subprocess.run([binary, "tel:%2396*5*"], check=True)
    see("Dieser Link enthält keine Telefonnummer")
    subprocess.run([binary, "tel:+4940-66969118"], check=True)
    see("040 66969-118 · Privat")
    shot("49-link")
    close("Abheben startet den Anruf")

    go("Anrufe")
    press("Nummer wählen …")
    see("Abheben startet den Anruf")
    field("Name oder Nummer").set_text_contents("albrecht")
    see("23125077 · Privat")
    shot("41-dial-number")
    press_in_dialog("Anrufen")
    see("Gib eine Nummer ein oder wähle eine aus dem Telefonbuch")
    field("Name oder Nummer").set_text_contents("vogt")
    time.sleep(0.4)
    shot("42-dial-hit")
    press_in_dialog("Anrufen")
    see("Nimm „Mobilteil 1“ ab")
    shot("43-ringing")
    fake.write("pick up\n")
    see("Wählt …")
    shot("44-dialing")
    fake.write("answer\n")
    gone("Wählt …")
    see("00:01")
    until(lambda: not banners(), "still disturbs")
    before = len(notes())
    fake.write("03023125014\ntake\n")
    note("AddNotification", '"priority": "urgent"', before)
    see("Laufende Gespräche")
    shot("45-talks")
    go("Übersicht")
    see("Laufende Gespräche")
    shot("46-overview")
    fake.write("end\n")
    see("Laufendes Gespräch")
    fake.write("\n")
    gone("Laufendes Gespräch")
    until(lambda: open(log).read() == "one Paused\none Playing\n", f"music: {open(log).read()}")
    ok("pauses the music, but only what was playing")
    until(banners, "no notifications after the call")
    ok("no notifications during the call")
    # Somebody wants to see them nevertheless, and then no longer.
    fake.write("03023125014\ntake\n")
    until(lambda: not banners(), "still disturbs")
    banners(True)
    time.sleep(0.3)
    banners(False)
    time.sleep(0.3)
    fake.write("end\n\n")
    gone("Laufendes Gespräch")
    time.sleep(0.5)
    until(lambda: not banners(), "changed what the user wanted")
    banners(True)
    ok("leaves the choice to the user")
    for player in players:
        player.kill()

    # Missed without a word from the call monitor.
    since = len(notes())
    fake.write("missed 02214710233\n")
    time.sleep(0.3)
    action("refresh")
    note("AddNotification", "Verpasster Anruf: 02214710233", since)
    # The answering machine has one, too.
    until(lambda: texts().count(("label", "1")) == 2, "no count")
    shot("47-count")
    go("Anrufe")
    until(lambda: texts().count(("label", "1")) == 1, "count is still there")
    note("RemoveNotification", "missed-before", since)
    since = len(notes())
    fake.write("02214710233\n")
    note("AddNotification", "Nicht im Telefonbuch · auf 4711", since)
    note("AddNotification", "Sperren …", since)
    fake.write("\n")
    note("AddNotification", "Verpasster Anruf: 02214710233", since)
    action("add-contact", GLib.Variant("s", "02214710233"))
    see("Kontakt hinzufügen")
    close()


KEY = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
HOME_FILE = f"""[Interface]
PrivateKey = {KEY}
Address = 192.168.178.202/24
DNS = 192.168.178.1
DNS = fritz.box

[Peer]
PublicKey = {KEY}
PresharedKey = {KEY}
AllowedIPs = 192.168.178.0/24,0.0.0.0/0
Endpoint = beispiel.example.net:51820
PersistentKeepalive = 25
"""


def vpn():
    """Sets up the way home, switches it, and removes it."""
    downloads = os.environ["HOME"] + "/Downloads/"

    def told(text):
        until(lambda: text in open(f"{out}/network.txt").read().splitlines(), f"no {text!r} in the network")
        ok(f"network {text!r}")

    print("no name", file=fake)
    go("Internet")
    see("Erreiche dein Heimnetz von überall")
    shot("70-before")
    press("VPN nach Hause")
    see("Von außen nicht erreichbar")
    shot("71-unreachable")
    print("name", file=fake)
    see("Zugang auf der Box anlegen")
    see("beispiel.example.net")
    see("Im Ordner „Downloads“")
    shot("72-steps")
    with open(downloads + "notes.conf", "w") as f:
        f.write("[Something]\nelse = 1\n")
    time.sleep(0.5)
    gone("Datei gefunden")
    with open(downloads + "wg_config.conf.part", "w") as f:
        f.write(HOME_FILE.replace("beispiel", "fremd"))
    os.rename(downloads + "wg_config.conf.part", downloads + "wg_config.conf")
    see("Datei gefunden")
    see("Führt zu einer anderen Adresse")
    shot("73-other")
    press_in_dialog("Zurück")
    see("Zugang auf der Box anlegen")
    time.sleep(1)
    with open(downloads + "wg_config (1).conf", "w") as f:
        f.write(HOME_FILE)
    see("Sie gehört zu deiner Box.")
    gone("Führt zu einer anderen Adresse")
    shot("74-found")
    press("Einrichten")
    see("VPN ist eingerichtet")
    assert sorted(os.listdir(downloads)) == ["notes.conf", "wg_config.conf"], "wrong file deleted"
    told(f"add Zuhause wireguard autoconnect=False permissions=['user:{GLib.get_user_name()}:'] keys=True")
    told("allowed 192.168.178.0/24")
    see("Ausgeschaltet")
    switch("VPN nach Hause")
    see("Eingeschaltet")
    told("on")
    shot("75-on")
    see("Nur das Heimnetz")
    open_row("Darüber läuft")
    key(0xFF54)
    key(0xFF0D)
    told("allowed 192.168.178.0/24 0.0.0.0/0")
    see("Alles")
    shot("76-everything")
    switch("VPN nach Hause")
    see("Ausgeschaltet")
    told("off")
    open_row("VPN entfernen …")
    see("VPN entfernen?")
    careful()
    shot("77-remove")
    press("Entfernen")
    see("Erreiche dein Heimnetz von überall")
    told("delete")


def found_vpn():
    """A connection that was there before is switched, but not changed."""
    global app
    see("Heimweg · Ausgeschaltet")
    go("Internet")
    see("Heimweg · Ausgeschaltet")
    gone("VPN entfernen …")
    gone("Darüber läuft")
    shot("78-found")
    switch("VPN nach Hause")
    see("Heimweg · Eingeschaltet")
    switch("VPN nach Hause")
    see("Heimweg · Ausgeschaltet")
    assert open(f"{out}/network.txt").read().split() == ["on", "off"]
    ok("only switches it")

    # Away from home, nobody tells the names of the router.
    action("quit")
    app.wait(5)
    print("no name", file=fake)
    print("pause", file=fake)
    time.sleep(0.3)
    app = subprocess.Popen([binary])
    go("Internet")
    see("Heimweg · Ausgeschaltet")
    print("resume", file=fake)
    action("forget")
    see("Verbindung zur Box trennen?")
    press_in_dialog("Trennen")
    time.sleep(0.5)
    assert "uuid-Heimweg" not in open(f"{os.environ['XDG_CONFIG_HOME']}/klingeldraht/settings.ini").read()
    ok("forgets it with the router")


def phone():
    """Makes this computer a phone, and calls with it."""
    def group():
        action("preferences")
        press("Telefon")

    group()
    see("Mit Headset oder Lautsprecher")
    shot("80-before")
    press("Am Rechner telefonieren")
    see("Klingeldraht legt dafür auf der Box ein IP-Telefon an")
    see("Klingelt bei")
    shot("81-plan")
    press("Weiter")
    see("An der Box bestätigen")
    see("Taste an der Box drücken")
    see("Wartet auf die Bestätigung")
    shot("82-confirm")
    print("confirm", file=fake)
    see("Ton prüfen")
    see("Sprich etwas")
    shot("83-sound")
    press("Fertig")
    see("Angemeldet, intern **620")
    see("Klingelt über")
    shot("84-after")
    close("Klingelt über")

    # Somebody calls. The main window is in front, so the call shows itself.
    before = len(notes())
    print("03023125014", file=fake)
    see("Ruft 4711 an")
    see("Annehmen")
    note("AddNotification", "Annehmen", before)
    shot("85-rings")
    press("Annehmen")
    see("0:01")
    see("Mikrofon und Lautsprecher")
    shot("86-talk")
    press("Stumm")
    press("Ziffern")
    press("2")
    press("#")
    see("Gewählt: 2#")
    shot("87-keys")
    see("Dieser Rechner")
    # Somebody else knocks and is ignored.
    before = len(notes())
    print("022147102330", file=fake)
    note("AddNotification", "Annehmen hält das laufende Gespräch", before)
    action("phone-hang-up")
    see("Annehmen")
    press("Ignorieren")
    gone("Annehmen")
    print("", file=fake)
    time.sleep(1)

    # Calling somebody.
    action("dial", GLib.Variant("(ss)", ("03023125014", "Jonas")))
    see("Dieser Rechner wählt 03023125014.")
    shot("88-ask")
    press_in_dialog("Anrufen")
    see("Es klingelt …")
    shot("89-dials")
    print("answer", file=fake)
    see("0:01")
    before = len(notes())
    press_in_dialog("Schließen")
    note("AddNotification", "Das Gespräch läuft weiter", before)
    action("phone-show")
    see("Mikrofon und Lautsprecher")
    print("end talk", file=fake)
    gone("Mikrofon und Lautsprecher")
    action("dial", GLib.Variant("(ss)", ("03023125999", "Arztpraxis")))
    press_in_dialog("Anrufen")
    see("Besetzt")
    shot("90-busy")
    gone("Besetzt")
    action("dial-number")
    see("Telefonieren mit")
    see("Wählt sofort, ohne abzuheben")
    shot("91-dial")
    close("Telefonieren mit")

    group()
    see("Angemeldet, intern **620")
    switch("Am Rechner telefonieren")
    see("Ausgeschaltet")
    switch("Am Rechner telefonieren")
    see("Angemeldet, intern **620")
    open_row("Telefon entfernen …")
    see("Telefon entfernen?")
    careful()
    press("Entfernen")
    see("Mit Headset oder Lautsprecher")


def two_calls():
    """Hold, switch, and bring two others together."""
    def holds():
        with open(f"{os.environ['HOME']}/box.log") as f:
            before = sum(line.startswith("holds") for line in f)
        print("holds", file=fake)
        return until(lambda: [line for line in open(f"{os.environ['HOME']}/box.log") if line.startswith("holds")][before:],
                     "no answer")[0].split()[1:]

    def held(count):
        until(lambda: holds()[0] == str(count), f"not {count} on hold")
        ok(f"{count} on hold at the router")

    action("preferences")
    press("Telefon")
    phone_ready()
    close("Klingelt über")
    print("03023125014", file=fake)
    see("Ruft 4711 an")
    press("Annehmen")
    see("0:01")
    see("Weiterverbinden …")
    shot("150-talk")
    press("Halten")
    see("Gehalten · ")
    held(1)
    shot("151-held")
    press("Fortsetzen")
    gone("Gehalten · ")
    held(0)

    # Ask somebody else first.
    open_row("Weiterverbinden …")
    see("Telefone an der Box")
    see("Alle (Rundruf)")
    time.sleep(0.5)
    shot("152-whom")
    write("Name oder Nummer", "030 23125999")
    press_in_dialog("Anrufen")
    see("Besetzt")
    see("Gehalten")
    shot("153-busy")
    held(1)
    press("Fortsetzen")
    gone("Besetzt")
    held(0)
    open_row("Weiterverbinden …")
    see("Telefone an der Box")
    write("Name oder Nummer", "Marlene")
    see("Marlene Vogt")
    write("Name oder Nummer", "04066969118")
    press_in_dialog("Anrufen")
    see("Es klingelt …")
    time.sleep(0.3)
    shot("154-asks")
    print("answer", file=fake)
    see("0:01")
    see("Verbinden")
    shot("155-two")
    press("Wechseln")
    time.sleep(0.5)
    held(1)
    shot("156-switched")
    press("Ziffern")
    time.sleep(0.5)
    shot("157-keys")
    press("Ziffern")

    # It does not work at first.
    print("no join", file=fake)
    press("Verbinden")
    see("Nicht verbunden, beide sind noch da")
    shot("158-not-joined")
    print("join works", file=fake)
    time.sleep(0.2)
    press("Verbinden")
    gone("Mikrofon und Lautsprecher")
    assert holds() == ["0", "1"], holds()
    see("Beide sind miteinander verbunden")

    # Somebody else calls, and the first one is there again afterwards.
    print("03023125014", file=fake)
    see("Ruft 4711 an")
    press("Annehmen")
    see("0:01")
    before = len(notes())
    print("022147102330", file=fake)
    note("AddNotification", "Annehmen hält das laufende Gespräch", before)
    calls = [n for n in notes()[before:] if "phone-answer" in json.dumps(n)]
    action("phone-answer", GLib.Variant("u", int(re.search(r"phone-answer.*?(\d+)", json.dumps(calls[-1]))[1])))
    see("Gehalten")
    see("022147102330")
    held(1)
    before = len(notes())
    print("022147102331", file=fake)
    note("AddNotification", "Annehmen beendet das laufende Gespräch", before)
    print("missed", file=fake)
    print("end last", file=fake)
    see("Gehalten · ")
    shot("159-waits")
    press("Fortsetzen")
    held(0)
    press("Auflegen")
    gone("Mikrofon und Lautsprecher")


def phoneblock_group():
    action("preferences")
    press("Telefon")
    see("Vor Werbeanrufern warnen")


def phoneblock_link(answer):
    press_in_dialog("Einrichten …")
    see("Nur ein Stück Prüfsumme")
    time.sleep(0.4)
    shot("140-about")
    press("Weiter")
    see("BKTR-WMQX")
    see("Wartet auf die Bestätigung")
    shot("141-code")
    print(answer, file=fake)


def spam():
    """Warnings of likely spam callers, with a pretend PhoneBlock."""
    def told():
        with open(f"{os.environ['HOME']}/box.log") as f:
            before = f.read().count("told")
        print("told", file=fake)
        return until(lambda: [line for line in open(f"{os.environ['HOME']}/box.log") if line.startswith("told")][before:],
                     "no answer")[0]

    # Nobody is asked before.
    print("02214710233", file=fake)
    note("AddNotification", "02214710233 ruft an", 0)
    print("", file=fake)
    time.sleep(1)
    assert told().startswith("told [] []"), told()
    ok("off at first")

    phoneblock_group()
    open_row("Vor Werbeanrufern warnen")
    shot("139-before")
    phoneblock_link("no link")
    see("Bei PhoneBlock abgelehnt")
    press("Abbrechen")
    time.sleep(0.5)
    phoneblock_link("link")
    see("Klingeldraht warnt jetzt vor Werbeanrufern")
    see("Verbunden seit")
    assert is_on("Vor Werbeanrufern warnen") and not is_on("Treffer melden")
    shot("142-linked")
    close("Verbunden seit")

    since = len(notes())
    print("02214710233", file=fake)
    note("AddNotification", "02214710233 ruft an", since)
    note("AddNotification", "Vermutlich Werbung: 02214710233", since)
    note("AddNotification", "34 Meldungen bei PhoneBlock · auf 4711", since)
    since = len(notes())
    print("", file=fake)
    note("AddNotification", "Verpasster Anruf: 02214710233", since)
    note("AddNotification", "34 Meldungen bei PhoneBlock", since)
    # Known in the phone book, and one without enough reports.
    for number in ("03023125014", "04066969133"):
        since = len(notes())
        print(number, file=fake)
        note("AddNotification", "ruft an", since)
        print("", file=fake)
        time.sleep(1)
        assert not any("PhoneBlock" in json.dumps(n) for n in notes()[since:]), notes()[since:]
    asked = re.findall(r'"(.*?)"', told())
    assert len(asked) == 2 and all(len(a) == 4 for a in asked), asked
    ok("asks only for strangers, and only with a part of the checksum")

    go("Anrufe")
    see("Vermutlich Werbung · ")
    shot("143-calls")
    action("report-spam", GLib.Variant("s", "02214710233"))
    see("Worum ging es?")
    shot("144-report")
    press("Melden")
    see("Nummer gemeldet")
    assert '("+492214710233", Some("E_ADVERTISING"))' in told(), told()

    # Report hits, too. The same caller is not looked up again.
    phoneblock_group()
    switch("Treffer melden")
    close("Verbunden seit")
    since = len(notes())
    print("02214710233", file=fake)
    note("AddNotification", "Vermutlich Werbung: 02214710233", since)
    until(lambda: '("00492214710233", None)' in told(), "not reported")
    assert len(re.findall(r'"[0-9a-f]{4}"', told())) == 2, told()
    print("", file=fake)
    ok("reports the hit")

    # The user has taken the access back at PhoneBlock.
    print("unlink", file=fake)
    print("02214710277", file=fake)
    phoneblock_group()
    see("PhoneBlock akzeptiert diese App nicht mehr")
    shot("145-lost")
    print("", file=fake)
    press("Daten")
    see("1 Nummer")
    shot("146-data")
    action("delete-spam")
    see("Werbeanrufer vergessen?")
    careful()
    press_in_dialog("Löschen")
    gone("1 Nummer")


def spam_here():
    """The same on this computer as a phone, and disconnecting."""
    phoneblock_group()
    phone_ready()
    open_row("Vor Werbeanrufern warnen")
    phoneblock_link("link")
    see("Verbunden seit")
    close("Verbunden seit")
    print("02214710277", file=fake)
    see("Vermutlich Betrug\n120 Meldungen bei PhoneBlock")
    shot("147-rings")
    print("", file=fake)
    gone("Vermutlich Betrug")
    phoneblock_group()
    press("Trennen …")
    see("PhoneBlock trennen?")
    careful()
    press_in_dialog("Trennen")
    see("PhoneBlock getrennt")
    see("Mit der gemeinsamen Liste von PhoneBlock")
    close("Mit der gemeinsamen Liste von PhoneBlock")


def overview_search():
    """What GNOME asks for its overview, and what happens with a click there."""
    with open(os.path.dirname(__file__) + f"/../../data/{APP}.search-provider.ini") as f:
        provider = dict(line.strip().split("=", 1) for line in f if "=" in line)

    def ask(method, kind, *arguments):
        return bus.call_sync(provider["BusName"], provider["ObjectPath"], "org.gnome.Shell.SearchProvider2",
                             method, GLib.Variant(kind, arguments), None, 0, 5000, None).unpack()

    press("Schließen")
    time.sleep(0.5)
    assert not texts()
    (found,) = ask("GetInitialResultSet", "(as)", ["vogt"])
    assert len(found) >= 1, found
    (metas,) = ask("GetResultMetas", "(as)", [*found, "0900 1\nVogt"])
    print("found", metas)
    assert [m["id"] for m in metas] == found and all("Vogt" in m["name"] and m["icon"] for m in metas)
    assert ask("GetSubsearchResultSet", "(asas)", found, ["vogt", "marlene"])[0] == found
    for nothing in (["v"], [], ["gibtesnicht"]):
        assert ask("GetInitialResultSet", "(as)", nothing) == ([],)
    assert not texts(), "a search opens no window"
    ok("finds contacts without a window")

    # Nobody else can have the router call what is not in the phone book.
    ask("ActivateResult", "(sasu)", "0900 1\nVogt", ["vogt"], 0)
    see("Letzte Anrufe")
    time.sleep(1)
    assert not any("anrufen?" in n for _, n in texts())
    ok("refuses strange numbers")
    for _ in range(2):
        ask("ActivateResult", "(sasu)", found[0], ["vogt"], 0)
        see(f"{metas[0]['name']} anrufen?")
        time.sleep(0.5)
    assert sum("anrufen?" in n and r == "label" for r, n in texts()) == 1, texts()
    shot("150-ask")
    press("Abbrechen")
    gone("anrufen?")

    go("Telefonbuch")
    press("Gesperrt")
    gone("Praxis Dr. Lindner")
    time.sleep(0.5)
    ask("LaunchSearch", "(asu)", ["vogt", "marlene"], 0)
    see(metas[0]["name"])
    gone("Praxis Dr. Lindner")
    shot("151-more")
    assert node(metas[0]["name"], "label"), "only for a moment"


def phone_ready():
    """Makes this computer a phone, from its preferences."""
    press("Am Rechner telefonieren")
    press("Weiter")
    see("Wartet auf die Bestätigung")
    print("confirm", file=fake)
    see("Ton prüfen")
    press("Fertig")
    see("Angemeldet, intern **620")


CARDS = """BEGIN:VCARD
VERSION:3.0
FN:Jonas Albrecht
TEL;TYPE=CELL:0171 3920021
END:VCARD
BEGIN:VCARD
VERSION:3.0
FN:Fahrradladen Speiche
TEL;TYPE=WORK:040 66969-133
END:VCARD
BEGIN:VCARD
VERSION:2.1
N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Kr=C3=BCger;Ida
TEL;CELL:+49 171 3920044
END:VCARD
BEGIN:VCARD
VERSION:3.0
FN:Ohne Nummer
EMAIL:ohne@example.org
END:VCARD
"""


def address_book():
    """Puts an invented contact in the address book of this session."""
    eds = "org.gnome.evolution.dataserver"

    def call(name, path, method, arguments=None):
        return bus.call_sync(name, path, method.rpartition(".")[0], method.rpartition(".")[2],
                             arguments, None, 0, 20000, None).unpack()

    path, name = call(f"{eds}.AddressBook10", "/org/gnome/evolution/dataserver/AddressBookFactory",
                      f"{eds}.AddressBookFactory.OpenAddressBook", GLib.Variant("(s)", ("system-address-book",)))
    call(name, path, f"{eds}.AddressBook.Open")
    card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Klempnerei Rohrbach\r\nTEL;TYPE=WORK:0221 47102-33\r\nEND:VCARD"
    call(name, path, f"{eds}.AddressBook.CreateContacts", GLib.Variant("(asu)", ([card], 0)))
    call(name, path, f"{eds}.AddressBook.Close")


def record():
    """A month of usage, as if the app had run all the time."""
    now = datetime.datetime.now().replace(microsecond=0)
    parts = [18, 28, 14, 44, 62, 24, 16, 22, 38, 12, 30, 56, 70, 26, 18, 20, 34, 24, 42, 66, 76, 32, 16, 24, 48, 82, 72,
             36, 22, 14]
    days = {str((now - datetime.timedelta(days=29 - i)).date()): {"down": n * 900_000_000, "up": n * 110_000_000}
            for i, n in enumerate(parts)}
    since = now - datetime.timedelta(seconds=1051200)
    events = [{"Outage": {"from": None, "to": (since - datetime.timedelta(days=9 - i)).isoformat()}} for i in range(6)]
    events += [{"Outage": {"from": (since - datetime.timedelta(minutes=7)).isoformat(), "to": since.isoformat()}},
               {"Address": {"at": since.isoformat(), "address": "203.0.113.42"}}]
    folder = f"{os.environ['XDG_DATA_HOME']}/klingeldraht"
    os.makedirs(folder, exist_ok=True)
    with open(f"{folder}/news.json", "w") as f:
        json.dump({"outages": "2026-01-01T00:00:00"}, f)
    with open(f"{folder}/connection.json", "w") as f:
        json.dump({"days": days, "events": events, "since": since.isoformat(), "ipv4": "203.0.113.42"}, f)


def line():
    home = os.environ["HOME"]
    see("Internet war")
    see("Heute ")
    go("Internet")
    see("Datenverbrauch")
    see("14,1 GB")
    see("22,2 GB")
    see("Höchstwert 82,8 GB")
    time.sleep(1)
    shot("110-internet")
    fake.write("traffic\n")
    see("17,5 GB")
    for _ in range(16):
        key(0xFF09)
    see("Ausfall von 7 Minuten")
    see("Neue Adresse 203.0.113.42")
    time.sleep(0.5)
    shot("111-log")
    open_row("Ältere Einträge anzeigen")
    gone("Ältere Einträge anzeigen")
    go("Übersicht")
    gone("Internet war")
    go("Internet")

    since = len(notes())
    fake.write("offline\n")
    note("AddNotification", "Die Internetverbindung ist unterbrochen", since)
    see("Keine Verbindung")
    fake.write("online\n")
    note("AddNotification", "Die Internetverbindung ist wieder da", since)
    see("Neue Adresse 203.0.113.77")
    shot("112-after-outage")

    node("Weitere Optionen", "toggle button").get_action_iface().do_action(0)
    see("Verbindungsprotokoll exportieren …")
    shot("113-menu")
    key(0xFF1B)
    time.sleep(0.5)
    day = datetime.date.today()
    action("export-usage")
    see("Datei gespeichert")
    action("export-connection")
    until(lambda: os.path.exists(f"{home}/Verbindungsprotokoll {day}.csv"), "no file")
    usage = open(f"{home}/Datenverbrauch {day}.csv", encoding="utf-8-sig").read()
    log = open(f"{home}/Verbindungsprotokoll {day}.csv", encoding="utf-8-sig").read()
    assert len(usage.splitlines()) == 31 and str(day) in usage, usage
    assert "Neue Adresse" in log and ",7," in log, log

    go("Box-Einstellungen")
    open_row("Entsperren")
    see("Volle Rechte nötig")
    time.sleep(0.6)
    password("Beispiel-1")
    press("Entsperren")
    see("FRITZ!OS 8.54")
    open_row("Ereignisprotokoll")
    see("Internetverbindung wurde getrennt.")
    time.sleep(0.6)
    shot("114-events")
    action("search")
    time.sleep(0.5)
    for letter in "drucker":
        key(ord(letter))
    gone("Internetverbindung wurde getrennt.")
    see("WLAN-Gerät abgemeldet")
    shot("115-search")
    press("Speichern unter …")
    until(lambda: os.path.exists(f"{home}/Ereignisprotokoll {day}.txt"), "no file")
    assert len(open(f"{home}/Ereignisprotokoll {day}.txt").read().splitlines()) == 90
    ok("saves the whole log")
    key(0xFF1B)
    time.sleep(0.5)
    press("Zurück")
    time.sleep(0.5)

    action("delete-record")
    see("Aufzeichnungen löschen?")
    careful()
    press("Löschen")
    see("Aufzeichnungen gelöscht")
    preferences()
    see("Datenverbrauch und Ausfälle aufzeichnen")
    shot("116-preferences")
    switch("Datenverbrauch und Ausfälle aufzeichnen")
    close("Benachrichtigungen")
    time.sleep(0.5)
    go("Internet")
    see("Adressen")
    gone("Datenverbrauch")
    ok("stops when switched off")


def books():
    home = os.environ["HOME"]
    file = f"{home}/kontakte.vcf"
    open(file, "w").write(CARDS)
    go("Telefonbuch")
    see("Jonas Albrecht")
    gone("Marlene Vogt")
    node("Weitere Optionen", "toggle button").get_action_iface().do_action(0)
    see("Als vCard exportieren …")
    gone("Telefonbuch löschen …")
    shot("100-menu")
    key(0xFF1B)
    time.sleep(0.5)
    press("Verein")
    see("Marlene Vogt")
    press("Familie")
    see("Jonas Albrecht")
    shot("101-books")

    action("test-import", GLib.Variant("s", file))
    see("2 neue Kontakte")
    see("Aus kontakte.vcf. 1 steht schon im Telefonbuch und wird ausgelassen. 1 hat keine Rufnummer.")
    shot("102-import")
    press("Importieren")
    see("2 Kontakte importiert")
    see("Ida Krüger")
    see("Mobil · +49 171 3920044")
    action("test-import", GLib.Variant("s", file))
    see("0 neue Kontakte")
    assert not node("Importieren", "button").get_state_set().contains(Atspi.StateType.SENSITIVE)
    close()

    action("add-contact", GLib.Variant("s", "02214710299"))
    see("Rufnummern")
    shot("103-new-contact")
    close()
    action("export-contacts")
    see("Kontakte gespeichert")
    saved = open(f"{home}/Familie.vcf").read()
    assert "FN:Ida Krüger" in saved and "Marlene" not in saved and "TEL;TYPE=CELL,VOICE:+49 171 3920021" in saved
    assert os.stat(f"{home}/Familie.vcf").st_mode & 0o777 == 0o600

    action("new-book")
    see("Neues Telefonbuch")
    press("Anlegen")
    see("Gib einen Namen ein")
    write("Name", "Nachbarschaftshilfe")
    shot("104-new-book")
    press("Anlegen")
    see("Telefonbuch angelegt")
    press("Nachbarschaftshilfe")
    see("Das Telefonbuch ist leer")
    shot("105-three-books")
    press("Verein")
    see("Marlene Vogt")
    action("delete-book")
    see("„Verein“ löschen?")
    careful()
    see("Auch 1 Kontakt darin wird gelöscht.")
    shot("106-delete-book")
    press("Löschen")
    see("Telefonbuch gelöscht")
    gone("Verein")
    see("Jonas Albrecht")

    address_book()
    preferences()
    press("Telefon")
    see("Anrufe und Namen")
    see("Namen aus GNOME-Kontakten")
    switch("Anrufe behalten")
    switch("Namen aus GNOME-Kontakten")
    # The focus brings them in sight.
    for _ in range(25):
        focus = next((n for n in nodes() if n.get_state_set().contains(Atspi.StateType.FOCUSED)), None)
        if focus and focus.get_name() == "Namen aus GNOME-Kontakten":
            break
        key(0xFF09)
        time.sleep(0.05)
    time.sleep(0.5)
    shot("107-preferences")
    close("Anrufe und Namen")
    go("Anrufe")
    see("Klempnerei Rohrbach")
    node("Weitere Optionen", "toggle button").get_action_iface().do_action(0)
    see("Alle Anrufe löschen …")
    shot("108-calls-menu")
    key(0xFF1B)
    time.sleep(0.5)
    print("forget", file=fake)
    print("missed 04066969118", file=fake)
    action("refresh")
    node("04066969118", "list item")  # its phone book is gone
    see("Eingehend · 01713920021 · 4 Min.")
    shot("109-archive")
    action("export-calls")
    see("Anrufe gespeichert")
    table = open(f"{home}/{time.strftime('Anrufe %Y-%m-%d.csv')}", encoding="utf-8-sig", newline="").read()
    assert table.startswith("Datum,Art,Name,Nummer,Eigene Nummer,Telefon,Minuten\r\n"), table
    assert ",Eingehend,Jonas Albrecht,01713920021,4711,Mobilteil 1,4\r\n" in table, table
    archive = f"{os.environ['XDG_DATA_HOME']}/klingeldraht/calls.json"
    assert os.stat(archive).st_mode & 0o777 == 0o600
    action("delete-archive")
    see("Archiv löschen?")
    careful()
    shot("110-delete-archive")
    press("Löschen")
    see("Archiv gelöscht")
    gone("Eingehend · 01713920021 · 4 Min.")
    node("04066969118", "list item")  # its phone book is gone

    go("Anrufbeantworter")
    see("Jonas Albrecht")
    action("save-message", GLib.Variant("(uu)", (0, 3)))
    see("Aufnahme gespeichert")
    found = [n for n in os.listdir(home) if n.startswith("Aufnahme ") and n.endswith("Praxis Dr. Lindner.wav")]
    assert found and open(f"{home}/{found[0]}", "rb").read(4) == b"RIFF", os.listdir(home)


def contacts():
    action("add-contact", GLib.Variant("s", "02214710233"))
    see("Rufnummern")
    press("Speichern")
    see("Gib einen Namen ein")
    shot("51-new-contact")
    write("Name", "Möbel & Söhne")
    press("Speichern")
    see("Kontakt gespeichert")
    see("Privat · 02214710233")
    action("edit-contact", GLib.Variant("(uu)", (0, 2)))
    see("Leere ein Feld")
    shot("50-contact")
    write("Name", "Jonas Albrecht-Vogt")
    press("Speichern")
    see("Jonas Albrecht-Vogt")
    see("Mobil, Privat")
    action("delete-contact", GLib.Variant("(uu)", (0, 2)))
    see("Kontakt löschen?")
    press("Löschen")
    gone("Jonas Albrecht-Vogt")


def join():
    action("join-by-button")
    see("WPS ist aus")
    shot("52-wps-off")
    press("Einschalten")
    see("Drücke die Taste am Gerät")
    shot("53-wps")
    if os.environ.get("LOOK"):
        close("Benachrichtigungen")
        return
    see("Gerät verbunden")
    shot("54-wps-done")
    close()


def pages():
    go("Anrufe")
    see("Eingehend · 01713920021 · 4 Min.")
    shot("5-calls")
    go("Anrufbeantworter")
    see("Jonas Albrecht")
    shot("6-messages")
    action("play-message", GLib.Variant("(uu)", (0, 3)))
    see("0:01 / 0:06")
    shot("7-playing")
    gone("Neu")
    press("Pause")
    node("Abspielen", "button", "push button")
    go("Fax")
    see("nicht abgelegt")
    see("Die Box hat das letzte Fax nicht abgelegt")
    if os.environ.get("LOOK"):
        # The router takes no faxes, so there is no test either.
        preferences()
        shot("39-preferences")
        press("Fax")
        see("Die Box nimmt von diesem Rechner keine Faxe an")
        action("test-fax")
        time.sleep(0.5)
        gone("Testfax senden")
        shot("38-preferences")
        close("Absendername")
    shot("29-fax")
    press("Hinweis schließen")
    gone("Die Box hat das letzte Fax nicht abgelegt")
    go("Telefonbuch")
    see("Jonas Albrecht")
    shot("8-contacts")
    press("Verein")
    see("Privat · 040 66969-118")
    press("Familie")
    see("Jonas Albrecht")
    if not os.environ.get("LOOK"):
        contacts()
    else:
        action("edit-contact", GLib.Variant("(uu)", (0, 2)))
        see("Kontakt bearbeiten")
        shot("50-contact")
        close()
    go("Geräte")
    see("192.168.178.5 · LAN 1")
    see("1,9 Gbit/s")
    shot("20-devices")
    if os.environ.get("LOOK"):
        mesh()
        press("Liste")
        open_row("Tablet Ida")
        see("1:24 von 2:00 Stunden")
        shot("60-device")
        press("Zurück")
        time.sleep(0.8)
    go("WLAN")
    see("2,4 GHz · 5 GHz")
    shot("21-wifi")
    join()
    go("Box-Einstellungen")
    see("Status-Mails")
    shot("28-settings")
    go("Internet")
    see("Glasfaser · seit 12 Tagen")
    see("2001:db8:42:100::/56")
    see("−18,4 dBm")
    time.sleep(3)  # for the curve to grow
    shot("22-internet")


def screenshots():
    shot("overview")
    go("Anrufe")
    see("Jonas Albrecht")
    shot("calls")
    go("Geräte")
    press("Mesh")
    see("Mesh Repeater")
    shot("mesh")
    go("Internet")
    see("Glasfaser")
    time.sleep(12)  # for the curve to grow
    shot("internet")


REMOTE = "org.gnome.Mutter.RemoteDesktop"
keys = None


def key(symbol):
    """Without a keyboard, no window ever becomes active in the headless session."""
    global keys
    if not keys:
        keys = bus.call_sync(REMOTE, "/org/gnome/Mutter/RemoteDesktop", REMOTE, "CreateSession",
                             None, None, 0, 5000, None).unpack()[0]
        bus.call_sync(REMOTE, keys, REMOTE + ".Session", "Start", None, None, 0, 5000, None)
    for pressed in (True, False):
        bus.call_sync(REMOTE, keys, REMOTE + ".Session", "NotifyKeyboardKeysym",
                      GLib.Variant("(ub)", (symbol, pressed)), None, 0, 5000, None)
        time.sleep(0.05)


key(0xFFE1)  # Shift
if os.environ.get("LINE") or os.environ.get("SHOTS"):
    record()
app = subprocess.Popen([binary])
see("Mit der Box verbinden")
see("FRITZ!Box 0000")
shot("1-login")
password("falsch")
press("Verbinden")
see("Benutzername oder Kennwort ist falsch")
shot("2-wrong-password")
password("Beispiel-1")
press("Verbinden")
if os.environ.get("LOOK") and not any(map(os.environ.get, ("VPN", "PHONE", "BOOKS", "LINE"))):  # only the pages, with the call monitor off
    see("#96*5*")
    shot("3-monitor-off")
    press("Später einrichten")
    see("Der Anrufmonitor der Box ist aus")
    shot("4-home")
    press("Einschalten …")
    see("#96*5*")
    press("Später einrichten")
    see("Der Anrufmonitor der Box ist aus")
    time.sleep(0.6)
    pages()
    app.terminate()
    sys.exit()
see("Bereit für Anrufe")
shot("3-ready")
entry = f"{os.environ['XDG_CONFIG_HOME']}/autostart/{APP}.desktop"
assert f'Exec="{binary}" --background' in open(entry).read()
ok("starts with the session")
press("Fertig")
see("Wartet auf Anrufe")
see("Letzte Anrufe")
shot("4-home")
if os.environ.get("SHOTS"):
    screenshots()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("FAX"):
    faxes()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("DEVICES"):
    devices()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("CONFIG"):
    config()
    action("quit")
    app.wait(5)
    sys.exit()
if not any(map(os.environ.get, ("LIFE", "ACTIONS", "CALLING", "START", "JOIN", "VPN", "PHONE", "BOOKS", "LINE", "WIDE", "NEWS", "DELETE", "SPAM", "SEARCH"))):
    pages()
    shortcuts()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("SEARCH"):
    overview_search()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("SPAM"):
    spam() if os.environ["SPAM"] == "1" else spam_here()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("DELETE"):
    delete_calls() if os.environ["DELETE"] == "1" else delete_faxes()
    sys.exit()
if os.environ.get("NEWS"):
    news() if os.environ["NEWS"] == "1" else old_news()
    sys.exit()
if os.environ.get("WIDE"):
    wide() if os.environ["WIDE"] == "1" else wide_faxes()
    sys.exit()
if os.environ.get("PHONE"):
    phone() if os.environ["PHONE"] == "1" else two_calls()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("BOOKS"):
    books()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("LINE"):
    line()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("VPN"):
    vpn() if os.environ["VPN"] == "1" else found_vpn()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("JOIN"):
    new_device()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("START"):
    start()
    sys.exit()
if os.environ.get("CALLING"):
    action("dial", GLib.Variant("(ss)", ("03023125014", "Praxis Dr. Lindner")))
    see("„Mobilteil 1“ klingelt. Nimmst du ab, wählt die Box 03023125014.")
    shot("11-dial")
    key(0xFF0D)
    see("Nimm das Telefon ab")
    ok("Return calls")
    calling()
    action("quit")
    app.wait(5)
    sys.exit()
if os.environ.get("ACTIONS"):
    go("Anrufe")
    see("Eingehend · 01713920021 · 4 Min.")
    number = GLib.Variant("(ss)", ("02214710233", "02214710233"))
    action("block", number)
    see("Nummer sperren?")
    careful()
    shot("9-block")
    press("Sperren")
    see("Nummer gesperrt")
    go("Telefonbuch")
    press("Gesperrt")
    see("Entsperren")
    shot("10-blocked")
    press("Entsperren")
    see("Keine Nummern gesperrt")
    shot("10a-none-blocked")
    action("delete-message", GLib.Variant("(uu)", (0, 2)))
    see("Nachricht löschen?")
    careful()
    press("Löschen")
    go("Anrufbeantworter")
    gone("Jonas Albrecht")
    go("Anrufe")
    action("search")
    time.sleep(0.5)
    for letter in "vogt":
        key(ord(letter))
    gone("Eingehend · 01713920021 · 4 Min.")
    see("Ausgehend · 04066969118 · 12 Min.")
    shot("12-search")
    key(ord("x"))
    see("Nichts gefunden")
    shot("12a-not-found")
    key(0xFF1B)  # Escape
    see("Eingehend · 01713920021 · 4 Min.")
    go("Übersicht")
    see("Wartet auf Anrufe")

    action("quit")
    app.wait(5)
    sys.exit()

go("Geräte")
press("Aufwecken")
see("Weckruf an Arbeitszimmer-PC gesendet")
go("WLAN")
switch("Gastzugang")
see("Gastzugang ist an")
see("QR-Code anzeigen")
shot("23-guests")
press("QR-Code")
see("••••••••")
assert not any("Beispiel-Heim-2026" in n for _, n in texts()), "shows the password at once"
shot("24a-code-hidden")
press("Kennwort anzeigen")
see("Beispiel-Heim-2026")
time.sleep(0.3)
shot("24-code")
key(0xFF1B)
time.sleep(0.5)
go("Übersicht")
see("5 verbunden")
shot("25-overview")

# Without a window
press("Schließen")
until(lambda: not texts(), "window still there")
assert running()
ok("runs without a window")
since = len(notes())
fake.write("03023125014\n")
note("AddNotification", "ruft an", since)
note("AddNotification", "03023125014 · auf 4711", since)
fake.write("take\n\n")
note("RemoveNotification", "ringing-0", since)
assert not any("Verpasst" in json.dumps(n) for n in notes()[since:])
since = len(notes())
fake.write("anonymous\n\n")
note("AddNotification", "Unterdrückte Nummer ruft an", since)
note("AddNotification", "Verpasster Anruf: Unterdrückte Nummer", since)

# A click on the notification
action("copy-number", GLib.Variant("s", "03023125014"))
see("Nummer kopiert")
got = subprocess.run(["wl-paste", "-n"], capture_output=True, text=True, timeout=5).stdout
assert got == "03023125014", got
ok("number is in the clipboard")

# The login survives a restart.
action("quit")
app.wait(5)
home = os.environ["HOME"]
installed = f"{home}/bin/klingeldraht"


def install():
    os.makedirs(f"{home}/bin", exist_ok=True)
    subprocess.run(["install", binary, installed], check=True)


install()
since = len(notes())
fake.write("missed 02214710233\nmissed 03023125014\n")
time.sleep(0.3)
app = subprocess.Popen([installed, "--background"])
until(running, "not started")
note("AddNotification", "2 verpasste Anrufe", since)
note("AddNotification", "Praxis Dr. Lindner, 02214710233", since)
assert not texts(), texts()
ok("starts in the background")
since = len(notes())
fake.write("03023125014\n")
note("AddNotification", "ruft an", since)
fake.write("\n")

# Updates: without a window by itself, otherwise when opening one.
def current():
    return running() and os.readlink(f"/proc/{app.pid}/exe") == installed


assert current()
install()
assert not current()
until(current, "still runs the old program")
time.sleep(1.5)
assert not texts(), texts()
ok("renews itself in the background")
since = len(notes())
fake.write("03023125014\n")
note("AddNotification", "ruft an", since)
install()
time.sleep(4)
assert not current(), "restarted while it rings"
fake.write("\n")
note("AddNotification", "Verpasst", since)
until(current, "still runs the old program after the call")
time.sleep(1)
install()
subprocess.run([installed], check=True)
see("Letzte Anrufe")
assert current()
ok("opens the window as the new program")

# The program moved, from this folder to a package for example.
press("Schließen")
action("quit")
app.wait(5)
os.remove(installed)
with open(entry) as f:
    text = f.read()
with open(entry, "w") as f:
    f.write(text.replace(binary, installed))
app = subprocess.Popen([binary])
see("Letzte Anrufe")
until(lambda: f'Exec="{binary}" --background' in open(entry).read(), "still starts the program that is gone")
ok("starts from its new place with the session")

# Switched off, the process ends with its window.
preferences()
switch("Im Hintergrund laufen")
until(lambda: not os.path.exists(entry), "still starts with the session")
close("Benachrichtigungen")
press("Schließen")
app.wait(5)
ok("ends with its window")

# Without the login, it starts from the beginning.
app = subprocess.Popen([binary])
see("Letzte Anrufe")
time.sleep(0.5)
action("forget")
see("Verbindung zur Box trennen?")
shot("30-forget")
press("Trennen")
see("Mit der Box verbinden")
see("Der Eintrag auf der Box ist noch da")
time.sleep(0.5)
shot("30-removed")
time.sleep(0.5)
press("Schließen")
app.wait(5)
app = subprocess.Popen([binary])
see("Mit der Box verbinden")
app.terminate()
ok("has forgotten the login")
