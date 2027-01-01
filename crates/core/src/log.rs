//! What the router writes down about itself. Lines are like
//! `31.12.26 23:59:01 text`.

use chrono::NaiveDateTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub date: Option<NaiveDateTime>,
    pub text: String,
}

/// In the order of the router, the newest first.
pub(crate) fn parse(log: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for line in log.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let dated = NaiveDateTime::parse_and_remainder(line, "%d.%m.%y %H:%M:%S");
        match (dated, entries.last_mut()) {
            (Ok((date, text)), _) => entries.push(Entry {
                date: Some(date),
                text: text.trim().to_owned(),
            }),
            // The rest of a long message.
            (Err(_), Some(last)) => {
                last.text.push(' ');
                last.text.push_str(line);
            }
            (Err(_), None) => entries.push(Entry {
                date: None,
                text: line.to_owned(),
            }),
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn lines() {
        let log = "31.12.26 23:59:01 Internet: 5 GHz on.\nmore of it\r\n\n01.02.26 03:04:05 B";
        let entries = parse(log);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "Internet: 5 GHz on. more of it");
        assert_eq!(entries[0].date.unwrap().to_string(), "2026-12-31 23:59:01");
        assert_eq!(entries[1].text, "B");
        assert_eq!(parse("odd")[0].date, None);
        assert!(parse("").is_empty());
    }
}
