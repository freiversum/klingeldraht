# Technical notes

## Layout

| Folder | Content |
|---|---|
| `crates/core` | Finding the router, login, calls, phone books, messages, devices, mesh, Wi-Fi, internet, call monitor |
| `crates/fax` | Sending faxes over CAPI with `spandsp`, conversion with Ghostscript, printer for CUPS (IPP) |
| `crates/app` | The app: assistant, pages, notifications, running in the background |
| `crates/ctl` | `klingeldrahtctl`, checks the core against a real router |
| `crates/fake-box` | A pretend router with invented data, for tests and screenshots |

## Build and test

```bash
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Texts are English in the source, German in `po/de.po`. After a change run
`build-aux/languages.sh` and translate the new entries. The icon comes from
`data/icons/build.py`.

### Tests of the interface

```bash
build-aux/ui-test/run.sh           # setup and all pages
LOOK=1 build-aux/ui-test/run.sh    # narrow, dark, without the call monitor
ACTIONS=1 build-aux/ui-test/run.sh # block, delete, dial, current calls, search
FAX=1 build-aux/ui-test/run.sh     # receive, send and print faxes
CONFIG=1 build-aux/ui-test/run.sh  # settings, with and without full rights
DEVICES=1 build-aux/ui-test/run.sh # mesh, device page, parental controls, new devices
LIFE=1 build-aux/ui-test/run.sh    # background, updates, home network, forgetting the login
SHOTS=1 build-aux/ui-test/run.sh   # English screenshots for the README
```

They run headless with their own bus, keyring and settings against the pretend
router. The app is tested in German. Images land in `target/ui-test`, or in the
folder given as an argument, so several can run side by side. They need mutter,
gnome-keyring, wl-clipboard, python-gobject and `ipptool` from CUPS.

## Without a FRITZ!Box

```bash
cargo run -p fake-box
KLINGELDRAHT_ROUTER=127.0.0.1:49100:11012 cargo run -p klingeldraht
```

Careful: setting it up against the pretend router replaces a stored login.

## klingeldrahtctl

```bash
klingeldrahtctl status              # without a login
klingeldrahtctl setup               # creates the access on the router
klingeldrahtctl check               # reads everything once, shows only counts
klingeldrahtctl monitor [--private] # shows calls while it rings
```

Only `setup` changes something on the router, and `wake` wakes a device. `forget`
deletes the access from the keyring, on the router you remove it yourself.

## How it talks to the router

Documented interfaces come first: TR-064, UPnP IGD and the mesh topology. The
app never scrapes the web interface. What is not documented:

- **Call monitor** on port 1012, switched on by dialing `#96*5*`.
- **CAPI** on port 5031 for sending faxes, switched on with `#96*3*`. Answers have a
  shorter frame (`0x40`, length in one byte) than requests (`0x80`, two bytes).
- **Links into the web interface**, like `http://fritz.box/?forward=/fax`. The login
  page passes the target on.

### Things worth knowing

- `RegisterApp` creates the access. It only works from the home network.
- The certificate is remembered at the first connection. A new one is only
  accepted after a question.
- Lists come as links, some with an address of their own. Only the path is used,
  over the encrypted connection.
- If two contacts have the same number, the router takes the second one. Names
  therefore come from its list of calls first, then from the phone books.
- The call monitor reports a received fax only as RING and DISCONNECT. Whether a
  call was missed is taken from the list of calls, a few seconds later.
- Dialing is the dialling help of the router (`X_VoIP`): a phone rings, and the
  number is dialled when it is picked up. The chosen phone is a setting of the
  router and counts for every program. IP phones cannot be chosen.
- Phone links (`tel:`) only fill in the dialog, nothing is dialled without a click.
  Links with `*` or `#` are refused, they could change settings of the router.
- The call monitor knows a phone only as a number. Its name comes from the latest
  call with that phone in the list.
- `missed.json` in the data folder keeps the date and id of the newest call that was
  told and of the newest one that was looked at, never a number.
- `HostFilter` only knows IP addresses. Before each change, the app looks up the
  current one of the device and stops if it is not unique. A block takes effect
  with a delay, the app waits until the router reports it.
- Access profiles that come with the router have no name, only a kind.
- The list of devices tells band and signal only for those at the router itself.
  The mesh list has the others, in dBm. Comparing both gave percent =
  195 + 2 × dBm, which is not documented.
- FRITZ!OS 8.54 uses schema 9.6 of the mesh topology. A 5690 Pro needs about two
  seconds for it, so the devices are shown first.
- Data rates change every five seconds and are only asked for while the window
  is open.
- Protected actions may answer with 866 to 868 and want a confirmation on the
  router. That needs a token in the SOAP header, which the crate `tr064` cannot
  send yet.
- Editing a contact fetches it again and replaces only name and numbers. If it
  has changed meanwhile, the app stops.

## Fax

The router receives faxes by itself. For the app to show them, "store internally"
has to be on in its fax settings. The printer listens on port 18631, only on this
computer and only once it is set up. The test page is `testpage/`, built by
`testpage/build.py` (chromium, qrencode, IBM Plex).

```bash
# Does the router accept CAPI? Dials nothing.
cargo run -p klingeldraht-fax --example check fritz.box
# Prepare a fax without the file dialog
gapplication action de.linuxundich.Klingeldraht send-file "'/path/letter.pdf'"
```

## Notifications

GNOME only shows them for apps with an installed desktop file, whose `Exec` can be
found. `build-aux/install.sh` therefore writes the full path.
