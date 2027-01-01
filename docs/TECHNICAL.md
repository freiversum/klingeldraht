# Technical notes

## Layout

| Folder | Content |
|---|---|
| `crates/core` | Finding the router, login, calls, phone books, messages, devices, mesh, Wi-Fi, internet, call monitor |
| `crates/fax` | Sending faxes over CAPI with `spandsp`, conversion with Ghostscript, printer for CUPS (IPP) |
| `crates/sip` | The phone: login, calls and SDP over SIP |
| `crates/voice` | Its sound: RTP, codecs, echo cancellation and tones with GStreamer |
| `crates/app` | The app: assistant, pages, notifications, running in the background |
| `crates/ctl` | `klingeldrahtctl`, checks the core against a real router |
| `crates/fake-box` | A pretend router with invented data, for tests and screenshots |

### Rules of the interface

- A page that can be empty has a `Pane` (`pane.rs`): content, spinner after half a second,
  or a status page. `rows::placeholder` is only for one empty part of a page.
- A row has an arrow if it opens a page or a dialog, and a button with "…" if it asks and
  then does something. Nothing has both.
- `App::ask` chooses *Cancel* on Return, `App::offer` the action. Use `offer` only for what
  harms nobody. The tests check the focus, libadwaita moves it in narrow windows.
- `rows::add_keys` and `text::with_key` choose the access keys, translators need not.
- From 1120 sp on, the window is wide. A page with a list is a `Duo` (`duo.rs`): an
  `AdwNavigationSplitView` with the list and what is chosen in it. Rows that open
  something get a key, fill the list inside of `Duo::refill`. It opens the first row by
  itself, but not one with the class `unread`, because opening marks a fax as read.
- All other pages are `Columns` (`columns.rs`): groups in two columns from 860 px on, in
  the order they were added, and like `AdwPreferencesPage` below that. They are balanced,
  unless `break_before` says where the second one starts.
- Use `add_css_class` for an `AdwButtonRow`: setting all classes drops its own.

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
ACTIONS=1 build-aux/ui-test/run.sh # block, delete, search
CALLING=1 build-aux/ui-test/run.sh # dial, hang up, current calls, phone links
FAX=1 build-aux/ui-test/run.sh     # receive, send and print faxes
CONFIG=1 build-aux/ui-test/run.sh  # settings, with and without full rights
DEVICES=1 build-aux/ui-test/run.sh # mesh, device page, parental controls
JOIN=1 build-aux/ui-test/run.sh    # report of a new device
DELETE=1 build-aux/ui-test/run.sh  # delete calls and messages, DELETE=2 faxes and local data
START=1 build-aux/ui-test/run.sh   # what is there before the router answers
VPN=1 build-aux/ui-test/run.sh     # the way home, with a pretend NetworkManager
PHONE=1 build-aux/ui-test/run.sh   # the computer as a phone, PHONE=2 two calls, with LOOK=1 dark
SPAM=1 build-aux/ui-test/run.sh    # spam callers, SPAM=2 those on this computer, with DARK=1 dark
NEWS=1 build-aux/ui-test/run.sh    # what is new on the overview, with DARK=1 dark
NEWS=2 build-aux/ui-test/run.sh    # dismissing it, and the switches on the overview
WIDE=1 build-aux/ui-test/run.sh   # large window: people and devices, with DARK=1 dark
WIDE=2 build-aux/ui-test/run.sh   # large window: faxes, two columns, getting smaller
SEARCH=1 build-aux/ui-test/run.sh  # contacts in the search of the GNOME overview
LIFE=1 build-aux/ui-test/run.sh    # background, updates, home network, forgetting the login
SHOTS=1 build-aux/ui-test/run.sh   # English screenshots for the README
```

They run headless with their own bus, keyring and settings against the pretend
router. The app is tested in German. Images land in `target/ui-test`, or in the
folder given as an argument, so several can run side by side. They need mutter,
gnome-keyring, wl-clipboard, python-gobject and `ipptool` from CUPS.

`build-aux/nm-test.sh` tests the VPN with a real NetworkManager and WireGuard, in
namespaces of its own. The network of the computer is not touched.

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
- The search of the GNOME overview asks the running app (`org.gnome.Shell.SearchProvider2`).
  `AutoStart=false` keeps GNOME from starting it for that, so nothing is found without
  the app in the background. Any program on the session bus can ask, so a result is only
  taken if it is in the phone book, and nothing is dialled without a click in the app.
  GNOME reads the file for it only from the folders of the system, not from `~/.local`.
  *Settings → Search* switches it off.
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

## VPN to home

- The router only creates a WireGuard access in its web interface. The documented
  interface creates IPsec ones (`SetAppVPN`), which need all rights and a plugin
- The app watches the download folder for a `.conf` file that is a WireGuard file with
  one peer, so its name does not matter. Commands in it (`PostUp`) are ignored
- The connection belongs to one user, does not start by itself, and is found by the id
  in `settings.ini`. NetworkManager keeps the keys, the app does not
- "Only the home network" leaves out the networks with a prefix of 0 or 1. The names in
  `fritz.box` still come from the router
- A connection made elsewhere counts as the way home if it leads to a name of the
  router: WireGuard, or IPsec and OpenVPN by the gateway in `vpn.data`. For WireGuard
  with another name, that name is looked up and compared with the public addresses and
  the IPv6 prefix. The app only switches it. Its id is kept in `settings.ini`
  (`found`), as the router tells nothing when you are away
- "Switched on" means that the tunnel is set up here. WireGuard does not tell without
  root whether the router answers

## This computer as a phone

- `X_AVM-DE_SetClient4` creates the IP phone. The router answers with error 866 until
  somebody confirms it (`X_AVM-DE_Auth`): a button, or a code dialled on a phone.
  The login of the phone is made up by the app and kept in the keyring
- An empty list of numbers means "rings for all" on the router. If none is chosen, the
  app keeps silent by itself
- *Ignore* is only silent here and sends nothing: a rejected call is said to stop
  ringing at the other phones, too
- A call reaches the app twice, over SIP and from the call monitor. They are matched by
  the last seven digits, so there is one notification
- Codecs are G.722 (needs `gst-libav`) and G.711. Echo cancellation is `webrtcdsp` from
  `gst-plugins-bad`; without it, the setup recommends a headset
- Sound runs on a thread of its own, because opening a device can take a while
- There are two calls at most. Answering or dialing puts the one before on hold, a third
  one ends the current one
- Hold is a new INVITE with `sendonly`. The app switches the sound at once and does not wait
  for the answer. If the router refuses, the call is only silent, which looks the same here
- *Connect* sends `REFER` with `Replaces` in the call that waits. What counts is that both
  calls end: a router was seen that answers 501 and does it nevertheless. If they do not
  end, both stay as they were. Transferring without asking first is left out on purpose
- The documented interfaces do not tell the internal numbers of cordless phones. The dialog
  lists those in the phone book
- `KLINGELDRAHT_SILENT=1` keeps calls silent, with invented devices, for tests

## While somebody is on the phone

- Do Not Disturb is `show-banners` of GNOME, a setting of the user. It is only changed if it
  was not on already, and only put back if nobody changed it meanwhile. A mark in the
  settings of the app puts it back after a crash (`quiet.rs`).
- GNOME shows urgent notifications nevertheless. A further call is urgent then.

## Spam callers

- Off at first, and not shown in release builds before PhoneBlock knows the app
  (`REGISTERED` in `spam.rs`). Debug builds use `KLINGELDRAHT_PHONEBLOCK` for a pretend one.
- Only numbers that have no name are looked up, and only when they call. What is sent is the
  first four digits of the SHA-1 of the number, the app compares the rest by itself. PhoneBlock
  still sees the account, the address and that somebody unknown is calling.
- The notification comes at once and is completed when the answer is there. From four
  reports on, it says "likely", with the number of reports. The phone rings as always.
- Reporting hits has a switch of its own, because that sends the number. Reporting one by
  hand asks first.
- The access comes from a code that is confirmed in the browser, and is kept in the keyring.
  Hits are in `spam.json` in `~/.local/share/klingeldraht` for a year.

## Calls and contacts on this computer

- The archive is `calls.json` in `~/.local/share/klingeldraht`, readable only by you and
  not encrypted. It exists only if *Keep Calls* is on. Switching that off hides it,
  *Data* in the preferences removes it. Disconnecting from the router keeps it, unless you
  tick the box in the question. A call is known by its date and id, because the router counts from the start
  again after its list was deleted. Recordings and faxes stay on the router.
- Names come from the phone books of the router first, then from GNOME Contacts. Those are
  read over D-Bus from Evolution Data Server, never written, at the start and when the
  window opens after five minutes. An archived call keeps the name it had.
- An import leaves out a contact if one with the same name already has all its numbers.
- `BOOKS=1 build-aux/ui-test/run.sh` uses the real Evolution Data Server with an invented
  contact in a session of its own, so it has to be installed for the test.

## Deleting

- The router has no way for an app to delete calls or faxes, only messages, contacts and
  settings. Deleted calls and received faxes therefore only leave the lists here. The router
  and the phones keep them, which the questions say, and *Open Router* leads to its pages.
- What was deleted is in `hidden.json` in `~/.local/share/klingeldraht`: id and date of the
  call, no number and no name. Entries go once the router has forgotten the call.
- A single call or received fax goes without a question and can be undone. Everything else
  asks first. Delete All means all, whatever search and filter show. Current calls stay.
- A fax deleted from the list of calls stays on the page *Fax*. Deleting a sent fax also hides
  its call, or it would come back as sent by another device.
- Messages are deleted on the router, the last one first, because their places move.
- Deleted calls also leave the archive and what is kept for the next start.

## What is there at the start

- The last answers of the router are kept in `~/.cache/klingeldraht/router`: calls,
  messages (not the recordings), phone books, devices, networks, and the internet
  connection with its address. Only you can read the files, but they are not encrypted.
  They hold no passwords, belong to one login, and go when you disconnect from the router.
- Pages show them until the router answers. Until then, actions that name an entry by its
  place in a list are off (`PLACED` in `app.rs`), because the list may have moved.
- Settings of the router are not kept for the same reason. They are read as soon as the
  window opens.
- If the router does not answer, calls and contacts stay. Devices and networks do not,
  nobody knows who is connected.

## What is new

- `news.rs` in the core collects it from what is already loaded. What was dismissed is in
  `news.json` in `~/.local/share/klingeldraht`, with the unknown devices that joined.
- *Mark All as Seen* clears the group only. Messages and faxes stay new on their pages, and
  nothing changes on the router. Missed calls have one mark for the overview, the sidebar
  and the notification.
- A missed call is settled by a later call with the same number, in either direction.
- Outages count from two minutes on, so a reconnect at night is not news. They are gone once
  the page *Internet* was open. Unknown devices are only listed if their notification is on.

## Data usage and outages

- The records are `connection.json` in `~/.local/share/klingeldraht`, readable only by you
  and not encrypted: volume per day for 400 days and the last 500 events. *Delete Records…*
  in the menu of the page *Internet* or *Data* in the preferences removes them, switching the
  recording off only hides them. Disconnecting from the router keeps them, unless you tick
  the box in the question.
- Once a minute, also without a window, the app asks over UPnP for the state, the time
  connected, the address and the two 64-bit byte counters. This needs no login.
- The counters make up for the time the app was not running. What came in over several days
  is shared evenly among them. When the router restarts, they begin at zero, and what came
  between the last look and the restart is lost.
- The time connected tells when the connection was made anew while nobody looked. How long
  the outage took is unknown then.
- An outage is reported when two looks in a row see it. Shorter ones are only in the log.
- A router that cannot be reached is no outage, the computer may be somewhere else. Readings
  of a router with another UDN are left out.
- `LINE=1 build-aux/ui-test/run.sh` tests all this with a made-up month.

## Notifications

GNOME only shows them for apps with an installed desktop file, whose `Exec` can be
found. `build-aux/install.sh` therefore writes the full path.
