//! Matrix's formatted bodies (`format: org.matrix.custom.html`) to Pollis's
//! message formatting (`design/messageFormat.ts`: bold, italic, underline,
//! strikethrough, inline code and fenced code, nothing else).
//!
//! The output is text, never HTML: every tag is either mapped to one of those
//! markers or dropped with its content kept, so no markup reaches a client.
//! `<mx-reply>` (the reply fallback), `<script>` and `<style>` are dropped
//! with their content. Links keep their text and, when it differs, the URL;
//! a `matrix.to` link to a person becomes `@name`.

use std::collections::BTreeMap;

/// What [`to_markdown`] needs to know about the room.
pub struct Names<'a> {
    /// Matrix user id → display name.
    pub people: &'a BTreeMap<String, String>,
}

/// An element whose text is collected apart and wrapped when it closes.
enum Frame {
    Style(&'static str),
    Code,
    Pre { lang: Option<String> },
    Link { href: Option<String> },
    Quote,
    Heading,
}

struct Open {
    tag: String,
    frame: Frame,
    out: String,
}

/// Convert a formatted body to Pollis markdown.
pub fn to_markdown(html: &str, names: &Names) -> String {
    let mut root = String::new();
    let mut stack: Vec<Open> = Vec::new();
    // Inside an element whose content is dropped (`mx-reply`, `script`, `style`).
    let mut skip: Vec<String> = Vec::new();
    // Ordered list counters; `None` for a bulleted list.
    let mut lists: Vec<Option<u32>> = Vec::new();
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < html.len() {
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                i = html[i..].find("-->").map_or(html.len(), |e| i + e + 3);
                continue;
            }
            let Some(end) = tag_end(html, i) else {
                // A lone `<` is text.
                if skip.is_empty() {
                    let pre = in_pre(&stack);
                    push_text(top(&mut root, &mut stack), "<", pre);
                }
                i += 1;
                continue;
            };
            let tag = Tag::parse(&html[i + 1..end]);
            i = end + 1;
            let Some(tag) = tag else {
                continue;
            };
            if !skip.is_empty() {
                if tag.closing && skip.last() == Some(&tag.name) {
                    skip.pop();
                } else if !tag.closing && !tag.self_closing && matches!(tag.name.as_str(), "mx-reply" | "script" | "style") {
                    skip.push(tag.name);
                }
                continue;
            }
            if tag.closing {
                close(&tag.name, &mut root, &mut stack, &mut lists, names);
            } else {
                open(tag, &mut root, &mut stack, &mut skip, &mut lists);
            }
            continue;
        }
        let next = html[i..].find('<').map_or(html.len(), |n| i + n);
        if skip.is_empty() {
            let pre = in_pre(&stack);
            let text = decode_entities(&html[i..next]);
            push_text(top(&mut root, &mut stack), &text, pre);
        }
        i = next;
    }
    // Close anything left open, innermost first.
    while let Some(o) = stack.last() {
        let name = o.tag.clone();
        close(&name, &mut root, &mut stack, &mut lists, names);
    }
    tidy(&root)
}

fn in_pre(stack: &[Open]) -> bool {
    stack.iter().any(|o| matches!(o.frame, Frame::Pre { .. } | Frame::Code))
}

fn top<'a>(root: &'a mut String, stack: &'a mut [Open]) -> &'a mut String {
    match stack.last_mut() {
        Some(o) => &mut o.out,
        None => root,
    }
}

/// The index of the `>` closing the tag that starts at `start`, if it is a tag.
fn tag_end(html: &str, start: usize) -> Option<usize> {
    let rest = &html[start + 1..];
    let first = rest.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '/') {
        return None;
    }
    let mut quote: Option<char> = None;
    for (n, c) in rest.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(start + 1 + n),
            _ => {}
        }
    }
    None
}

struct Tag {
    name: String,
    closing: bool,
    self_closing: bool,
    attrs: Vec<(String, String)>,
}

impl Tag {
    fn parse(inner: &str) -> Option<Tag> {
        let closing = inner.starts_with('/');
        let inner = inner.trim_start_matches('/');
        let self_closing = inner.trim_end().ends_with('/');
        let inner = inner.trim_end().trim_end_matches('/');
        let name_end = inner.find(|c: char| c.is_whitespace()).unwrap_or(inner.len());
        let name = inner[..name_end].to_ascii_lowercase();
        if name.is_empty() {
            return None;
        }
        let mut attrs = Vec::new();
        let mut rest = inner[name_end..].trim_start();
        while !rest.is_empty() {
            let key_end = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
            let key = rest[..key_end].to_ascii_lowercase();
            rest = rest[key_end..].trim_start();
            let mut value = String::new();
            if let Some(after) = rest.strip_prefix('=') {
                let after = after.trim_start();
                let (v, remaining) = match after.chars().next() {
                    Some(q @ ('"' | '\'')) => {
                        let body = &after[1..];
                        let close = body.find(q).unwrap_or(body.len());
                        (&body[..close], body.get(close + 1..).unwrap_or(""))
                    }
                    _ => {
                        let close = after.find(char::is_whitespace).unwrap_or(after.len());
                        (&after[..close], &after[close..])
                    }
                };
                value = decode_entities(v);
                rest = remaining.trim_start();
            }
            if !key.is_empty() {
                attrs.push((key, value));
            }
            if key_end == 0 && !rest.is_empty() && !rest.starts_with('=') {
                // Not an attribute character: skip it rather than loop.
                rest = &rest[rest.chars().next().map_or(1, char::len_utf8)..];
            }
        }
        Some(Tag { name, closing, self_closing, attrs })
    }

    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

fn open(tag: Tag, root: &mut String, stack: &mut Vec<Open>, skip: &mut Vec<String>, lists: &mut Vec<Option<u32>>) {
    let pre = in_pre(stack);
    let frame = match tag.name.as_str() {
        "mx-reply" | "script" | "style" if !tag.self_closing => {
            skip.push(tag.name);
            return;
        }
        "br" => {
            top(root, stack).push('\n');
            return;
        }
        "hr" => {
            let out = top(root, stack);
            block_break(out, 1);
            out.push_str("---");
            block_break(out, 1);
            return;
        }
        "img" => {
            // A custom emoji or an inline image: its alt text, if any.
            if let Some(alt) = tag.attr("alt").or(tag.attr("title")).filter(|a| !a.trim().is_empty()) {
                push_text(top(root, stack), alt, pre);
            }
            return;
        }
        "p" | "div" | "table" | "tr" | "details" | "summary" | "caption" => {
            block_break(top(root, stack), if tag.name == "p" { 2 } else { 1 });
            return;
        }
        "td" | "th" => {
            let out = top(root, stack);
            if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                out.push(' ');
            }
            return;
        }
        "ul" => {
            block_break(top(root, stack), 1);
            lists.push(None);
            return;
        }
        "ol" => {
            block_break(top(root, stack), 1);
            let start = tag.attr("start").and_then(|s| s.parse().ok()).unwrap_or(1u32);
            lists.push(Some(start));
            return;
        }
        "li" => {
            let depth = lists.len().saturating_sub(1);
            let marker = match lists.last_mut() {
                Some(Some(n)) => {
                    let m = format!("{n}. ");
                    *n += 1;
                    m
                }
                _ => "- ".to_string(),
            };
            let out = top(root, stack);
            block_break(out, 1);
            out.push_str(&"  ".repeat(depth));
            out.push_str(&marker);
            return;
        }
        _ if tag.self_closing => return,
        "b" | "strong" => Frame::Style("**"),
        "i" | "em" | "cite" => Frame::Style("*"),
        "u" | "ins" => Frame::Style("__"),
        "del" | "s" | "strike" => Frame::Style("~~"),
        "code" if !pre => Frame::Code,
        "code" => {
            // `<pre><code class="language-rust">`: the fence takes the language.
            let lang = tag
                .attr("class")
                .and_then(|c| c.split_whitespace().find_map(|w| w.strip_prefix("language-")))
                .filter(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || "_+#.-".contains(c)))
                .map(str::to_string);
            if let Some(Open { frame: Frame::Pre { lang: slot @ None }, .. }) = stack.last_mut() {
                *slot = lang;
            }
            return;
        }
        "pre" => Frame::Pre { lang: None },
        "a" => Frame::Link { href: tag.attr("href").map(str::to_string) },
        "blockquote" => Frame::Quote,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Frame::Heading,
        // Every other tag (span, font, sup, sub, …): dropped, its content kept.
        _ => return,
    };
    stack.push(Open { tag: tag.name, frame, out: String::new() });
}

fn close(name: &str, root: &mut String, stack: &mut Vec<Open>, lists: &mut Vec<Option<u32>>, names: &Names) {
    match name {
        "ul" | "ol" => {
            lists.pop();
            block_break(top(root, stack), 1);
            return;
        }
        "p" => {
            block_break(top(root, stack), 2);
            return;
        }
        "div" | "table" | "tr" | "li" | "details" | "summary" | "caption" => {
            block_break(top(root, stack), 1);
            return;
        }
        _ => {}
    }
    // Close up to the matching open element; a stray closing tag is ignored.
    let Some(at) = stack.iter().rposition(|o| o.tag == name) else {
        return;
    };
    while stack.len() > at {
        let o = stack.pop().expect("len > at");
        let rendered = render(o.frame, o.out, names);
        top(root, stack).push_str(&rendered);
    }
}

fn render(frame: Frame, inner: String, names: &Names) -> String {
    match frame {
        Frame::Style(marker) => wrap(marker, &inner),
        Frame::Code => {
            let body = inner.replace('\n', " ");
            if body.trim().is_empty() {
                return body;
            }
            if body.contains('`') {
                format!("`` {body} ``")
            } else {
                format!("`{body}`")
            }
        }
        Frame::Pre { lang } => {
            let body = inner.trim_end_matches('\n').replace("```", "` ` `");
            format!("\n```{}\n{body}\n```\n", lang.unwrap_or_default())
        }
        Frame::Link { href } => link(href.as_deref(), &inner, names),
        Frame::Quote => {
            let body = tidy(&inner);
            let quoted: Vec<String> = body.lines().map(|l| format!("> {l}")).collect();
            format!("\n{}\n", quoted.join("\n"))
        }
        Frame::Heading => format!("\n{}\n", wrap("**", &inner)),
    }
}

/// `marker` around `inner`, with the whitespace at its edges moved outside
/// (a marker needs content right against it) and nothing for empty content.
fn wrap(marker: &str, inner: &str) -> String {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return inner.to_string();
    }
    let lead = &inner[..inner.len() - inner.trim_start().len()];
    let trail = &inner[inner.trim_end().len()..];
    format!("{lead}{marker}{trimmed}{marker}{trail}")
}

fn link(href: Option<&str>, text: &str, names: &Names) -> String {
    let text = text.trim();
    let Some(href) = href.map(str::trim).filter(|h| !h.is_empty()) else {
        return text.to_string();
    };
    // A permalink to a person: `@name`, as Pollis writes a mention.
    if let Some(target) = href.strip_prefix("https://matrix.to/#/") {
        let target = target.split('?').next().unwrap_or(target);
        let target = percent_decode(target);
        if target.starts_with('@') {
            let name = names.people.get(&target).map(String::as_str).unwrap_or(text);
            let name = name.trim().trim_start_matches('@');
            return if name.is_empty() { target } else { format!("@{name}") };
        }
        // A room or event permalink: its text says what it is.
        if !text.is_empty() {
            return text.to_string();
        }
    }
    let safe = href.starts_with("https://") || href.starts_with("http://") || href.starts_with("mailto:");
    if !safe {
        return text.to_string();
    }
    let shown = href.strip_prefix("mailto:").unwrap_or(href);
    if text.is_empty() || unescape(text) == shown || unescape(text) == href {
        return href.to_string();
    }
    format!("{text} ({href})")
}

/// The text without the escapes [`escape`] added, to compare with a URL.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|n| ESCAPED.contains(*n)) {
            continue;
        }
        out.push(c);
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Make sure `out` ends with at least `n` line breaks (none at the very start).
fn block_break(out: &mut String, n: usize) {
    if out.trim().is_empty() {
        return;
    }
    let have = out.len() - out.trim_end_matches('\n').len();
    for _ in have..n {
        out.push('\n');
    }
}

/// Append text: whitespace collapsed (HTML's rule) and formatting characters
/// escaped, except inside code, where it is kept as it is.
fn push_text(out: &mut String, text: &str, pre: bool) {
    if pre {
        out.push_str(text);
        return;
    }
    let mut collapsed = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_whitespace() && c != '\u{a0}' {
            let at_line_start = out.is_empty() && collapsed.is_empty() || out.ends_with('\n') && collapsed.is_empty();
            if !collapsed.ends_with(' ') && !(collapsed.is_empty() && (out.ends_with(' ') || at_line_start)) {
                collapsed.push(' ');
            }
        } else {
            collapsed.push(c);
        }
    }
    out.push_str(&escape(&collapsed));
}

/// The characters Pollis formatting reads.
const ESCAPED: &str = "\\*_~`";

/// Escape formatting characters so text shows as written. URLs and `@names`
/// are left alone (the parser treats them as atoms, where an escape would show),
/// and so is an `_` inside a word (it never opens or closes there).
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (n, word) in text.split(' ').enumerate() {
        if n > 0 {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        let atom = lower.starts_with("http://") || lower.starts_with("https://") || word.starts_with('@');
        if atom {
            out.push_str(word);
            continue;
        }
        let chars: Vec<char> = word.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            let inner_underscore = c == '_'
                && i > 0
                && i + 1 < chars.len()
                && chars[i - 1].is_alphanumeric()
                && chars[i + 1].is_alphanumeric();
            if ESCAPED.contains(c) && !inner_underscore {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// [`escape`] for plain text that may span lines (a body without a formatted
/// version is exactly what its author typed).
pub fn escape_lines(text: &str) -> String {
    text.split('\n').map(escape).collect::<Vec<_>>().join("\n")
}

/// Spaces at line edges trimmed, at most one blank line in a row, no blank
/// lines at either end.
fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank = 0;
    let mut fence = false;
    for line in s.split('\n') {
        // Inside a fence the text is kept exactly, indentation included.
        if fence {
            out.push_str(line);
            out.push('\n');
            fence = line.trim() != "```";
            blank = 0;
            continue;
        }
        let line = line.trim_matches(' ');
        if line.starts_with("```") {
            fence = true;
        }
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_matches('\n').to_string()
}

/// HTML character references: the named ones Matrix clients emit and every
/// numeric one. Anything else is left as it is.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(semi) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..semi];
        let decoded = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32)
                .filter(|c| *c != '\0'),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> String {
        let mut people = BTreeMap::new();
        people.insert("@ash:example.org".to_string(), "Ash".to_string());
        to_markdown(html, &Names { people: &people })
    }

    #[test]
    fn styles_map_to_pollis_markers() {
        assert_eq!(md("<b>bold</b> <em>it</em> <u>under</u> <del>gone</del> <code>x()</code>"), "**bold** *it* __under__ ~~gone~~ `x()`");
        assert_eq!(md("<strong> spaced </strong>end"), " **spaced** end".trim_start());
        assert_eq!(md("<i></i>empty"), "empty");
    }

    #[test]
    fn blocks_become_lines() {
        assert_eq!(md("<p>one</p><p>two</p>"), "one\n\ntwo");
        assert_eq!(md("a<br>b<br/>c"), "a\nb\nc");
        assert_eq!(md("<ul><li>a</li><li>b</li></ul>"), "- a\n- b");
        assert_eq!(md("<ol start=\"3\"><li>a</li><li>b</li></ol>"), "3. a\n4. b");
        assert_eq!(md("<h2>Title</h2>body"), "**Title**\nbody");
        assert_eq!(md("<blockquote>quoted<br>twice</blockquote>after"), "> quoted\n> twice\nafter");
    }

    #[test]
    fn code_blocks_keep_their_text() {
        assert_eq!(
            md("<pre><code class=\"language-rust\">fn main() {\n    let a = *b_c;\n}\n</code></pre>"),
            "```rust\nfn main() {\n    let a = *b_c;\n}\n```"
        );
        assert_eq!(md("<code>a*b</code>"), "`a*b`");
    }

    #[test]
    fn links_mentions_and_unsafe_hrefs() {
        assert_eq!(md("<a href=\"https://matrix.to/#/@ash:example.org\">Ash</a>: hi"), "@Ash: hi");
        assert_eq!(md("<a href=\"https://matrix.to/#/%40bo%3Aexample.org\">Bo</a>"), "@Bo");
        assert_eq!(md("<a href=\"https://pollis.com\">our site</a>"), "our site (https://pollis.com)");
        assert_eq!(md("<a href=\"https://pollis.com/a_b\">https://pollis.com/a_b</a>"), "https://pollis.com/a_b");
        assert_eq!(md("<a href=\"javascript:alert(1)\">click</a>"), "click");
    }

    #[test]
    fn markup_never_survives() {
        assert_eq!(md("<script>alert(1)</script>safe"), "safe");
        assert_eq!(md("<mx-reply><blockquote>old</blockquote></mx-reply>new"), "new");
        assert_eq!(md("<span data-mx-spoiler>secret</span> <font color=red>red</font>"), "secret red");
        assert_eq!(md("<img src=\"mxc://x/y\" alt=\":party:\"> <!-- note --> &lt;b&gt;"), ":party: <b>");
        assert_eq!(md("1 < 2 and <<b>x</b>"), "1 < 2 and <**x**");
    }

    #[test]
    fn literal_formatting_characters_are_escaped() {
        assert_eq!(md("2*3 snake_case _lead ~x `y"), "2\\*3 snake_case \\_lead \\~x \\`y");
        assert_eq!(escape("see https://x.example/_a_ and @_bob_"), "see https://x.example/_a_ and @_bob_");
    }

    #[test]
    fn entities_decode() {
        assert_eq!(decode_entities("&amp;&lt;&#39;&#x1F44D;&bogus;&"), "&<'👍&bogus;&");
    }
}
