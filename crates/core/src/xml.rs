use roxmltree::Node;

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The trimmed text of a child element; empty and missing are the same.
pub fn text(node: Node<'_, '_>, name: &str) -> Option<String> {
    let text = node
        .children()
        .find(|n| n.has_tag_name(name))?
        .text()?
        .trim();
    (!text.is_empty()).then(|| text.to_owned())
}

pub fn flag(node: Node<'_, '_>, name: &str) -> bool {
    text(node, name).as_deref() == Some("1")
}

pub fn date(node: Node<'_, '_>, name: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(&text(node, name)?, "%d.%m.%y %H:%M").ok()
}

/// `h:mm`, rounded up to minutes by the router.
pub fn minutes(node: Node<'_, '_>, name: &str) -> u32 {
    text(node, name)
        .and_then(|t| {
            let (h, m) = t.split_once(':')?;
            h.parse::<u32>()
                .ok()?
                .checked_mul(60)?
                .checked_add(m.parse().ok()?)
        })
        .unwrap_or(0)
}
