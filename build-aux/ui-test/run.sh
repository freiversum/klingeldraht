#!/usr/bin/env bash
# Headless test of the app against the pretend router, in a session of its
# own: real desktop, keyring, settings and router are not touched.
#   build-aux/ui-test/run.sh [OUTDIR]     screenshots and notifications
# LIFE=1 tests the background, updates and forgetting the login instead.
# FAX=1 tests faxes: receiving, sending and the printer.
# CONFIG=1 tests the settings of the router.
# DEVICES=1 tests the page of a device.
# ACTIONS=1 tests blocking, deleting and searching, CALLING=1 dialing and current calls.
# JOIN=1 tests the report of a new device.
# START=1 tests what is there before the router answers.
# VPN=1 tests the way home, with a pretend NetworkManager, VPN=2 one that is there already.
# PHONE=1 tests the computer as a phone, PHONE=2 two calls at once. LOOK=1 with it: dark.
# BOOKS=1 tests phone books, files, the archive and names from GNOME Contacts
# (needs evolution-data-server).
# LOOK=1 with it: dark and narrow.
# LINE=1 tests data usage, outages and the event log. LOOK=1 with it: dark and narrow.
# WIDE=1 tests a large window with people and devices next to their lists,
# WIDE=2 faxes, pages in two columns, and what happens when it gets smaller.
# DARK=1 with it: dark.
# DELETE=1 tests deleting calls and messages, DELETE=2 faxes and the data on this
# computer. DARK=1 with it: dark and narrow.
# NEWS=1 tests what is new on the overview, NEWS=2 how it goes away, and the
# switches there. DARK=1 with it: dark.
# SPAM=1 tests warnings of spam callers, with a pretend PhoneBlock, SPAM=2 those on this
# computer as a phone. DARK=1 with it: dark and narrow.
# SEARCH=1 tests what GNOME finds for the overview.
# SHOTS=1 takes the English screenshots for the README.
# LOOK=1 stops after the pages, narrow, dark, and with the call monitor and CAPI off.
set -euo pipefail
cd "$(dirname "$0")/../.."
out="${1:-target/ui-test}"; mkdir -p "$out"; out="$(realpath "$out")"
: > "$out/notifications.jsonl"
cargo build -q -p klingeldraht -p fake-box
here="$PWD/build-aux/ui-test"; bin="$PWD/target/debug"

# A runtime folder of its own, or a second document portal would take over
# the real one. Short, because socket paths have a limit.
rt="$(mktemp -d "/run/user/$(id -u)/kld-XXXX")"
tmp="$(mktemp -d)"
cleanup() {
  for m in $(awk -v rt="$rt" 'index($2, rt) == 1 {print $2}' /proc/mounts); do fusermount3 -u "$m" || true; done
  rm -rf --one-file-system "${rt:?}" "${tmp:?}"
}
trap cleanup EXIT
export XDG_RUNTIME_DIR="$rt" GDK_DEBUG=no-portals ADW_DISABLE_PORTAL=1 GIO_USE_VFS=local
export HOME="$tmp" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data" XDG_CACHE_HOME="$tmp/cache"
# The settings of the desktop lie in a file of their own.
export XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=keyfile LANGUAGE=de LANG=de_DE.UTF-8
monitor=1000x1000 port=11012 offset=0
if [ -n "${LOOK:-}" ]; then
  export ADW_DEBUG_COLOR_SCHEME=prefer-dark; monitor=360x720 port=1 offset=1
fi
[ -z "${LIFE:-}" ] || { port=11014 offset=2; }
[ -z "${FAX:-}" ] || { port=11015 offset=3; }
[ -z "${CONFIG:-}" ] || { port=11016 offset=4; }
[ -z "${SHOTS:-}" ] || { port=11019 offset=7; export LANGUAGE=en LANG=en_US.UTF-8; }
[ -z "${ACTIONS:-}" ] || { port=11018 offset=6; }
[ -z "${CALLING:-}" ] || { port=11027 offset=15; }
[ -z "${JOIN:-}" ] || { port=11029 offset=17; export KLINGELDRAHT_DEVICES=1000; }
[ -z "${START:-}" ] || { port=11028 offset=16; }
if [ -n "${WIDE:-}" ]; then
  monitor=1920x1080 port=11030 offset=18
  [ -z "${DARK:-}" ] || { export ADW_DEBUG_COLOR_SCHEME=prefer-dark; port=11031 offset=19; }
  [ "$WIDE" = 1 ] || { port=$((port + 2)) offset=$((offset + 2)); }
fi
if [ -n "${NEWS:-}" ]; then
  monitor=1920x1080 port=11035 offset=23; export KLINGELDRAHT_DEVICES=1000
  [ -z "${DARK:-}" ] || { export ADW_DEBUG_COLOR_SCHEME=prefer-dark; port=11036 offset=24; }
  [ "$NEWS" = 1 ] || { port=$((port + 2)) offset=$((offset + 2)); }
fi
if [ -n "${DELETE:-}" ]; then
  port=11039 offset=27
  [ -z "${DARK:-}" ] || { export ADW_DEBUG_COLOR_SCHEME=prefer-dark; monitor=360x720; port=11041 offset=29; }
  [ "$DELETE" = 1 ] || { port=$((port + 1)) offset=$((offset + 1)); }
fi
if [ -n "${SPAM:-}" ]; then
  port=11043 offset=31
  [ -z "${DARK:-}" ] || { export ADW_DEBUG_COLOR_SCHEME=prefer-dark; monitor=360x720; port=11044 offset=32; }
  [ "$SPAM" = 1 ] || { port=$((port + 2)) offset=$((offset + 2)); }
fi
[ -z "${SEARCH:-}" ] || { port=11049 offset=37; }
[ -z "${VPN:-}" ] || { port=11020 offset=8; [ "$VPN" = 1 ] || { port=11034 offset=22; }; }
[ -z "${PHONE:-}" ] || { port=$((11021 + offset)) offset=$((9 + offset)); [ -z "${LOOK:-}" ] || port=11022
  [ "$PHONE" = 1 ] || { port=$((port + 26)) offset=$((offset + 26)); }; }
[ -z "${BOOKS:-}" ] || { port=$((11023 + offset)) offset=$((11 + offset)); export KLINGELDRAHT_SAVE="$tmp"; }
[ -z "${LINE:-}" ] || { port=$((11025 + offset)) offset=$((13 + offset)); export KLINGELDRAHT_SAVE="$tmp" KLINGELDRAHT_RECORD=300; }
[ -z "${DEVICES:-}" ] || { port=11017 offset=5; export KLINGELDRAHT_DEVICES=1000; }
unset GNOME_KEYRING_CONTROL SSH_AUTH_SOCK DISPLAY
mkdir -p "$XDG_DATA_HOME/keyrings" "$XDG_CONFIG_HOME" "$tmp/Downloads"
printf 'XDG_DOWNLOAD_DIR="$HOME/Downloads"\n' > "$XDG_CONFIG_HOME/user-dirs.dirs"
printf login > "$XDG_DATA_HOME/keyrings/default"

timeout 58 dbus-run-session -- bash -s "$out" "$here" "$bin" "$tmp" "$monitor" "$port" "$offset" >"$out/log.txt" 2>&1 <<'INNER' && status=0 || status=$?
set -euo pipefail
out="$1"; here="$2"; bin="$3"; tmp="$4" monitor="$5" port="$6" offset="$7"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
printf test | gnome-keyring-daemon --unlock --components=secrets >/dev/null 2>&1
/usr/lib/at-spi-bus-launcher --launch-immediately & sleep 0.3
/usr/lib/at-spi2-registryd &
python3 -I "$here/notifications.py" "$out/notifications.jsonl" &
mkfifo "$tmp/box"
"$bin/fake-box" "$offset" < "$tmp/box" > "$tmp/box.log" &
exec 3> "$tmp/box"
mutter --headless --no-x11 --wayland --virtual-monitor "$monitor" --wayland-display kld >"$tmp/mutter.log" 2>&1 &
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/kld" ] && break; sleep 0.1; done
# Never the real NetworkManager.
export DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS"
[ -z "${VPN:-}" ] || python3 -I "$here/network.py" "$out/network.txt" $([ "$VPN" = 1 ] || echo found) &
export WAYLAND_DISPLAY=kld GDK_BACKEND=wayland GTK_A11Y=atspi
export KLINGELDRAHT_SILENT=1 KLINGELDRAHT_INTERVAL=250
export KLINGELDRAHT_CAPI=$((15031 + offset)) KLINGELDRAHT_PRINTER=$((18700 + offset))
# Asks for no password and changes no printer, but tells what it was asked.
mkdir -p "$tmp/bin"; printf '#!/bin/sh\necho "$@" >> "%s/pkexec"\n' "$tmp" > "$tmp/bin/pkexec"; chmod +x "$tmp/bin/pkexec"
export PATH="$tmp/bin:$PATH"
[ "$port" != 1 ] || export KLINGELDRAHT_CAPI=1
export KLINGELDRAHT_PHONEBLOCK=http://127.0.0.1:$((49100 + offset))/phoneblock
export KLINGELDRAHT_ROUTER=127.0.0.1:$((49100 + offset)):$port
python3 -I "$here/drive.py" "$bin/klingeldraht" "$tmp/box" "$out"
INNER
grep -E '^(ok|FAILED|Traceback|[A-Za-z]+Error)|klingeldraht:|CRITICAL|WARNING' "$out/log.txt" || true
exit "$status"
