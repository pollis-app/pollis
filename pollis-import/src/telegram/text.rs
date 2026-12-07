//! A Telegram message's text, entities and non-text content as Pollis
//! message text.
//!
//! Pollis formatting has six styles (`design/messageFormat.ts`): `**bold**`,
//! `*italic*`, `__underline__`, `~~strike~~`, `` `code` `` and fenced blocks.
//! Telegram's other entities become plain text: a link with its own text
//! keeps the address after it, a spoiler shows its text, a quote gets `> `.
//! Plain text is escaped, so a `*` someone typed stays a `*`.

use serde_json::Value;

/// The characters Pollis formatting reads as markers; `\` before one keeps it literal.
pub use crate::text::escape;

/// The message text as Pollis markdown, from `text_entities` (always an
/// array in current exports) or else `text` (a string, or an array of
/// strings and entity objects in older ones).
pub fn message_text(v: &Value) -> String {
    let entities = match v.get("text_entities") {
        Some(Value::Array(items)) if !items.is_empty() => items,
        _ => match v.get("text") {
            Some(Value::String(s)) => return escape(s),
            Some(Value::Array(items)) => items,
            _ => return String::new(),
        },
    };
    let mut out = String::new();
    for item in entities {
        match item {
            Value::String(s) => out.push_str(&escape(s)),
            Value::Object(_) => out.push_str(&entity(item)),
            _ => {}
        }
    }
    out
}

fn entity(e: &Value) -> String {
    let text = str_of(e, "text").unwrap_or_default();
    let kind = str_of(e, "type").unwrap_or("plain");
    match kind {
        "bold" => wrap("**", text),
        "italic" => wrap("*", text),
        "underline" => wrap("__", text),
        "strikethrough" => wrap("~~", text),
        "code" => inline_code(text),
        "pre" => fence(text, str_of(e, "language")),
        "text_link" => match str_of(e, "href") {
            Some(href) if !href.is_empty() && href != text => format!("{} ({href})", escape(text)),
            _ => text.to_string(),
        },
        // An address, a handle or a command is an atom in Pollis text: a
        // marker inside one is part of it, so it is never escaped.
        "link" | "email" | "mention" | "bot_command" | "phone" | "bank_card" => text.to_string(),
        "blockquote" => text
            .split('\n')
            .map(|line| format!("> {}", escape(line)))
            .collect::<Vec<_>>()
            .join("\n"),
        // Spoilers, name mentions, hashtags, cashtags, custom emoji (their
        // fallback character) and anything newer: the text as written.
        _ => escape(text),
    }
}

/// A style around `text`. Pollis markers need content that neither starts
/// nor ends with whitespace, so surrounding whitespace moves outside them.
fn wrap(marker: &str, text: &str) -> String {
    let inner = text.trim();
    if inner.is_empty() {
        return escape(text);
    }
    let start = text.len() - text.trim_start().len();
    let end = start + inner.len();
    format!("{}{marker}{}{marker}{}", &text[..start], escape(inner), &text[end..])
}

fn inline_code(text: &str) -> String {
    if text.trim().is_empty() {
        return escape(text);
    }
    if text.contains('\n') {
        return fence(text, None);
    }
    // Pollis inline code opens with one or two backticks; text holding a
    // backtick takes two, padded so a backtick at either end stays inside.
    if text.contains("``") {
        return escape(text);
    }
    if text.contains('`') {
        return format!("`` {text} ``");
    }
    format!("`{text}`")
}

fn fence(text: &str, language: Option<&str>) -> String {
    // A line of ``` inside would close the fence early.
    if text.lines().any(|l| l.trim_start().starts_with("```")) {
        return escape(text);
    }
    let lang = language
        .filter(|l| l.chars().all(|c| c.is_ascii_alphanumeric() || "_+#.-".contains(c)))
        .unwrap_or("");
    format!("\n```{lang}\n{}\n```\n", text.trim_end_matches('\n'))
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// A number Telegram may write as a JSON number or a string.
pub fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A poll, a place, a contact or a game as a plain-text summary; `None`
/// for a message with none of them.
pub fn summaries(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(poll) = v.get("poll").filter(|p| p.is_object()) {
        let question = str_of(poll, "question").unwrap_or_default();
        let mut lines = vec![format!("Poll: {}", escape(question))];
        if let Some(Value::Array(answers)) = poll.get("answers") {
            for a in answers {
                let text = str_of(a, "text").unwrap_or_default();
                match number(a.get("voters")) {
                    Some(n) => lines.push(format!("- {} ({n})", escape(text))),
                    None => lines.push(format!("- {}", escape(text))),
                }
            }
        }
        if let Some(total) = number(poll.get("total_voters")) {
            lines.push(format!("{total} voters"));
        }
        out.push(lines.join("\n"));
    }
    if let Some(loc) = v.get("location_information").filter(|l| l.is_object()) {
        let lat = number(loc.get("latitude"));
        let lon = number(loc.get("longitude"));
        let place = [str_of(v, "place_name"), str_of(v, "address")]
            .into_iter()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .map(escape)
            .collect::<Vec<_>>()
            .join(", ");
        let mut line = String::from("Location");
        if !place.is_empty() {
            line.push_str(&format!(": {place}"));
        }
        if let (Some(lat), Some(lon)) = (lat, lon) {
            line.push_str(&format!(" ({lat}, {lon})"));
        }
        out.push(line);
    }
    if let Some(c) = v.get("contact_information").filter(|c| c.is_object()) {
        let name = [str_of(c, "first_name"), str_of(c, "last_name")]
            .into_iter()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let phone = str_of(c, "phone_number").unwrap_or_default();
        let parts: Vec<String> = [name.as_str(), phone].into_iter().filter(|s| !s.is_empty()).map(escape).collect();
        out.push(format!("Contact: {}", parts.join(", ")));
    }
    if let Some(title) = str_of(v, "game_title").filter(|t| !t.is_empty()) {
        out.push(format!("Game: {}", escape(title)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_text_is_escaped() {
        assert_eq!(message_text(&json!({ "text": "2*3 = 6 and a_b ~ `x`" })), "2\\*3 = 6 and a\\_b \\~ \\`x\\`");
    }

    #[test]
    fn entities_become_pollis_markdown() {
        let v = json!({
            "text": "ignored when entities exist",
            "text_entities": [
                { "type": "plain", "text": "Hi " },
                { "type": "bold", "text": "there " },
                { "type": "italic", "text": "you" },
                { "type": "plain", "text": ", see " },
                { "type": "text_link", "text": "the doc", "href": "https://example.com/a_b" },
                { "type": "plain", "text": " or " },
                { "type": "link", "text": "https://example.com/x_y" },
                { "type": "plain", "text": " " },
                { "type": "mention", "text": "@some_one" },
                { "type": "plain", "text": " " },
                { "type": "spoiler", "text": "secret" },
                { "type": "plain", "text": " " },
                { "type": "code", "text": "a`b" },
                { "type": "plain", "text": " " },
                { "type": "strikethrough", "text": "old" },
                { "type": "underline", "text": "u" },
                { "type": "new_kind_from_later_versions", "text": "*x*" }
            ]
        });
        assert_eq!(
            message_text(&v),
            "Hi **there** *you*, see the doc (https://example.com/a_b) or https://example.com/x_y @some_one secret `` a`b `` ~~old~~__u__\\*x\\*"
        );
    }

    #[test]
    fn older_exports_mix_strings_and_entities_in_text() {
        let v = json!({ "text": ["see ", { "type": "bold", "text": "this" }, "!"] });
        assert_eq!(message_text(&v), "see **this**!");
    }

    #[test]
    fn pre_becomes_a_fence_with_its_language() {
        let v = json!({ "text_entities": [{ "type": "pre", "text": "fn main() {}\n", "language": "rust" }] });
        assert_eq!(message_text(&v), "\n```rust\nfn main() {}\n```\n");
    }

    #[test]
    fn a_quote_is_prefixed() {
        let v = json!({ "text_entities": [{ "type": "blockquote", "text": "one\ntwo" }] });
        assert_eq!(message_text(&v), "> one\n> two");
    }

    #[test]
    fn blank_styles_stay_plain() {
        let v = json!({ "text_entities": [{ "type": "bold", "text": "  " }, { "type": "italic", "text": "" }] });
        assert_eq!(message_text(&v), "  ");
    }

    #[test]
    fn summaries_cover_polls_places_and_contacts() {
        let v = json!({
            "poll": { "question": "Pizza?", "total_voters": 3, "answers": [
                { "text": "Yes", "voters": 2, "chosen": true },
                { "text": "No", "voters": 1, "chosen": false }
            ]},
            "location_information": { "latitude": 52.5, "longitude": 13.4 },
            "place_name": "Cafe", "address": "Main St 1",
            "contact_information": { "first_name": "Ada", "last_name": "L", "phone_number": "+100" }
        });
        assert_eq!(
            summaries(&v),
            vec![
                "Poll: Pizza?\n- Yes (2)\n- No (1)\n3 voters".to_string(),
                "Location: Cafe, Main St 1 (52.5, 13.4)".to_string(),
                "Contact: Ada L, +100".to_string(),
            ]
        );
    }
}
