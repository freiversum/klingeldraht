# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

### Added

- Overview that starts with what is new: missed calls, messages, faxes, unknown devices,
  outages and updates for repeaters, each with one button or page that takes care of it
- Data rates, guest network with its QR code, VPN to home, answering machine, diversions and
  wake-up calls on the overview
- Assistant that finds the router and creates an access of its own on it
- Notifications for incoming and missed calls with names, also without a window
- One notification for all calls missed while the app was not running, and a count
  of the ones you have not looked at
- Save or block an unknown number from its notification
- List of calls with search and filters, dialing back through the router
- Dial any number or contact, choose the phone that rings, and hang up before the
  other side answers
- Phone links on websites open the dialog to dial, if you choose the app for them in the
  preferences
- Current calls with their duration, also those made with the phones
- This computer as a phone: an IP phone on the router, set up by the app and confirmed on
  the router. Answer or ignore in the notification, a window for the call with mute,
  keypad, volume and choice of the headset, echo cancellation with speakers, and
  dialing without picking up a phone
- Keep calls on this computer after the router has deleted them, off by default
- Save the list of calls as CSV, and recordings of the answering machine as files
- Several phone books: switch, create and delete them, choose one for a new contact
- Import and export contacts as vCard files
- Names from GNOME Contacts for numbers that the router does not know, off by default
- Contacts in the search of the GNOME overview: pick one to call, after a question
- Searches find names with their words in any order
- Two calls at once on the computer: hold, answer a second call without ending the first,
  switch between them, and ask somebody before you transfer a call
- Pause music while somebody is on the phone, off by default
- Do Not Disturb while somebody is on the phone, off by default, only in GNOME. Further
  calls get through, and your own choice in GNOME is left alone
- Prepared, but not shown yet: warnings of likely spam callers with the list of PhoneBlock,
  and reporting numbers there. PhoneBlock has to accept the app first
- Answering machine: listen, mark, delete
- Phone book: search, create, edit and delete contacts, block and unblock numbers
- Extensions of a company get its name if the phone book has its number ending in "-0"
- Fax: receive, show and save, send PDF files with preview, progress and history,
  printer "Klingeldraht Fax", test fax from one of your numbers to the other
- Devices with address, connection and speed, wake them up, rename them
- Page for each device: band, signal, web interface, block the internet, access
  profile, 45 more minutes, tickets, wake on access
- Mesh view: router and repeaters with the devices connected to them, and updates
  for repeaters
- Notification when an unknown device joins the home network
- Wi-Fi: guest network with QR code, WPS
- Internet: status, live data rates, addresses, values of the line
- Data usage today, yesterday, this week and this month, with a chart of the last 30 days
- Log of outages and new addresses, a notification when the internet is down and back,
  both lists as CSV. On by default, can be switched off and deleted
- VPN to home: takes over the WireGuard file of the router, creates a connection in
  NetworkManager that only you can use, and switches it. Only the home network or
  everything goes through it
- A VPN to home that NetworkManager already has is found and can be switched
- Router settings: answering machines, call diversions, wake-up calls, Wi-Fi, and
  with full rights updates, time server, DHCP, port forwarding, network storage,
  backup, event log, reconnect and restart
- Delete calls: one, all with a number, or all. Delete received and sent faxes, one or all,
  and all heard messages. A single call or received fax can be brought back with *Undo*.
  The router cannot delete calls and faxes for an app, so it keeps its own list
- Page *Data* in the preferences shows what is kept on this computer and deletes it.
  Disconnecting from the router can do the same
- Preferences on four pages: general, phone, fax, data
- The Wi-Fi password is only readable after a click
- Links that open the right page of the router's web interface
- After an update, the app switches to the new version by itself while no window is
  open and nobody is calling
- `klingeldrahtctl` to check a real router, and a pretend router for tests
- Dialog with the keyboard shortcuts (Ctrl+?), and access keys in menus, questions and
  forms
- AppStream metadata, so software centers can show the app
- Pages without content say why, and offer what can be done about it

### Changed

- After the start, the pages show what the router said last, and refresh it in the
  background. Calls and phone books can be read away from home, too
- The interface follows the GNOME guidelines more closely: *Quit* is no longer in the
  main menu (Ctrl+Q stays), rows either open something or have a button, removing is red,
  links to the browser have a symbol of their own
- Return confirms harmless questions like a call
- A large window uses its space: faxes, devices, calls and contacts open next to their
  list, all other pages have two columns. Next to the calls and the phone book, a new page
  shows the numbers, calls, messages and faxes of a person
- In smaller windows, the sidebar stays when a fax or device is open

### Fixed

- An unread fax was reported again after every start
- In a narrow window, Return chose *Delete* in questions instead of *Cancel*
- Ctrl+F opens the search of the event log
