#!/usr/bin/env bash
# Tests the connection home with a real NetworkManager and WireGuard, in
# namespaces of its own: the network of this computer is not touched.
set -euo pipefail
cd "$(dirname "$0")/.."
test="$(cargo test -q -p klingeldraht --no-run --message-format=json |
  python3 -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("executable") and m.get("target", {}).get("name") == "klingeldraht": print(m["executable"])' | tail -1)"
exec timeout -k 2 50 unshare --user --map-root-user --net --mount --pid --fork --kill-child bash -s "$test" <<'INNER'
set -euo pipefail
mount -t proc proc /proc
mount -t tmpfs tmpfs /run; mount -t tmpfs tmpfs /tmp
mount -t tmpfs tmpfs /etc/NetworkManager; mount -t tmpfs tmpfs /var/lib/NetworkManager
mkdir -p /run/dbus /run/NetworkManager
cat > /tmp/bus.conf <<'X'
<busconfig><type>system</type><listen>unix:path=/run/dbus/system_bus_socket</listen><auth>EXTERNAL</auth>
<policy context="default"><allow user="*"/><allow own="*"/><allow send_destination="*" eavesdrop="true"/><allow receive_sender="*"/></policy></busconfig>
X
printf '[main]\nplugins=keyfile\ndns=none\nrc-manager=unmanaged\nauth-polkit=root-only\n[logging]\nlevel=INFO\n' > /etc/NetworkManager/NetworkManager.conf
export DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket KLINGELDRAHT_NM_TEST=1
dbus-daemon --config-file=/tmp/bus.conf --fork < /dev/null
ip link set lo up
NetworkManager --debug < /dev/null > /tmp/nm.log 2>&1 &
for _ in $(seq 20); do timeout 2 nmcli -t general status < /dev/null >/dev/null 2>&1 && break; sleep 0.1; done
key() { wg genkey; }
cat > /tmp/home.conf <<X
[Interface]
PrivateKey = $(key)
Address = 192.168.178.202/24,fd00::202/64
DNS = 192.168.178.1,fd00::1
DNS = fritz.box
[Peer]
PublicKey = $(key | wg pubkey)
PresharedKey = $(wg genpsk)
AllowedIPs = 192.168.178.0/24,0.0.0.0/0,fd00::/64,::/0
Endpoint = 127.0.0.1:51820
PersistentKeepalive = 25
X
"$1" --ignored --exact nm::tests::with_a_real_network_manager < /dev/null || { tail -30 /tmp/nm.log; exit 1; }
INNER
