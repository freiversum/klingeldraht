//! Phone books and looking up names.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use roxmltree::Node;

use crate::{Error, calls::Call, number::Region, xml};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    /// The phone book it is in.
    pub book: Option<u32>,
    pub id: Option<u32>,
    pub name: String,
    pub numbers: Vec<Number>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Number {
    /// `home`, `mobile`, `work`, `intern`, `fax_work`, …
    pub kind: String,
    pub number: String,
}

/// A phone book of the router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    pub id: u32,
    pub name: String,
}

/// The contacts of a file that are not in the phone book yet, each once.
pub fn missing(region: &Region, have: &[Contact], file: &[Contact]) -> Vec<Contact> {
    let key = |c: &Contact| {
        let mut numbers: Vec<_> = c
            .numbers
            .iter()
            .map(|n| {
                region
                    .normalize(&n.number)
                    .unwrap_or_else(|| n.number.clone())
            })
            .collect();
        numbers.sort();
        numbers.dedup();
        (c.name.trim().to_lowercase(), numbers)
    };
    let mut known: Vec<_> = have.iter().map(key).collect();
    let mut new = Vec::new();
    for contact in file {
        let (name, numbers) = key(contact);
        let twice = known
            .iter()
            .any(|(n, all)| *n == name && numbers.iter().all(|n| all.contains(n)));
        if !twice {
            known.push((name, numbers));
            new.push(contact.clone());
        }
    }
    new
}

pub fn parse(document: &str) -> Result<Vec<Contact>, Error> {
    let document = roxmltree::Document::parse(document)?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("contact"))
        .filter_map(|n| {
            let person = n.children().find(|c| c.has_tag_name("person"))?;
            Some(Contact {
                book: None,
                id: xml::text(n, "uniqueid").and_then(|t| t.parse().ok()),
                name: xml::text(person, "realName")?,
                numbers: n.descendants().filter_map(number).collect(),
            })
        })
        .collect())
}

fn number(node: Node<'_, '_>) -> Option<Number> {
    Some(Number {
        kind: Some(node)
            .filter(|n| n.has_tag_name("number"))?
            .attribute("type")
            .unwrap_or_default()
            .to_owned(),
        number: node
            .text()
            .map(str::trim)
            .filter(|t| !t.is_empty())?
            .to_owned(),
    })
}

/// An entry for [`create`] and for blocked numbers.
pub(crate) fn entry(name: &str, numbers: &[Number]) -> String {
    let numbers: String = numbers
        .iter()
        .filter(|n| !n.number.is_empty())
        .enumerate()
        .map(|(i, n)| element(n, u8::from(i == 0)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><contact><category>0</category><person><realName>{}</realName></person>\
         <telephony><services/>{numbers}</telephony></contact>",
        xml::escape(name),
    )
}

fn element(number: &Number, priority: u8) -> String {
    format!(
        "<number type=\"{}\" prio=\"{priority}\">{}</number>",
        xml::escape(&number.kind).replace('"', "&quot;"),
        xml::escape(&number.number)
    )
}

/// Changes name and numbers in an entry and keeps all the rest: pictures,
/// mail addresses, speed dial. The first of `numbers` are the ones of `old`,
/// in the same order, and go if they are empty; new ones follow.
pub(crate) fn edit(
    text: &str,
    old: &Contact,
    name: &str,
    numbers: &[Number],
) -> Result<String, Error> {
    let document = roxmltree::Document::parse(text)?;
    // Somebody else may have changed it meanwhile.
    let found = parse(text)?;
    let [found] = &found[..] else {
        return Err(Error::Answer("no entry".into()));
    };
    if (&found.name, &found.numbers) != (&old.name, &old.numbers) {
        return Err(Error::Changed);
    }
    let missing = || Error::Answer("incomplete entry".into());
    let find = |tag: &str| {
        document
            .descendants()
            .find(|n| n.has_tag_name(tag))
            .ok_or_else(missing)
    };
    // Where to put something else into the text.
    let mut changes = Vec::new();
    if name != old.name {
        changes.push((
            find("realName")?.range(),
            format!("<realName>{}</realName>", xml::escape(name)),
        ));
    }
    let nodes = document
        .descendants()
        .filter(|n| number(*n).is_some())
        .collect::<Vec<_>>();
    for ((node, before), now) in nodes.iter().zip(&old.numbers).zip(numbers) {
        if now.number.is_empty() {
            changes.push((node.range(), String::new()));
        } else if now != before {
            let mut attributes = format!(
                " type=\"{}\"",
                xml::escape(&now.kind).replace('"', "&quot;")
            );
            for a in node.attributes().filter(|a| a.name() != "type") {
                attributes.push_str(&format!(
                    " {}=\"{}\"",
                    a.name(),
                    xml::escape(a.value()).replace('"', "&quot;")
                ));
            }
            changes.push((
                node.range(),
                format!("<number{attributes}>{}</number>", xml::escape(&now.number)),
            ));
        }
    }
    let added: String = numbers
        .iter()
        .skip(nodes.len())
        .filter(|n| !n.number.is_empty())
        .map(|n| element(n, 0))
        .collect();
    if !added.is_empty() {
        let telephony = find("telephony")?;
        match telephony.last_child() {
            Some(last) => {
                let end = last.range().end;
                changes.push((end..end, added));
            }
            None => changes.push((telephony.range(), format!("<telephony>{added}</telephony>"))),
        }
    }
    let mut result = text.to_owned();
    // From the end, so the earlier places stay right. An addition has the
    // same place as the end of the last number, and goes in first.
    changes.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    for (range, new) in changes {
        result.replace_range(range, &new);
    }
    Ok(result)
}

/// Finds the name for a number.
#[derive(Debug, Clone, Default)]
pub struct Directory {
    region: Region,
    names: HashMap<String, String>,
    /// Switchboards, written as "23125-0", without the zero.
    boards: Vec<(String, String)>,
}

/// The digits of an extension can hardly be more.
const EXTENSION: usize = 5;

impl Directory {
    /// If several contacts share a number, the first one wins.
    pub fn new<'a>(region: Region, contacts: impl IntoIterator<Item = &'a Contact>) -> Self {
        let mut names = HashMap::new();
        let mut boards = Vec::new();
        for contact in contacts {
            for number in &contact.numbers {
                if let Some(key) = region.normalize(&number.number) {
                    // Only with the hyphen: a zero at the end alone is common
                    // in private numbers, and their neighbours are strangers.
                    if number.number.trim().ends_with("-0")
                        && let Some(board) = key.strip_suffix('0')
                    {
                        boards.push((board.to_owned(), contact.name.clone()));
                    }
                    names.entry(key).or_insert_with(|| contact.name.clone());
                }
            }
        }
        Self {
            region,
            names,
            boards,
        }
    }

    /// Takes over the names from the call list, which win over the phone
    /// books: the router also knows names that are in none of them, and it
    /// decides itself when contacts share a number. The newest call counts.
    pub fn learn(&mut self, calls: &[Call]) {
        // Newest first, so the last one written is the newest.
        for call in calls.iter().rev() {
            let (Some(number), Some(name)) = (&call.number, &call.name) else {
                continue;
            };
            if let Some(key) = self.region.normalize(number)
                && name.chars().any(char::is_alphabetic)
            {
                self.names.insert(key, name.clone());
            }
        }
    }

    pub fn name(&self, number: &str) -> Option<&str> {
        let key = self.region.normalize(number)?;
        self.names.get(&key).map(String::as_str).or_else(|| {
            self.boards
                .iter()
                .find(|(board, _)| {
                    key.strip_prefix(board.as_str())
                        .is_some_and(|rest| (1..=EXTENSION).contains(&rest.len()))
                })
                .map(|(_, name)| name.as_str())
        })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::{Kind, Medium};

    fn call(number: &str, name: &str) -> Call {
        Call {
            id: 0,
            kind: Kind::Incoming,
            medium: Medium::Voice,
            port: 0,
            number: Some(number.into()),
            name: Some(name.into()),
            line: None,
            device: None,
            date: None,
            minutes: 0,
            path: None,
        }
    }

    fn number(kind: &str, number: &str) -> Number {
        Number {
            kind: kind.into(),
            number: number.into(),
        }
    }

    #[test]
    fn editing_keeps_the_rest() {
        let text = "<contact><category>1</category><person><realName>A &amp; B</realName>\
            <imageURL>/x.jpg</imageURL></person><telephony><services><email>a@example.org</email></services>\
            <number type=\"home\" quickdial=\"7\" prio=\"1\">030 1</number><number type=\"mobile\" prio=\"0\">0171 2</number>\
            </telephony><uniqueid>9</uniqueid></contact>";
        let old = parse(text).unwrap().remove(0);
        let same = edit(text, &old, "A & B", &old.numbers).unwrap();
        assert_eq!(same, text);

        let numbers = [
            number("work", "030 11"),
            number("mobile", ""),
            number("fax_work", "030 3"),
        ];
        let new = edit(text, &old, "C <D>", &numbers).unwrap();
        assert_eq!(
            new,
            "<contact><category>1</category><person><realName>C &lt;D&gt;</realName>\
            <imageURL>/x.jpg</imageURL></person><telephony><services><email>a@example.org</email></services>\
            <number type=\"work\" quickdial=\"7\" prio=\"1\">030 11</number>\
            <number type=\"fax_work\" prio=\"0\">030 3</number></telephony><uniqueid>9</uniqueid></contact>"
        );
        // Changed by somebody else meanwhile.
        assert!(matches!(
            edit(&new, &old, "E", &numbers),
            Err(Error::Changed)
        ));
    }

    #[test]
    fn only_missing_ones() {
        let contact = |name: &str, numbers: &[&str]| Contact {
            book: None,
            id: None,
            name: name.into(),
            numbers: numbers.iter().map(|n| number("home", n)).collect(),
        };
        let have = [contact("Jonas", &["+49 171 1", "030 2"])];
        let file = [
            contact("jonas ", &["0171/1"]),
            contact("Jonas", &["0171 1", "030 3"]),
            contact("Marlene", &["040 4"]),
            contact("Marlene", &["040-4"]),
        ];
        let new = missing(&Region::default(), &have, &file);
        assert_eq!(new, file[1..3]);
    }

    #[test]
    fn number_for_an_entry_without_one() {
        let text = "<contact><person><realName>A</realName></person><telephony/></contact>";
        let old = parse(text).unwrap().remove(0);
        let new = edit(text, &old, "A", &[number("home", "1")]).unwrap();
        assert_eq!(parse(&new).unwrap()[0].numbers, [number("home", "1")]);
    }

    #[test]
    fn extension_of_a_switchboard() {
        let contact = |name: &str, number: &str| Contact {
            book: None,
            id: None,
            name: name.into(),
            numbers: vec![Number {
                kind: "work".into(),
                number: number.into(),
            }],
        };
        let names = Directory::new(
            Region::default(),
            &[
                contact("Stadtwerke", "030 23125-0"),
                contact("Privat", "040 66969110"),
                contact("Frau Durchwahl", "030 23125-77"),
            ],
        );
        assert_eq!(names.name("03023125014"), Some("Stadtwerke"));
        assert_eq!(names.name("030231250"), Some("Stadtwerke"));
        assert_eq!(names.name("0302312577"), Some("Frau Durchwahl"));
        assert_eq!(names.name("03023125"), None);
        assert_eq!(names.name("03023125123456"), None);
        assert_eq!(names.name("04066969118"), None);
    }

    #[test]
    fn call_list_wins() {
        let contact = |name: &str| Contact {
            book: None,
            id: None,
            name: name.into(),
            numbers: vec![Number {
                kind: "home".into(),
                number: "030 23125014".into(),
            }],
        };
        let mut names = Directory::new(Region::default(), &[contact("Erste"), contact("Zweite")]);
        assert_eq!(names.name("03023125014"), Some("Erste"));
        names.learn(&[
            call("03023125014", "Zweite"),
            call("03023125014", "Alt"),
            call("+494066969118", "Nur in der Liste"),
            call("03023125015", "03023125015"),
        ]);
        assert_eq!(names.name("+49 30 23125014"), Some("Zweite"));
        assert_eq!(names.name("04066969118"), Some("Nur in der Liste"));
        assert_eq!(names.name("03023125015"), None);
    }
}
