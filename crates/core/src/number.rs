//! Comparing phone numbers written in different ways.

use serde::{Deserialize, Serialize};

/// Where the line is, so that local numbers can be completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    /// Without prefix, for example `49`.
    pub country: String,
    /// Without prefix, for example `30`; empty if unknown.
    pub area: String,
}

impl Default for Region {
    fn default() -> Self {
        Self {
            country: "49".into(),
            area: String::new(),
        }
    }
}

impl Region {
    /// The number as `00<country><area><subscriber>`, or `None` if it is no
    /// outside number: internal (`**9`), a code (`*96*`), or withheld.
    pub fn normalize(&self, number: &str) -> Option<String> {
        let number = number.trim();
        if number.contains(['*', '#', '@']) {
            return None;
        }
        // "+49 (0)30 …": the zero in brackets is not dialled.
        let international = number.starts_with('+') || number.starts_with("00");
        let number = if international {
            number.replace("(0)", "")
        } else {
            number.to_owned()
        };
        let plus = number.starts_with('+');
        let digits: String = number.chars().filter(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        Some(if plus {
            format!("00{digits}")
        } else if digits.starts_with("00") {
            digits
        } else if let Some(national) = digits.strip_prefix('0') {
            format!("00{}{national}", self.country)
        } else if self.area.is_empty() || digits.len() < 4 || digits.starts_with("11") {
            // Emergency and service numbers have no area code.
            digits
        } else {
            format!("00{}{}{digits}", self.country, self.area)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_number() {
        let r = Region {
            country: "49".into(),
            area: "30".into(),
        };
        for n in [
            "030 23125-014",
            "+49 30 23125014",
            "004930 23125014",
            "23125014",
            "+49 (0)30/23125014",
        ] {
            assert_eq!(r.normalize(n).as_deref(), Some("00493023125014"), "{n}");
        }
    }

    #[test]
    fn special_numbers() {
        let r = Region {
            country: "49".into(),
            area: "30".into(),
        };
        for n in ["**9", "*96*", "", "Anonym", "sip@example.org"] {
            assert_eq!(r.normalize(n), None, "{n}");
        }
        assert_eq!(r.normalize("112").as_deref(), Some("112"));
        assert_eq!(r.normalize("116117").as_deref(), Some("116117"));
        assert_eq!(
            Region::default().normalize("23125014").as_deref(),
            Some("23125014")
        );
    }
}
