# Backlog

## Next

- [ ] Telephony: choose the phone that rings, hang up, show a running call, block or save from the notification, report calls missed while the app was off, pause music
- [ ] Softphone: take and make calls on the computer, as an IP phone of the router
- [ ] Keep calls locally if wanted, export as CSV, save recordings
- [ ] Several phone books, read and write vCards, names from GNOME Contacts
- [ ] Data usage per day and month, log of outages and address changes, event log of the router
- [ ] Split the preferences into pages: general, phone, fax

## To check on a real router

So far only tested against the pretend router:

- [ ] Parental controls: block, profile, more time, ticket
- [ ] Installing the update of a repeater
- [ ] Contacts: create, edit, delete. WPS. Search for updates
- [ ] Messages: play, mark, delete. Dial back, block and unblock numbers
- [ ] Guest network, waking devices
- [ ] Router settings, each once. Where does it want a confirmation (error 866)?
- [ ] Line values of fiber and DSL, on a router with a connection of its own
- [ ] A fax from someone else, and the printer from another program
- [ ] Notifications after standby and after a restart of the router

## Later

- [ ] Confirmation on the router (two-factor), needs SOAP headers in `tr064`
- [ ] Send faxes over SIP where CAPI does not work
- [ ] Version 0.1, once the open checks for telephony are done
- [ ] Packages: AUR, Flatpak (autostart through the background portal)
- [ ] GitHub presentation: social preview image
- [ ] Warn of spam calls (PhoneBlock), smart home devices: postponed

## Known limits

- Everything that only the web interface of the router can do is left out on
  purpose, and so are factory reset, restoring a backup and remote access
