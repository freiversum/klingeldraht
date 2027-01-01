//! Settings of the app: running in the background, and what the user last
//! chose for faxes.

use std::path::PathBuf;

use gtk::glib;

use crate::APP_ID;

const GROUP: &str = "General";
const BACKGROUND: &str = "background";
const RECORD: &str = "record";
const FAX: &str = "Fax";
const PHONE: &str = "Phone";
const VPN: &str = "VPN";
const COMPUTER: &str = "Computer";
const NOTIFY: &str = "Notifications";

fn file() -> PathBuf {
    glib::user_config_dir().join("klingeldraht/settings.ini")
}

/// `None` until the setup or the user has decided.
fn stored() -> Option<bool> {
    let settings = glib::KeyFile::new();
    settings
        .load_from_file(file(), glib::KeyFileFlags::NONE)
        .and_then(|()| settings.boolean(GROUP, BACKGROUND))
        .ok()
}

/// The last choices for a fax.
#[derive(Debug, Clone, Default)]
pub struct Fax {
    /// The own number that calls.
    pub line: String,
    /// The name on top of each page.
    pub sender: String,
    pub coarse: bool,
    /// The printer is set up.
    pub printer: bool,
}

pub fn fax() -> Fax {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::NONE);
    let text = |key| settings.string(FAX, key).map(Into::into);
    Fax {
        line: text("line").unwrap_or_default(),
        sender: text("sender").unwrap_or_else(|_| {
            // The name of the account is a good start.
            let name = glib::real_name().to_string_lossy().into_owned();
            if name == "Unknown" {
                String::new()
            } else {
                name
            }
        }),
        coarse: settings.boolean(FAX, "coarse").unwrap_or(false),
        printer: settings.boolean(FAX, "printer").unwrap_or(false),
    }
}

pub fn set_fax(fax: &Fax) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_string(FAX, "line", &fax.line);
    settings.set_string(FAX, "sender", &fax.sender);
    settings.set_boolean(FAX, "coarse", fax.coarse);
    settings.set_boolean(FAX, "printer", fax.printer);
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

/// What to report.
#[derive(Debug, Clone, Copy)]
pub struct Notify {
    pub calls: bool,
    pub missed: bool,
    pub faxes: bool,
    /// New ones in the home network.
    pub devices: bool,
    /// Of the internet connection.
    pub outages: bool,
}

pub fn notify() -> Notify {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::NONE);
    let on = |key| settings.boolean(NOTIFY, key).unwrap_or(true);
    Notify {
        calls: on("calls"),
        missed: on("missed"),
        faxes: on("faxes"),
        devices: on("devices"),
        outages: on("outages"),
    }
}

pub fn set_notify(notify: &Notify) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_boolean(NOTIFY, "calls", notify.calls);
    settings.set_boolean(NOTIFY, "missed", notify.missed);
    settings.set_boolean(NOTIFY, "faxes", notify.faxes);
    settings.set_boolean(NOTIFY, "devices", notify.devices);
    settings.set_boolean(NOTIFY, "outages", notify.outages);
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

/// The connection home in NetworkManager, if it was set up.
pub fn vpn() -> Option<String> {
    let settings = glib::KeyFile::new();
    settings
        .load_from_file(file(), glib::KeyFileFlags::NONE)
        .and_then(|()| settings.string(VPN, "id"))
        .ok()
        .map(Into::into)
}

/// One that somebody else has made, kept for when the router is out of reach.
pub fn found_vpn() -> Option<String> {
    let settings = glib::KeyFile::new();
    settings
        .load_from_file(file(), glib::KeyFileFlags::NONE)
        .and_then(|()| settings.string(VPN, "found"))
        .ok()
        .map(Into::into)
}

pub fn set_found_vpn(id: Option<&str>) -> Result<(), String> {
    if found_vpn().as_deref() == id {
        return Ok(());
    }
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    match id {
        Some(id) => settings.set_string(VPN, "found", id),
        None => {
            let _ = settings.remove_key(VPN, "found");
        }
    }
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

pub fn set_vpn(id: Option<&str>) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    match id {
        Some(id) => settings.set_string(VPN, "id", id),
        None => {
            let _ = settings.remove_group(VPN);
        }
    }
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

/// This computer as a phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    /// Logged in at the router.
    pub on: bool,
    pub ring: bool,
    /// Dials from here instead of letting another phone ring.
    pub dial: bool,
    /// Ids of sound devices, `None` is what the system uses.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub ringer: Option<String>,
}

pub fn computer() -> Computer {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::NONE);
    let on = |key| settings.boolean(COMPUTER, key).unwrap_or(true);
    let device = |key| {
        settings
            .string(COMPUTER, key)
            .ok()
            .map(String::from)
            .filter(|d| !d.is_empty())
    };
    Computer {
        on: on("on"),
        ring: on("ring"),
        dial: on("dial"),
        microphone: device("microphone"),
        speaker: device("speaker"),
        ringer: device("ringer"),
    }
}

pub fn set_computer(computer: &Computer) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_boolean(COMPUTER, "on", computer.on);
    settings.set_boolean(COMPUTER, "ring", computer.ring);
    settings.set_boolean(COMPUTER, "dial", computer.dial);
    for (key, device) in [
        ("microphone", &computer.microphone),
        ("speaker", &computer.speaker),
        ("ringer", &computer.ringer),
    ] {
        settings.set_string(COMPUTER, key, device.as_deref().unwrap_or_default());
    }
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

/// Whether to pause music while somebody is on the phone.
pub fn pause_music() -> bool {
    phone("pause-music")
}

pub fn set_pause_music(on: bool) -> Result<(), String> {
    set_phone("pause-music", on)
}

/// Whether GNOME only shows urgent notifications during that time.
pub fn quiet() -> bool {
    phone("do-not-disturb")
}

pub fn set_quiet(on: bool) -> Result<(), String> {
    set_phone("do-not-disturb", on)
}

/// The app has switched it on and not off again so far.
pub fn quiet_by_us() -> bool {
    phone("do-not-disturb-now")
}

pub fn set_quiet_by_us(on: bool) -> Result<(), String> {
    set_phone("do-not-disturb-now", on)
}

/// All of these are off at first.
fn phone(key: &str) -> bool {
    let settings = glib::KeyFile::new();
    settings
        .load_from_file(file(), glib::KeyFileFlags::NONE)
        .and_then(|()| settings.boolean(PHONE, key))
        .unwrap_or(false)
}

fn set_phone(key: &str, on: bool) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_boolean(PHONE, key, on);
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

/// Whether calls stay here after the router has deleted them.
pub fn keep_calls() -> bool {
    phone("keep-calls")
}

pub fn set_keep_calls(on: bool) -> Result<(), String> {
    set_phone("keep-calls", on)
}

/// Whether to look up names in GNOME Contacts.
pub fn gnome_names() -> bool {
    phone("gnome-names")
}

pub fn set_gnome_names(on: bool) -> Result<(), String> {
    set_phone("gnome-names", on)
}

/// Whether to look up strangers at PhoneBlock.
pub fn warn_of_spam() -> bool {
    phone("warn-of-spam")
}

pub fn set_warn_of_spam(on: bool) -> Result<(), String> {
    set_phone("warn-of-spam", on)
}

/// Whether to tell PhoneBlock about hits.
pub fn report_spam() -> bool {
    phone("report-spam")
}

pub fn set_report_spam(on: bool) -> Result<(), String> {
    set_phone("report-spam", on)
}

/// Whether to write down data usage and outages.
pub fn record() -> bool {
    let settings = glib::KeyFile::new();
    settings
        .load_from_file(file(), glib::KeyFileFlags::NONE)
        .and_then(|()| settings.boolean(GROUP, RECORD))
        .unwrap_or(true)
}

pub fn set_record(on: bool) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_boolean(GROUP, RECORD, on);
    std::fs::create_dir_all(file().parent().expect("a folder"))
        .and_then(|()| std::fs::write(file(), settings.to_data()))
        .map_err(|e| e.to_string())
}

pub fn background() -> bool {
    stored().unwrap_or(false)
}

/// The setup switches it on and shows the switch, but keeps an earlier choice.
pub fn suggest_background() -> Result<(), String> {
    set_background(stored().unwrap_or(true))
}

/// Without a login there is nothing to start for. The choice stays.
pub fn no_autostart() {
    let _ = std::fs::remove_file(autostart());
}

fn autostart() -> PathBuf {
    glib::user_config_dir().join(format!("autostart/{APP_ID}.desktop"))
}

/// The program may have moved, from the home folder to a package for example.
pub fn repair_autostart() {
    let Ok(old) = std::fs::read_to_string(autostart()) else {
        return;
    };
    let gone = old
        .split_once("Exec=\"")
        .and_then(|(_, rest)| rest.split_once("\" --background"))
        .is_some_and(|(program, _)| !std::path::Path::new(program).exists());
    if gone && let Ok(program) = program() {
        let _ = std::fs::write(autostart(), autostart_entry(&program));
    }
}

/// Also adds or removes the start with the session.
pub fn set_background(on: bool) -> Result<(), String> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_boolean(GROUP, BACKGROUND, on);
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(file().parent().expect("a folder"))?;
        std::fs::write(file(), settings.to_data())?;
        let entry = autostart();
        if on {
            std::fs::create_dir_all(entry.parent().expect("a folder"))?;
            std::fs::write(entry, autostart_entry(&program()?))
        } else {
            match std::fs::remove_file(entry) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    };
    write().map_err(|e| e.to_string())
}

/// An update has replaced the running program.
pub fn updated() -> bool {
    std::env::current_exe().is_ok_and(|path| {
        let path = path.to_string_lossy();
        let program = installed(&path);
        program != path && std::path::Path::new(&program).is_file()
    })
}

pub fn program() -> std::io::Result<String> {
    Ok(installed(&std::env::current_exe()?.to_string_lossy()))
}

/// Linux marks the path when an update has replaced the running program.
fn installed(path: &str) -> String {
    path.strip_suffix(" (deleted)").unwrap_or(path).to_owned()
}

fn autostart_entry(program: &str) -> String {
    // Quoting as the desktop entry specification asks for.
    let mut quoted = String::new();
    for c in program.chars() {
        match c {
            '"' | '`' | '$' => quoted.push_str(&format!("\\\\{c}")),
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Klingeldraht\nExec=\"{quoted}\" --background\n\
         Icon={APP_ID}\nX-GNOME-UsesNotifications=true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_after_an_update() {
        assert_eq!(
            installed("/usr/bin/klingeldraht (deleted)"),
            "/usr/bin/klingeldraht"
        );
        assert_eq!(installed("/usr/bin/klingeldraht"), "/usr/bin/klingeldraht");
    }

    #[test]
    fn program_is_quoted() {
        let entry = autostart_entry("/opt/a b/100%/$x");
        assert!(
            entry.contains("Exec=\"/opt/a b/100%%/\\\\$x\" --background\n"),
            "{entry}"
        );
    }
}
