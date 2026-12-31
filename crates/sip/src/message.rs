//! Requests and answers as text (RFC 3261).

use std::fmt::Write;

/// Enough for anything a router sends, and no way to fill the memory.
const MAX_HEADERS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Request { method: String, uri: String },
    Response { code: u16, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub start: Start,
    headers: Vec<(String, String)>,
    pub body: String,
}

/// The long name of a header that may be shortened.
fn long(name: &str) -> &str {
    match name {
        "v" | "V" => "Via",
        "f" | "F" => "From",
        "t" | "T" => "To",
        "i" | "I" => "Call-ID",
        "m" | "M" => "Contact",
        "l" | "L" => "Content-Length",
        "c" | "C" => "Content-Type",
        "k" | "K" => "Supported",
        name => name,
    }
}

impl Message {
    pub fn request(method: &str, uri: &str) -> Self {
        Self {
            start: Start::Request {
                method: method.into(),
                uri: uri.into(),
            },
            headers: Vec::new(),
            body: String::new(),
        }
    }

    /// An answer with everything that has to be the same as in the request.
    pub fn answer(request: &Self, code: u16, reason: &str) -> Self {
        let mut answer = Self {
            start: Start::Response {
                code,
                reason: reason.into(),
            },
            headers: Vec::new(),
            body: String::new(),
        };
        for name in ["Via", "Record-Route", "From", "To", "Call-ID", "CSeq"] {
            for value in request.all(name) {
                answer.headers.push((name.into(), value.into()));
            }
        }
        answer
    }

    pub fn parse(data: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(data).ok()?;
        let (head, body) = text
            .split_once("\r\n\r\n")
            .or_else(|| text.split_once("\n\n"))
            .unwrap_or((text, ""));
        let mut lines = head.lines();
        let first = lines.next()?;
        let start = match first.strip_prefix("SIP/2.0 ") {
            Some(status) => {
                let (code, reason) = status.split_once(' ').unwrap_or((status, ""));
                Start::Response {
                    code: code.parse().ok().filter(|c| (100..700).contains(c))?,
                    reason: reason.into(),
                }
            }
            None => {
                let mut parts = first.split(' ');
                let (method, uri) = (parts.next()?, parts.next()?);
                if parts.next()? != "SIP/2.0"
                    || method.is_empty()
                    || !method.bytes().all(|b| b.is_ascii_uppercase())
                {
                    return None;
                }
                Start::Request {
                    method: method.into(),
                    uri: uri.into(),
                }
            }
        };
        let mut headers: Vec<(String, String)> = Vec::new();
        for line in lines {
            if line.starts_with([' ', '\t']) {
                // Goes on from the line before.
                let (_, value) = headers.last_mut()?;
                value.push(' ');
                value.push_str(line.trim());
                continue;
            }
            let (name, value) = line.split_once(':')?;
            if headers.len() == MAX_HEADERS {
                return None;
            }
            headers.push((long(name.trim()).into(), value.trim().into()));
        }
        let mut message = Self {
            start,
            headers,
            body: String::new(),
        };
        let length = message
            .get("Content-Length")
            .and_then(|l| l.parse().ok())
            .unwrap_or(body.len());
        message.body = body.get(..length.min(body.len()))?.to_owned();
        Some(message)
    }

    pub fn method(&self) -> Option<&str> {
        match &self.start {
            Start::Request { method, .. } => Some(method),
            Start::Response { .. } => None,
        }
    }

    pub fn code(&self) -> Option<u16> {
        match self.start {
            Start::Response { code, .. } => Some(code),
            Start::Request { .. } => None,
        }
    }

    /// The first value of this header.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.all(name).next()
    }

    pub fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn add(&mut self, name: &str, value: impl Into<String>) -> &mut Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Instead of all values it has.
    pub fn set(&mut self, name: &str, value: impl Into<String>) -> &mut Self {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        self.add(name, value)
    }

    pub fn with_body(&mut self, kind: &str, body: String) -> &mut Self {
        self.set("Content-Type", kind);
        self.body = body;
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut text = match &self.start {
            Start::Request { method, uri } => format!("{method} {uri} SIP/2.0\r\n"),
            Start::Response { code, reason } => format!("SIP/2.0 {code} {reason}\r\n"),
        };
        for (name, value) in &self.headers {
            // A line break would be the start of another header.
            let value: String = value.chars().filter(|c| !c.is_control()).collect();
            let _ = write!(text, "{name}: {value}\r\n");
        }
        let _ = write!(
            text,
            "Content-Length: {}\r\n\r\n{}",
            self.body.len(),
            self.body
        );
        text.into_bytes()
    }

    /// Number and method of the request this belongs to.
    pub fn sequence(&self) -> Option<(u32, &str)> {
        let (number, method) = self.get("CSeq")?.split_once(' ')?;
        Some((number.parse().ok()?, method.trim()))
    }

    /// Tells which request an answer is for.
    pub fn branch(&self) -> Option<&str> {
        parameter(self.get("Via")?, "branch")
    }
}

/// A parameter such as `;tag=…`, outside of `<…>`.
pub fn parameter<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    let rest = value.rsplit_once('>').map_or(value, |(_, rest)| rest);
    rest.split(';').skip(1).find_map(|part| {
        let (key, value) = part.split_once('=')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// The address in a header like `"Name" <sip:…>;tag=…`.
pub fn uri(value: &str) -> &str {
    match value.split_once('<') {
        Some((_, rest)) => rest.split('>').next().unwrap_or(rest),
        None => value.split(';').next().unwrap_or(value),
    }
    .trim()
}

/// The name in front of an address.
pub fn display_name(value: &str) -> Option<String> {
    let (name, _) = value.split_once('<')?;
    let name = name.trim();
    let name = match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(quoted) => quoted.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => name.to_owned(),
    };
    Some(name).filter(|n| !n.is_empty())
}

/// What comes before the `@`, without its escapes.
pub fn user(uri: &str) -> Option<String> {
    let rest = uri.split_once(':')?.1;
    let user = rest.split_once('@')?.0;
    let user = user.split([';', ':']).next()?;
    let mut text = Vec::new();
    let mut bytes = user.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            text.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            text.push(byte);
        }
    }
    String::from_utf8(text).ok().filter(|u| !u.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVITE: &str = "INVITE sip:phone@192.0.2.5:5070 SIP/2.0\r\n\
        v: SIP/2.0/UDP 192.0.2.1:5060;branch=z9hG4bK1;rport\r\n\
        From: \"Vogt, \\\"M\\\"\" <sip:04066969118@fritz.box>;tag=A1\r\n\
        t: <sip:phone@fritz.box>\r\n\
        Call-ID: 1\r\n  @x\r\n\
        CSeq: 7 INVITE\r\n\
        Content-Length: 4\r\n\r\nv=0\nrest";

    #[test]
    fn reads() {
        let m = Message::parse(INVITE.as_bytes()).unwrap();
        assert_eq!(m.method(), Some("INVITE"));
        assert_eq!(m.branch(), Some("z9hG4bK1"));
        assert_eq!(m.sequence(), Some((7, "INVITE")));
        assert_eq!(m.get("call-id"), Some("1 @x"));
        assert_eq!(m.body, "v=0\n");
        let from = m.get("From").unwrap();
        assert_eq!(parameter(from, "tag"), Some("A1"));
        assert_eq!(display_name(from).as_deref(), Some("Vogt, \"M\""));
        assert_eq!(user(uri(from)).as_deref(), Some("04066969118"));
    }

    #[test]
    fn there_and_back() {
        let mut m = Message::request("BYE", "sip:a@b");
        m.add("Call-ID", "x\r\nEvil: 1")
            .with_body("text/plain", "hi".into());
        let again = Message::parse(&m.bytes()).unwrap();
        assert_eq!(again.get("Evil"), None);
        assert_eq!(again.body, "hi");
    }

    #[test]
    fn garbage() {
        for text in [
            "",
            "\r\n\r\n",
            "INVITE",
            "INVITE sip:a HTTP/1.1\r\n\r\n",
            "SIP/2.0 abc\r\n\r\n",
            "SIP/2.0 999 x\r\n\r\n",
            "BYE sip:a SIP/2.0\r\n folded\r\n\r\n",
            "BYE sip:a SIP/2.0\r\nno colon\r\n\r\n",
        ] {
            assert_eq!(Message::parse(text.as_bytes()), None, "{text:?}");
        }
        assert_eq!(Message::parse(&[0xff, 0xfe]), None);
    }

    #[test]
    fn users() {
        assert_eq!(user("sip:%2321%23@h").as_deref(), Some("#21#"));
        assert_eq!(user("sip:**620@h").as_deref(), Some("**620"));
        for bad in ["sip:h", "sip:%2@h", "sip:%zz@h", "sip:@h", ""] {
            assert_eq!(user(bad), None, "{bad}");
        }
    }
}
