//! Translations, and errors in words the user can act on.

use std::path::PathBuf;

pub use gettextrs::gettext as t;
use gettextrs::{
    LocaleCategory, bind_textdomain_codeset, bindtextdomain, ngettext, setlocale, textdomain,
};
use klingeldraht_core::Error;

const DOMAIN: &str = "klingeldraht";

/// Beside the installed program, or where `build.rs` puts them.
fn folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("share/locale")))
        .filter(|p| p.join("de/LC_MESSAGES/klingeldraht.mo").is_file())
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/locale").into())
}

pub fn init() {
    setlocale(LocaleCategory::LcAll, "");
    let result = bindtextdomain(DOMAIN, folder())
        .and_then(|_| bind_textdomain_codeset(DOMAIN, "UTF-8"))
        .and_then(|_| textdomain(DOMAIN));
    if let Err(e) = result {
        eprintln!("klingeldraht: translations: {e}");
    }
}

/// Fills in `{}`.
pub fn fill(template: &str, value: &str) -> String {
    template.replacen("{}", value, 1)
}

/// One or many, as the language has it.
pub fn nt(one: &str, many: &str, count: usize) -> String {
    ngettext(one, many, count as u32)
}

pub fn error(error: &Error) -> String {
    match error {
        Error::Unreachable(_) | Error::Io(_) => t("The router cannot be reached"),
        Error::WrongCredentials => t("User name or password is wrong"),
        Error::LoginRequired => t("Unlock the system settings again"),
        Error::NotPermitted => t("This user is not allowed to change the settings of the router"),
        Error::SecondFactorRequired => {
            t("The router asks for a confirmation on the device. Klingeldraht cannot do that yet.")
        }
        Error::SecondFactorBlocked => t("The router blocks confirmations. Try again in an hour."),
        Error::SecondFactorBusy => t("Another confirmation is running. Try again in two minutes."),
        Error::CertificateChanged { .. } => {
            t("The router presents another certificate than before")
        }
        Error::Unsupported(_) => t("This router does not offer a function that is needed"),
        Error::Changed => t("The entry has changed on the router meanwhile. Try again."),
        Error::Keyring(_) => t("The keyring cannot be used"),
        Error::Router { .. } | Error::Answer(_) => t("The router gave an unexpected answer"),
    }
}

/// A number in tenths, with the decimal sign of the language.
pub fn tenths(value: i64) -> String {
    let sign = if value < 0 { "−" } else { "" };
    let value = value.unsigned_abs();
    // TRANSLATORS: a decimal number, like 1.9
    let number = fill(&t("{}.{}"), &(value / 10).to_string());
    format!("{sign}{}", fill(&number, &(value % 10).to_string()))
}

/// A data rate in bits per second.
pub fn bits(rate: u64) -> String {
    let (unit, value) = match rate {
        0..1_000_000 => return fill(&t("{} kbit/s"), &(rate / 1000).to_string()),
        1_000_000..1_000_000_000 => (t("{} Mbit/s"), rate / 100_000),
        _ => (t("{} Gbit/s"), (rate + 50_000_000) / 100_000_000),
    };
    // Tenths are of use for small numbers only.
    if value >= 1000 || value.is_multiple_of(10) {
        fill(&unit, &(value / 10).to_string())
    } else {
        fill(&unit, &tenths(value as i64))
    }
}

/// An amount of data.
pub fn bytes(amount: u64) -> String {
    gtk::glib::format_size(amount).replace(' ', "\u{a0}")
}

/// A file for spreadsheets. A name must not become a formula in there.
pub fn csv(lines: impl IntoIterator<Item = Vec<String>>) -> String {
    let mut out = String::from("\u{feff}");
    for line in lines {
        let cells: Vec<_> = line.iter().map(|c| cell(c)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Quoted if needed.
fn cell(text: &str) -> String {
    let formula = text.starts_with(['=', '@', '-', '+', '\t'])
        && !text
            .chars()
            .all(|c| c.is_ascii_digit() || " +-/()*#".contains(c));
    let text = format!("{}{text}", if formula { "'" } else { "" });
    if text.contains(['"', ',', '\n', '\r', ';']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

pub fn since(time: std::time::Duration) -> String {
    let minutes = time.as_secs() / 60;
    let (template, count) = match minutes {
        0..60 => (
            ngettext("for {} minute", "for {} minutes", minutes as u32),
            minutes,
        ),
        60..2880 => {
            let hours = minutes / 60;
            (ngettext("for {} hour", "for {} hours", hours as u32), hours)
        }
        _ => {
            let days = minutes / 1440;
            (ngettext("for {} day", "for {} days", days as u32), days)
        }
    };
    fill(&template, &count.to_string())
}

#[cfg(test)]
mod tests {
    use super::{bits, cell, tenths};

    #[test]
    fn numbers() {
        for (rate, text) in [
            (0, "0 kbit/s"),
            (999_999, "999 kbit/s"),
            (6_100_000, "6.1 Mbit/s"),
            (84_000_000, "84 Mbit/s"),
            (866_000_000, "866 Mbit/s"),
            (1_000_000_000, "1 Gbit/s"),
            (1_921_000_000, "1.9 Gbit/s"),
            (2_500_000_000, "2.5 Gbit/s"),
        ] {
            assert_eq!(bits(rate), text);
        }
        assert_eq!(tenths(-184), "−18.4");
        assert_eq!(tenths(-4), "−0.4");
    }

    #[test]
    fn cells() {
        for (text, wanted) in [
            ("Jonas", "Jonas"),
            ("+49 171", "+49 171"),
            ("A, \"B\"", "\"A, \"\"B\"\"\""),
            ("=1+1", "'=1+1"),
            ("-Chef-", "'-Chef-"),
        ] {
            assert_eq!(cell(text), wanted);
        }
    }
}

/// Marks the letter that activates a label together with Alt: the first one of a
/// word if it is free, then a consonant, then any.
pub fn with_key(label: &str, taken: &mut Vec<char>) -> String {
    let letters: Vec<(usize, char)> = label
        .char_indices()
        .filter(|(_, c)| c.is_alphabetic())
        .collect();
    let starts = letters.iter().filter(|(at, _)| {
        !label[..*at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    });
    let consonants = letters
        .iter()
        .filter(|(_, c)| !"aeiouäöü".contains(c.to_ascii_lowercase()));
    let free = starts
        .chain(consonants)
        .chain(&letters)
        .find(|(_, c)| !taken.contains(&lower(*c)));
    let Some(&(at, letter)) = free else {
        return label.to_owned();
    };
    taken.push(lower(letter));
    format!("{}_{}", &label[..at], &label[at..])
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

#[cfg(test)]
mod key_tests {
    use super::with_key;

    #[test]
    fn keys_are_unique() {
        let mut taken = Vec::new();
        let mut key = |label| with_key(label, &mut taken);
        assert_eq!(key("Abbrechen"), "_Abbrechen");
        assert_eq!(key("Anrufen"), "A_nrufen");
        assert_eq!(key("Als neu markieren"), "Als neu _markieren");
        assert_eq!(key("Öffnen mit …"), "_Öffnen mit …");
        assert_eq!(key("…"), "…");
    }
}
