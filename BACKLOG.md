# Backlog

## Next

- [x] Softphone: take and make calls on the computer, as an IP phone of the router
- [x] Keep calls locally if wanted, export as CSV, save recordings
- [x] Several phone books, read and write vCards, names from GNOME Contacts
- [x] Data usage per day and month, log of outages and address changes, event log of the router

## To check on a real router

So far only tested against the pretend router:

- [ ] Parental controls: block, profile, more time, ticket
- [ ] Installing the update of a repeater
- [ ] Phone books: create, delete, import a file with many contacts. Names from an online
  address book in GNOME Contacts
- [ ] Contacts: create, edit, delete. WPS. Search for updates
- [ ] Data usage and outages over some days: do the numbers match those of the router, is a
  nightly reconnect noted with its time, is a restart of the router counted right
- [ ] Event log: needs all rights, so its format is only known from the pretend router
- [ ] Deleted calls and faxes stay away over several days and after a restart of the router
- [ ] Messages: play, mark, delete, delete all heard ones. Dial back, block and unblock numbers
- [ ] Dialing: choose the phone, hang up while it rings and while it dials. When does the call monitor report the call?
- [ ] Phone links from Firefox and Chrome
- [ ] Current calls: duration, name of the phone. Music pauses and goes on
- [ ] Calls missed while the app was off, and after standby
- [ ] Guest network, waking devices
- [ ] Router settings, each once. Where does it want a confirmation (error 866)?
- [ ] Line values of fiber and DSL, on a router with a connection of its own
- [ ] A fax from someone else, and the printer from another program
- [ ] Notifications after standby and after a restart of the router
- [ ] VPN with a real router: does `access/vpn/new` open the form, does the file fit,
  does the connection work from another network, and what happens at home

- [ ] Phone on the computer: create it with the limited access, confirm it by button and by
  code, incoming and outgoing calls, does *Ignore* leave the other phones ringing, keys
  in a menu, call after standby
- [ ] Phone on the computer: sound with headset, speakers (echo) and Bluetooth
- [ ] Two calls on the computer: does the other side hear music while on hold, does the sound
  come back, does the router connect both (`REFER` with `Replaces`), and what does it answer
- [ ] Do Not Disturb during a call, and a second call meanwhile

## Ideas

- [ ] Find contacts in the GNOME overview (search provider)
- [x] Do not disturb while somebody is on the phone

## Later

- [x] Phone on the computer: hold, switch between two calls, pass a call on
- [ ] Confirmation on the router (two-factor), needs SOAP headers in `tr064`
- [ ] Send faxes over SIP where CAPI does not work
- [ ] Version 0.1, once the open checks for telephony are done
- [ ] Packages: AUR, Flatpak (autostart through the background portal)
- [ ] GitHub presentation: social preview image
- [ ] Warn of spam calls (PhoneBlock): built and tested with a pretend service. Register the
  app there, then set `REGISTERED` in `crates/core/src/spam.rs` and mention it in the README
- [ ] Smart home devices: postponed

## Known limits

- Everything that only the web interface of the router can do is left out on
  purpose, and so are factory reset, restoring a backup and remote access
