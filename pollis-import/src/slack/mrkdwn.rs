//! Slack's message markup ("mrkdwn") as Pollis message text (#1179).
//!
//! What Slack writes and what a Pollis message shows:
//!
//! | Slack | Pollis |
//! |---|---|
//! | `<@U024BE7LH>`, `<@U024BE7LH\|ana>` | `@ana` (the person's name in the export) |
//! | `<#C02GEN>`, `<#C02GEN\|general>` | `#general` |
//! | `<!here>`, `<!channel>`, `<!everyone>` | `@here`, `@channel`, `@everyone` |
//! | `<!subteam^S01\|@design>` | `@design` |
//! | `<https://x.example\|label>` | `label (https://x.example)` |
//! | `<https://x.example>`, `<mailto:a@b.example\|a@b.example>` | the address |
//! | `*bold*`, `~strike~` | `**bold**`, `~~strike~~` |
//! | `_italic_`, `` `code` ``, ```` ``` ```` blocks | the same |
//! | `&amp;`, `&lt;`, `&gt;` | `&`, `<`, `>` |
//!
//! Text inside code is left as Slack stored it, except for the three entities.

use std::collections::BTreeMap;

/// Names the converter needs: people by user id, channels by channel id.
pub struct Names<'a> {
    pub people: &'a BTreeMap<String, String>,
    pub channels: &'a BTreeMap<String, String>,
}

/// Slack mrkdwn → Pollis message text.
pub fn to_pollis(text: &str, names: &Names<'_>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let fence_toggles = line.matches("```").count() % 2 == 1;
        if in_fence {
            out.push_str(&decode_entities(line));
        } else {
            out.push_str(&convert_line(line, names));
        }
        if fence_toggles {
            in_fence = !in_fence;
        }
    }
    out
}

/// One line outside a code fence: links first, then the styles that differ.
fn convert_line(line: &str, names: &Names<'_>) -> String {
    // A fence opening mid-line: convert before it, keep the rest.
    if let Some(at) = line.find("```") {
        let (head, tail) = line.split_at(at);
        return format!("{}{}", convert_line(head, names), decode_entities(tail));
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        out.push_str(&styles(&rest[..start]));
        out.push_str(&link(&rest[start + 1..start + len], names));
        rest = &rest[start + len + 1..];
    }
    out.push_str(&styles(rest));
    out
}

/// The inside of one `<...>`.
fn link(inner: &str, names: &Names<'_>) -> String {
    let (target, label) = match inner.split_once('|') {
        Some((t, l)) => (t, Some(decode_entities(l))),
        None => (inner, None),
    };
    if let Some(id) = target.strip_prefix('@') {
        let name = names.people.get(id).cloned().or(label).unwrap_or_else(|| id.to_string());
        return format!("@{}", name.trim_start_matches('@'));
    }
    if let Some(id) = target.strip_prefix('#') {
        let name = names.channels.get(id).cloned().or(label).unwrap_or_else(|| id.to_string());
        return format!("#{name}");
    }
    if let Some(special) = target.strip_prefix('!') {
        if let Some(l) = label {
            return if l.starts_with('@') { l } else { format!("@{l}") };
        }
        let word = special.split('^').next().unwrap_or(special);
        return format!("@{word}");
    }
    let url = decode_entities(target);
    let shown = url.strip_prefix("mailto:").unwrap_or(&url).to_string();
    match label {
        Some(l) if !l.is_empty() && l != shown && l != url => format!("{l} ({shown})"),
        _ => shown,
    }
}

/// Plain text between links: Slack's single-marker bold and strike become
/// Pollis's double markers; inline code is left alone.
fn styles(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for (i, part) in text.split('`').enumerate() {
        if i > 0 {
            out.push('`');
        }
        // Odd parts sit between backticks: code.
        if i % 2 == 1 {
            out.push_str(&decode_entities(part));
        } else {
            let doubled = double_marker(&double_marker(part, '*'), '~');
            out.push_str(&decode_entities(&doubled));
        }
    }
    out
}

/// `*x*` → `**x**` where the pair is Slack style: the opener starts a word, the
/// closer ends one, and neither touches whitespace on its inner side.
fn double_marker(text: &str, marker: char) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let opens = chars[i] == marker
            && (i == 0 || !chars[i - 1].is_alphanumeric())
            && chars.get(i + 1).is_some_and(|c| !c.is_whitespace() && *c != marker);
        if opens {
            let close = (i + 2..chars.len()).find(|&j| {
                chars[j] == marker
                    && !chars[j - 1].is_whitespace()
                    && chars.get(j + 1).is_none_or(|c| !c.is_alphanumeric())
            });
            if let Some(j) = close {
                pairs.push((i, j));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    if pairs.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + pairs.len() * 2);
    let mut next = pairs.iter().peekable();
    for (i, c) in chars.iter().enumerate() {
        out.push(*c);
        if let Some(&&(a, b)) = next.peek() {
            if i == a {
                out.push(marker);
            } else if i == b {
                out.push(marker);
                next.next();
            }
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(text: &str) -> String {
        let people = BTreeMap::from([("U01ANA".to_string(), "ana".to_string())]);
        let channels = BTreeMap::from([("C02GEN".to_string(), "general".to_string())]);
        to_pollis(text, &Names { people: &people, channels: &channels })
    }

    #[test]
    fn mentions_and_channels_use_the_export_names() {
        assert_eq!(convert("hi <@U01ANA>, see <#C02GEN>"), "hi @ana, see #general");
        assert_eq!(convert("<@U09XYZ|zed> and <#C09|old-name>"), "@zed and #old-name");
        assert_eq!(convert("<@U09XYZ>"), "@U09XYZ");
        assert_eq!(convert("<!here> <!channel> <!subteam^S01|@design>"), "@here @channel @design");
    }

    #[test]
    fn links_keep_their_address() {
        assert_eq!(convert("<https://x.example/a?b=1&amp;c=2>"), "https://x.example/a?b=1&c=2");
        assert_eq!(convert("read <https://x.example|the doc>"), "read the doc (https://x.example)");
        assert_eq!(convert("<https://x.example|https://x.example>"), "https://x.example");
        assert_eq!(convert("<mailto:a@b.example|a@b.example>"), "a@b.example");
    }

    #[test]
    fn slack_styles_become_pollis_styles() {
        assert_eq!(convert("*ship it* now"), "**ship it** now");
        assert_eq!(convert("~old~ _new_"), "~~old~~ _new_");
        assert_eq!(convert("2*3*4 and a*b"), "2*3*4 and a*b");
        assert_eq!(convert("* not bold *"), "* not bold *");
        assert_eq!(convert("`*code*` *bold*"), "`*code*` **bold**");
    }

    #[test]
    fn entities_decode_and_fences_stay_verbatim() {
        assert_eq!(convert("a &lt; b &amp;&amp; c &gt; d"), "a < b && c > d");
        assert_eq!(convert("```\n*x* <@U01ANA> &lt;\n```\n*y*"), "```\n*x* <@U01ANA> <\n```\n**y**");
    }
}
