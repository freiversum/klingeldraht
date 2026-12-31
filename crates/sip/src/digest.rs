//! The login with a challenge, as in HTTP and SIP (RFC 2617).

use md5::{Digest as _, Md5};

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn md5(text: &str) -> String {
    hex(&Md5::digest(text))
}

/// The values of a header like `Digest realm="…", nonce="…"`.
pub fn fields(header: &str) -> Vec<(String, String)> {
    let mut rest = header.trim();
    // The scheme comes first.
    if let Some((first, after)) = rest.split_once(char::is_whitespace)
        && !first.contains('=')
    {
        rest = after;
    }
    let mut fields = Vec::new();
    while let Some((name, after)) = rest.split_once('=') {
        let name = name.trim_matches([' ', ',', '\t']).to_ascii_lowercase();
        let after = after.trim_start();
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let mut value = String::new();
                let mut chars = quoted.char_indices();
                let mut end = quoted.len();
                while let Some((at, c)) = chars.next() {
                    match c {
                        '\\' => value.extend(chars.next().map(|(_, c)| c)),
                        '"' => {
                            end = at + 1;
                            break;
                        }
                        c => value.push(c),
                    }
                }
                (value, &quoted[end..])
            }
            None => {
                let (value, next) = after.split_once(',').unwrap_or((after, ""));
                (value.trim().to_owned(), next)
            }
        };
        fields.push((name, value));
        rest = next;
    }
    fields
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    qop: bool,
    /// The nonce was right once and is only too old.
    pub stale: bool,
}

impl Challenge {
    /// `None` for what this cannot answer.
    pub fn parse(header: &str) -> Option<Self> {
        if !header
            .trim_start()
            .get(..7)?
            .eq_ignore_ascii_case("digest ")
        {
            return None;
        }
        let fields = fields(header);
        let get = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        if get("algorithm").is_some_and(|a| !a.eq_ignore_ascii_case("md5")) {
            return None;
        }
        let qop = get("qop");
        if qop
            .as_ref()
            .is_some_and(|q| !q.split(',').any(|q| q.trim() == "auth"))
        {
            return None;
        }
        Some(Self {
            realm: get("realm")?,
            nonce: get("nonce")?,
            opaque: get("opaque"),
            qop: qop.is_some(),
            stale: get("stale").is_some_and(|s| s.eq_ignore_ascii_case("true")),
        })
    }

    /// The value for the header `Authorization`. `count` goes up with every
    /// use of the same challenge.
    pub fn answer(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
        count: u32,
    ) -> String {
        self.answer_with(username, password, method, uri, count, &crate::token())
    }

    fn answer_with(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
        count: u32,
        cnonce: &str,
    ) -> String {
        let (realm, nonce) = (&self.realm, &self.nonce);
        let a1 = md5(&format!("{username}:{realm}:{password}"));
        let a2 = md5(&format!("{method}:{uri}"));
        let quote = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
        let mut header = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", algorithm=MD5",
            quote(username),
            quote(realm),
            quote(nonce)
        );
        let response = if self.qop {
            header.push_str(&format!(", qop=auth, nc={count:08x}, cnonce=\"{cnonce}\""));
            md5(&format!("{a1}:{nonce}:{count:08x}:{cnonce}:auth:{a2}"))
        } else {
            md5(&format!("{a1}:{nonce}:{a2}"))
        };
        header.push_str(&format!(", response=\"{response}\""));
        if let Some(opaque) = &self.opaque {
            header.push_str(&format!(", opaque=\"{}\"", quote(opaque)));
        }
        header
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_of_the_rfc() {
        let challenge = Challenge::parse(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        let answer = challenge.answer_with(
            "Mufasa",
            "Circle Of Life",
            "GET",
            "/dir/index.html",
            1,
            "0a4f113b",
        );
        assert!(
            answer.contains(r#"response="6629fae49393a05397450978507c4ef1""#),
            "{answer}"
        );
        assert!(answer.contains("nc=00000001"));
    }

    #[test]
    fn without_qop() {
        let challenge = Challenge::parse(r#"Digest realm="fritz.box", nonce="A1B2""#).unwrap();
        let answer = challenge.answer("620", "x", "REGISTER", "sip:fritz.box", 1);
        assert!(!answer.contains("cnonce"));
        let response = md5(&format!(
            "{}:A1B2:{}",
            md5("620:fritz.box:x"),
            md5("REGISTER:sip:fritz.box")
        ));
        assert!(answer.contains(&response));
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        for header in [
            "Basic realm=\"x\"",
            "Digest realm=\"x\", nonce=\"y\", algorithm=SHA-256",
            "Digest realm=\"x\"",
            "Dig",
            "",
        ] {
            assert_eq!(Challenge::parse(header), None, "{header}");
        }
    }

    #[test]
    fn quoted_values() {
        assert_eq!(
            fields(r#"Digest a="1, \"2\"",b=3 , c="""#),
            [
                ("a".into(), "1, \"2\"".into()),
                ("b".into(), "3".into()),
                ("c".into(), String::new())
            ]
        );
    }
}
