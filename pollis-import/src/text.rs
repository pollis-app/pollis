//! Pollis message text helpers shared by the readers and the history poster.

/// The characters Pollis's message formatting gives a meaning to.
pub const MARKERS: [char; 5] = ['\\', '*', '_', '~', '`'];

/// `text` with every formatting marker escaped, so it shows as written.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if MARKERS.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_are_escaped_and_nothing_else() {
        assert_eq!(escape("a_b*c~d`e\\f g.pdf"), "a\\_b\\*c\\~d\\`e\\\\f g.pdf");
        assert_eq!(escape("plain"), "plain");
    }
}
