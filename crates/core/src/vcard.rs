//! Contacts in vCard files, as phones and address books write them: versions
//! 2.1, 3.0 and 4.0. Only names and phone numbers.

use std::borrow::Cow;

use crate::phonebook::{Contact, Number};

/// Reads all cards. Those without a phone number come without numbers, so
/// the user can be told.
pub fn parse(file: &[u8]) -> Vec<Contact> {
    let mut contacts = Vec::new();
    let mut card: Option<Card> = None;
    for line in lines(&text(file)) {
        let Some(property) = Property::parse(&line) else {
            continue;
        };
        match (property.name.as_str(), &mut card) {
            ("BEGIN", _) => card = Some(Card::default()),
            ("END", _) => contacts.extend(card.take().and_then(Card::finish)),
            (_, Some(card)) => card.add(&property),
            _ => {}
        }
    }
    contacts
}

/// Version 3.0 is what most programs read.
pub fn write(contacts: &[Contact]) -> String {
    let mut out = String::new();
    for contact in contacts {
        let name = escape(&contact.name);
        out.push_str("BEGIN:VCARD\r\nVERSION:3.0\r\n");
        out.push_str(&format!("FN:{name}\r\nN:{name};;;;\r\n"));
        for number in &contact.numbers {
            let kind = match number.kind.as_str() {
                "home" => "HOME,VOICE",
                "mobile" => "CELL,VOICE",
                "work" => "WORK,VOICE",
                k if k.starts_with("fax") => "WORK,FAX",
                _ => "VOICE",
            };
            out.push_str(&format!("TEL;TYPE={kind}:{}\r\n", escape(&number.number)));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

#[derive(Default)]
struct Card {
    full: Option<String>,
    parts: Option<String>,
    company: Option<String>,
    numbers: Vec<Number>,
}

impl Card {
    fn add(&mut self, property: &Property) {
        let some = |t: String| Some(t.trim().to_owned()).filter(|t| !t.is_empty());
        match property.name.as_str() {
            "FN" => self.full = some(unescape(&property.value)),
            "N" => {
                // Family name first.
                let parts = split(&property.value);
                let part = |i: usize| parts.get(i).map_or("", |p| p.trim());
                self.parts = some(format!("{} {}", part(1), part(0)));
            }
            "ORG" => self.company = split(&property.value).into_iter().next().and_then(some),
            "TEL" => {
                let number = clean(&unescape(&property.value));
                if number.contains(|c: char| c.is_ascii_digit()) {
                    self.numbers.push(Number {
                        kind: property.kind().to_owned(),
                        number,
                    });
                }
            }
            _ => {}
        }
    }

    fn finish(self) -> Option<Contact> {
        let first = self.numbers.first().map(|n| n.number.clone());
        Some(Contact {
            book: None,
            id: None,
            name: self.full.or(self.parts).or(self.company).or(first)?,
            numbers: self.numbers,
        })
    }
}

/// Leaves what the router takes: `tel:+49-30-1;ext=2` is `+49-30-1`.
fn clean(value: &str) -> String {
    let value = value.trim();
    let value = match value.get(..4) {
        Some(scheme) if scheme.eq_ignore_ascii_case("tel:") => &value[4..],
        _ => value,
    };
    value
        .split(';')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| if c == '.' || c == '\u{a0}' { ' ' } else { c })
        .filter(|c| c.is_ascii_digit() || " +-/()*#".contains(*c))
        .collect::<String>()
        .trim()
        .to_owned()
}

struct Property {
    name: String,
    /// In capitals.
    types: Vec<String>,
    value: String,
}

impl Property {
    fn parse(line: &str) -> Option<Self> {
        let mut quoted = false;
        let colon = line.char_indices().find_map(|(at, c)| {
            if c == '"' {
                quoted = !quoted;
            }
            (c == ':' && !quoted).then_some(at)
        })?;
        let (head, value) = (&line[..colon], &line[colon + 1..]);
        let mut parts = head.split(';');
        // `item1.TEL` is a group, as Apple writes it.
        let name = parts.next()?.rsplit('.').next()?.trim().to_uppercase();
        let mut types = Vec::new();
        let (mut encoded, mut latin) = (false, false);
        for part in parts {
            let part = part.trim().to_uppercase();
            let (key, list) = part.split_once('=').unwrap_or(("TYPE", &part));
            encoded |= list == "QUOTED-PRINTABLE";
            latin |= key == "CHARSET" && !list.contains("UTF-8");
            if key == "TYPE" {
                types.extend(list.trim_matches('"').split(',').map(ToOwned::to_owned));
            }
        }
        let value = if encoded {
            let bytes = quoted_printable(value);
            if latin {
                bytes.iter().map(|b| char::from(*b)).collect()
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            }
        } else {
            value.to_owned()
        };
        Some(Self { name, types, value })
    }

    fn kind(&self) -> &'static str {
        let has = |t: &str| self.types.iter().any(|k| k == t);
        if self.types.iter().any(|t| t.contains("FAX")) {
            "fax_work"
        } else if has("CELL") || has("MOBILE") || has("IPHONE") {
            "mobile"
        } else if has("WORK") {
            "work"
        } else {
            "home"
        }
    }
}

fn text(file: &[u8]) -> Cow<'_, str> {
    let file = file.strip_prefix(b"\xef\xbb\xbf").unwrap_or(file);
    match std::str::from_utf8(file) {
        Ok(text) => text.into(),
        // Old phones write Latin-1.
        Err(_) => file.iter().map(|b| char::from(*b)).collect(),
    }
}

/// Joins the lines that belong together.
fn lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    // A line in quoted-printable goes on after a `=` at its end.
    let mut open = false;
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let folded = line.strip_prefix([' ', '\t']);
        match lines.last_mut() {
            Some(last) if open => {
                last.pop();
                last.push_str(line);
            }
            Some(last) if folded.is_some() => last.push_str(folded.unwrap_or_default()),
            _ => lines.push(line.to_owned()),
        }
        open = lines
            .last()
            .is_some_and(|l| l.ends_with('=') && l.to_uppercase().contains("QUOTED-PRINTABLE"));
    }
    lines
}

fn quoted_printable(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'=')
            .and_then(|c| std::str::from_utf8(c).ok())
            .and_then(|c| u8::from_str_radix(c, 16).ok());
        out.push(code.unwrap_or(bytes[at]));
        at += if code.is_some() { 3 } else { 1 };
    }
    out
}

/// Splits at `;`, but not at `\;`.
fn split(value: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut escaped = false;
    for c in value.chars() {
        if c == ';' && !escaped {
            parts.push(String::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    parts.iter().map(|p| unescape(p)).collect()
}

fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(file: &str) -> Vec<(String, Vec<(String, String)>)> {
        parse(file.as_bytes())
            .into_iter()
            .map(|c| {
                let numbers = c.numbers.into_iter().map(|n| (n.kind, n.number));
                (c.name, numbers.collect())
            })
            .collect()
    }

    fn entry(name: &str, numbers: &[(&str, &str)]) -> (String, Vec<(String, String)>) {
        let numbers = numbers.iter().map(|(k, n)| ((*k).into(), (*n).into()));
        (name.into(), numbers.collect())
    }

    #[test]
    fn versions() {
        let file = "BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BC=\r\nller;J=C3=B6rg;;;\r\n\
            TEL;CELL;PREF:0171 3920099\r\nEND:VCARD\r\n\
            BEGIN:VCARD\nVERSION:3.0\nFN:Möbel \\, Söhne \\; Co\nN:x;y\nitem1.TEL;type=WORK;type=pref:030.23125-0\n\
            TEL;X-E164=1,\"a:b\";TYPE=WORK,FAX:030 23125-9\nNOTE:lang und\n  breit\nEND:VCARD\n\
            BEGIN:VCARD\nVERSION:4.0\nFN:Alle\n Wetter\nTEL;VALUE=uri;TYPE=\"home,voice\":tel:+49-40-66969118;ext=5\nEND:VCARD\n\
            BEGIN:VCARD\nORG:Nur Firma;Abteilung\nTEL:keine\nEND:VCARD\n\
            BEGIN:VCARD\nTEL:030 1\nEND:VCARD\nBEGIN:VCARD\nEMAIL:a@example.org\nEND:VCARD";
        assert_eq!(
            read(file),
            [
                entry("Jörg Müller", &[("mobile", "0171 3920099")]),
                entry(
                    "Möbel , Söhne ; Co",
                    &[("work", "030 23125-0"), ("fax_work", "030 23125-9")]
                ),
                entry("AlleWetter", &[("home", "+49-40-66969118")]),
                entry("Nur Firma", &[]),
                entry("030 1", &[("home", "030 1")]),
            ]
        );
    }

    #[test]
    fn old_phones_and_nonsense() {
        let contacts = parse(b"BEGIN:VCARD\nFN:J\xf6rg\nTEL:1\nEND:VCARD");
        assert_eq!(contacts[0].name, "Jörg");
        let contacts = parse(
            b"BEGIN:VCARD\nFN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:J=F6rg =\n\nTEL:1\nEND:VCARD",
        );
        assert_eq!(contacts[0].name, "Jörg");
        for file in [
            &b""[..],
            b"\xff\xfe\0",
            b"END:VCARD\nFN:x\n=\n",
            b"%PDF-1.4\n:",
        ] {
            assert!(parse(file).is_empty());
        }
    }

    #[test]
    fn reads_what_it_writes() {
        let number = |kind: &str, number: &str| Number {
            kind: kind.into(),
            number: number.into(),
        };
        let contact = Contact {
            book: None,
            id: None,
            name: "A; B, C\\D".into(),
            numbers: vec![
                number("mobile", "+49 171 1"),
                number("work", "030/2"),
                number("fax_work", "3"),
                number("home", "**9"),
            ],
        };
        let file = write(&[contact.clone(), contact.clone()]);
        assert_eq!(parse(file.as_bytes()), [contact.clone(), contact]);
    }
}
