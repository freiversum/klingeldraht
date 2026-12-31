# Backlog

## Next

- [ ] Softphone: take and make calls on the computer, as an IP phone of the router
- [ ] Keep calls locally if wanted, export as CSV, save recordings
- [ ] Several phone books, read and write vCards, names from GNOME Contacts
- [ ] Data usage per day and month, log of outages and address changes, event log of the router

## To check on a real router

So far only tested against the pretend router:

- [ ] Parental controls: block, profile, more time, ticket
- [ ] Installing the update of a repeater
- [ ] Contacts: create, edit, delete. WPS. Search for updates
- [ ] Messages: play, mark, delete. Dial back, block and unblock numbers
- [ ] Dialing: choose the phone, hang up while it rings and while it dials. When does the call monitor report the call?
- [ ] Current calls: duration, name of the phone. Music pauses and goes on
- [ ] Calls missed while the app was off, and after standby
- [ ] Guest network, waking devices
- [ ] Router settings, each once. Where does it want a confirmation (error 866)?
- [ ] Line values of fiber and DSL, on a router with a connection of its own
- [ ] A fax from someone else, and the printer from another program
- [ ] Notifications after standby and after a restart of the router

## Ideas

- [ ] VPN to the home network as a switch in GNOME. WireGuard: open the right page
  of the router, import the file it offers into NetworkManager. The documented
  interface only creates an IPsec access (`SetAppVPN`, `SetAppVPNwithPFS`), which
  would work without the web interface but needs a plugin for NetworkManager
- [ ] Open `tel:` links with the dialog to dial a number
- [ ] Find contacts in the GNOME overview (search provider)
- [ ] Do not disturb while somebody is on the phone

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
