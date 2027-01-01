# Klingeldraht

Your FRITZ!Box on the GNOME desktop: see who is calling, listen to the answering
machine, send a fax and keep an eye on your home network.

![Klingeldraht showing the latest calls](docs/screenshots/overview.png)

## What it does

- **Overview:** what is new comes first, from missed calls to outages, next to the switches
  you need most.
- **Calls:** a notification with the caller's name while the phone rings, even
  with the window closed. The list of calls can be searched and filtered, and
  the router dials for you, also from phone links on websites. See who is on the phone and for how long, and which
  calls you missed while the computer was off. If you want, calls stay here after the
  router has deleted them. Delete one, all with a number, or all.
- **Phone on the computer:** take and make calls with a headset or the speakers, as an
  IP phone of your router. Hold a call, switch between two, or transfer one.
- **Answering machine:** listen to, mark and delete messages, also all heard ones at once.
- **Phone book:** search and edit contacts in all phone books of the router, import and
  export vCard files, block numbers. Names can also come from GNOME Contacts.
  The search of the GNOME overview finds your contacts and offers to call them.
- **Fax:** read received faxes, and send PDF files from the app or from any
  program through the printer "Klingeldraht Fax". Delete one or all.
- **Devices:** see what is connected, at which repeater, and how well. Block the
  internet for a device, change its access profile or give it 45 more minutes.
  Get told when an unknown device joins.
- **Wi-Fi:** switch the guest network, share it as a QR code, connect by WPS.
- **Internet:** status, live data rates and addresses, data usage of the last 30 days, log of
  outages and new addresses.
- **VPN to home:** reach your home network from elsewhere with one switch, here or in
  the quick settings of GNOME.
- **Router settings:** call diversions, port forwarding, backup, updates and more.

| Devices in the mesh | Internet |
|---|---|
| ![Devices grouped by router and repeater](docs/screenshots/mesh.png) | ![Internet connection with data rates](docs/screenshots/internet.png) |

The name is German for bell wire. The app speaks English and German.

## Your password stays with you

You log in once. Klingeldraht then creates an access of its own on the router,
with rights for telephony and the home network only, and forgets your password.
That access is kept in your keyring, and you can remove it on the router at any
time. A few settings need full rights: for those you log in again, for ten
minutes. The app talks to your router and
to devices at home, and sends nothing anywhere else.

## State

Klingeldraht is young, and there is no release yet. It is developed with a
FRITZ!Box 5690 Pro and FRITZ!OS 8.54. Other models should work, but have not been
tried. Some functions have only been tested against a pretend router so far, the
[backlog](BACKLOG.md) says which.

## Install

There are no packages yet. You need Rust, GTK 4.20, libadwaita 1.9, GStreamer with
its base, good and bad plugins (the last ones against echo), and spandsp 3 and Ghostscript for faxes. On Arch Linux:

```bash
sudo pacman -S --needed git rust gettext gtk4 libadwaita gst-plugins-base gst-plugins-good gst-plugins-bad spandsp ghostscript
git clone https://github.com/freiversum/klingeldraht.git
cd klingeldraht
build-aux/install.sh
```

With `gst-libav`, calls on the computer have a better sound (G.722).

This installs into `~/.local`. `build-aux/uninstall.sh` removes it again.

## More

- [Technical notes](docs/TECHNICAL.md): how it is built, tested and talks to the router
- [Changelog](CHANGELOG.md) and [backlog](BACKLOG.md)
- Found a bug or missing something? [Open an issue](https://github.com/freiversum/klingeldraht/issues).
  Please leave out phone numbers and names.

Klingeldraht is AI-assisted: the code was written with AI assistance, following my
directions.

## License

Copyright (C) 2026 Christoph Langner

GPL-3.0-or-later, see [LICENSE](LICENSE).

This is an unofficial project, not connected to or endorsed by FRITZ! GmbH.
FRITZ!, FRITZ!Box and FRITZ!OS are trademarks of their owner.
