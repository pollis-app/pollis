//! Channel slugs (#2523): a URL-safe handle for a channel, unique within its
//! group and derived from its name.
//!
//! One definition, shared by the DS (which assigns and stores them), the
//! clients and the Discord importer (#1180), which matches Discord channel
//! names (already slugs) against Pollis channels slug to slug. Links keep using
//! channel ids, so a rename that changes the slug breaks nothing.
//!
//! The shape is also enforced by the database: migration `000067` CHECKs every
//! stored slug against the same rule as [`is_channel_slug`].

/// The longest slug, in bytes (a slug is ASCII, so also in characters).
///
/// Discord's channel-name cap, so every Discord channel name fits unshortened.
/// Group slugs (#917) have no cap to match: they are never stored.
pub const CHANNEL_SLUG_MAX_LEN: usize = 100;

/// The slug of a channel whose name reduces to nothing (all emoji, all
/// punctuation, empty).
pub const CHANNEL_SLUG_FALLBACK: &str = "channel";

/// A channel name's slug, before any uniqueness suffix.
///
/// Lowercase ASCII letters and digits are kept; other letters and digits are
/// transliterated to ASCII (`é` → `e`, `ß` → `ss`, `中文` → `zhong-wen`);
/// combining marks and joiners vanish; every other run of characters (spaces,
/// punctuation, emoji) becomes one `-`. Leading and trailing `-` are trimmed,
/// the result is cut to [`CHANNEL_SLUG_MAX_LEN`], and a name that reduces to
/// nothing becomes [`CHANNEL_SLUG_FALLBACK`].
///
/// Idempotent: a slug derives to itself.
pub fn derive_channel_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(CHANNEL_SLUG_MAX_LEN));
    // A separator seen since the last kept character; written lazily, so
    // leading separators and runs collapse for free.
    let mut pending_hyphen = false;
    let push = |out: &mut String, pending: &mut bool, c: char| {
        if *pending && !out.is_empty() {
            out.push('-');
        }
        *pending = false;
        out.push(c.to_ascii_lowercase());
    };
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            push(&mut out, &mut pending_hyphen, c);
        } else if is_invisible_mark(c) {
            continue;
        } else if !c.is_ascii() && c.is_alphanumeric() {
            match deunicode::deunicode_char(c) {
                Some(t) => {
                    for tc in t.chars() {
                        if tc.is_ascii_alphanumeric() {
                            push(&mut out, &mut pending_hyphen, tc);
                        } else {
                            pending_hyphen = true;
                        }
                    }
                }
                None => pending_hyphen = true,
            }
        } else {
            pending_hyphen = true;
        }
        if out.len() >= CHANNEL_SLUG_MAX_LEN {
            break;
        }
    }
    finish(out, CHANNEL_SLUG_MAX_LEN)
}

/// Whether `s` has a stored slug's shape: 1 to [`CHANNEL_SLUG_MAX_LEN`] bytes
/// of `[a-z0-9-]`, no leading, trailing or doubled `-`. The rule migration
/// `000067` CHECKs.
pub fn is_channel_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= CHANNEL_SLUG_MAX_LEN
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
}

/// `base` with the collision suffix `-n` (n ≥ 2), shortening `base` so the
/// whole stays within [`CHANNEL_SLUG_MAX_LEN`].
pub fn suffixed_channel_slug(base: &str, n: u32) -> String {
    let suffix = format!("-{n}");
    let mut head = finish(base.to_string(), CHANNEL_SLUG_MAX_LEN - suffix.len());
    head.push_str(&suffix);
    head
}

/// The first of `base`, `base-2`, `base-3`, … that `taken` refuses. `base`
/// should come from [`derive_channel_slug`].
///
/// `taken` sees the other channels of the group only: a renamed channel whose
/// name still derives to its own slug keeps it.
pub fn unique_channel_slug(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    let mut n: u32 = 2;
    loop {
        let candidate = suffixed_channel_slug(base, n);
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Cut to `max` bytes, trim `-`, and fall back when nothing is left. `s` is
/// ASCII here, so any byte index is a char boundary.
fn finish(mut s: String, max: usize) -> String {
    s.truncate(max);
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        CHANNEL_SLUG_FALLBACK.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Characters that carry no letter of their own: combining diacritics (so a
/// decomposed `é` reads as `e`, not `e-`), variation selectors and joiners.
fn is_invisible_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE20}'..='\u{FE2F}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{200B}'..='\u{200D}'
        | '\u{2060}'
        | '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slug(s: &str) -> String {
        derive_channel_slug(s)
    }

    #[test]
    fn plain_names() {
        assert_eq!(slug("general"), "general");
        assert_eq!(slug("General"), "general");
        assert_eq!(slug("Voice Chat"), "voice-chat");
        assert_eq!(slug("Off Topic 2"), "off-topic-2");
        assert_eq!(slug("2024"), "2024");
    }

    #[test]
    fn punctuation_runs_become_one_hyphen() {
        assert_eq!(slug("Hello, World!"), "hello-world");
        assert_eq!(slug("a---b"), "a-b");
        assert_eq!(slug("a_b.c/d"), "a-b-c-d");
        assert_eq!(slug("Dan's room"), "dan-s-room");
        assert_eq!(slug("#general"), "general");
        assert_eq!(slug("--general--"), "general");
        assert_eq!(slug("a - b"), "a-b");
        assert_eq!(slug("<script>alert(1)</script>"), "script-alert-1-script");
        assert_eq!(slug("100%"), "100");
    }

    #[test]
    fn whitespace() {
        assert_eq!(slug("  spaced   out  "), "spaced-out");
        assert_eq!(slug("tab\tand\nnewline"), "tab-and-newline");
        assert_eq!(slug("non\u{00A0}breaking"), "non-breaking");
        assert_eq!(slug("ideographic\u{3000}space"), "ideographic-space");
    }

    #[test]
    fn unicode_is_transliterated() {
        assert_eq!(slug("café"), "cafe");
        assert_eq!(slug("Crème Brûlée"), "creme-brulee");
        assert_eq!(slug("Straße"), "strasse");
        assert_eq!(slug("Ærø"), "aero");
        assert_eq!(slug("ÉCOLE"), "ecole");
        assert_eq!(slug("Привет мир"), "privet-mir");
        assert_eq!(slug("Ελληνικά"), "ellenika");
        assert_eq!(slug("中文"), "zhong-wen");
        // Arabic-Indic digits are digits.
        assert_eq!(slug("room ٣"), "room-3");
    }

    #[test]
    fn combining_marks_fold_into_their_letter() {
        // A decomposed "é": e + U+0301.
        assert_eq!(slug("cafe\u{0301}s"), "cafes");
        assert_eq!(slug("cafe\u{0301}"), "cafe");
        assert_eq!(slug("zero\u{200B}width"), "zerowidth");
    }

    #[test]
    fn emoji_are_separators() {
        assert_eq!(slug("🎉 party"), "party");
        assert_eq!(slug("party🎉time"), "party-time");
        assert_eq!(slug("👨‍👩‍👧 family"), "family");
        assert_eq!(slug("❤️ love"), "love");
        assert_eq!(slug("memes 😂😂😂"), "memes");
    }

    #[test]
    fn empty_names_fall_back() {
        assert_eq!(slug(""), CHANNEL_SLUG_FALLBACK);
        assert_eq!(slug("   "), CHANNEL_SLUG_FALLBACK);
        assert_eq!(slug("!!!"), CHANNEL_SLUG_FALLBACK);
        assert_eq!(slug("🎉🎉"), CHANNEL_SLUG_FALLBACK);
        assert_eq!(slug("-"), CHANNEL_SLUG_FALLBACK);
        assert_eq!(slug("\u{0301}"), CHANNEL_SLUG_FALLBACK);
    }

    #[test]
    fn long_names_are_capped() {
        let long = "a".repeat(500);
        assert_eq!(slug(&long).len(), CHANNEL_SLUG_MAX_LEN);
        // A cut landing on a separator leaves no trailing hyphen.
        let name = format!("{} tail", "b".repeat(CHANNEL_SLUG_MAX_LEN));
        let s = slug(&name);
        assert_eq!(s, "b".repeat(CHANNEL_SLUG_MAX_LEN));
        let name = format!("{} {}", "c".repeat(CHANNEL_SLUG_MAX_LEN - 1), "d".repeat(10));
        let s = slug(&name);
        assert_eq!(s, "c".repeat(CHANNEL_SLUG_MAX_LEN - 1));
        assert!(is_channel_slug(&s));
        // Transliteration that expands still stays within the cap.
        let s = slug(&"中".repeat(200));
        assert!(s.len() <= CHANNEL_SLUG_MAX_LEN);
        assert!(is_channel_slug(&s), "{s}");
        // Leading junk does not count against the cap.
        let name = format!("{}{}", "!".repeat(1000), "e".repeat(CHANNEL_SLUG_MAX_LEN));
        assert_eq!(slug(&name), "e".repeat(CHANNEL_SLUG_MAX_LEN));
    }

    #[test]
    fn idempotent() {
        let names = [
            "general",
            "Hello, World!",
            "Crème Brûlée",
            "中文 chat",
            "🎉🎉",
            "",
            "  a  b  ",
            "Привет мир",
            "off-topic-2",
            &"x y ".repeat(80),
            &"中".repeat(200),
        ];
        for name in names {
            let once = slug(name);
            assert!(is_channel_slug(&once), "{name:?} -> {once:?}");
            assert_eq!(slug(&once), once, "{name:?}");
        }
    }

    #[test]
    fn discord_names_derive_to_themselves() {
        for name in ["general", "off-topic", "voice-chat-2", "rules", "a1-b2"] {
            assert_eq!(slug(name), name);
        }
    }

    #[test]
    fn shape_check() {
        assert!(is_channel_slug("general"));
        assert!(is_channel_slug("general-2"));
        assert!(is_channel_slug(&"a".repeat(CHANNEL_SLUG_MAX_LEN)));
        assert!(!is_channel_slug(""));
        assert!(!is_channel_slug("General"));
        assert!(!is_channel_slug("-general"));
        assert!(!is_channel_slug("general-"));
        assert!(!is_channel_slug("gen--eral"));
        assert!(!is_channel_slug("gen eral"));
        assert!(!is_channel_slug("café"));
        assert!(!is_channel_slug(&"a".repeat(CHANNEL_SLUG_MAX_LEN + 1)));
    }

    #[test]
    fn suffixes() {
        assert_eq!(suffixed_channel_slug("general", 2), "general-2");
        assert_eq!(suffixed_channel_slug("general", 10), "general-10");
        let full = "a".repeat(CHANNEL_SLUG_MAX_LEN);
        let s = suffixed_channel_slug(&full, 2);
        assert_eq!(s.len(), CHANNEL_SLUG_MAX_LEN);
        assert!(s.ends_with("-2"));
        // Shortening onto a hyphen does not leave a double one.
        let base = format!("{}-b", "a".repeat(CHANNEL_SLUG_MAX_LEN - 3));
        let s = suffixed_channel_slug(&base, 2);
        assert!(is_channel_slug(&s), "{s}");
    }

    #[test]
    fn unique_picks_first_free() {
        let taken = ["general", "general-2", "general-4"];
        let t = |s: &str| taken.contains(&s);
        assert_eq!(unique_channel_slug("general", t), "general-3");
        assert_eq!(unique_channel_slug("random", t), "random");
        assert_eq!(unique_channel_slug("general-2", t), "general-2-2");
    }
}

/// The wire stays compatible both ways across the slug rollout (#2523).
#[cfg(test)]
mod wire_tests {
    use crate::directory::ChannelWire;
    use crate::groups::{CreatedChannel, UpdatedChannel};
    use crate::StatusOk;

    #[test]
    fn new_client_reads_an_old_ds() {
        let created: CreatedChannel = serde_json::from_str(r#"{"status":"ok"}"#).unwrap();
        assert_eq!(created, CreatedChannel::Ok { slug: None });
        let updated: UpdatedChannel = serde_json::from_str(
            r#"{"status":"ok","id":"c","group_id":"g","name":"n","channel_type":"text"}"#,
        )
        .unwrap();
        assert!(matches!(updated, UpdatedChannel::Ok { slug: None, .. }));
        let wire: ChannelWire = serde_json::from_str(
            r#"{"id":"c","group_id":"g","name":"n","channel_type":"text"}"#,
        )
        .unwrap();
        assert_eq!(wire.slug, None);
    }

    #[test]
    fn old_client_reads_a_new_ds() {
        let created = serde_json::to_string(&CreatedChannel::Ok {
            slug: Some("general".into()),
        })
        .unwrap();
        assert_eq!(created, r#"{"status":"ok","slug":"general"}"#);
        // What a client that predates slugs would decode the create answer as.
        let old: StatusOk = serde_json::from_str(&created).unwrap();
        assert_eq!(old, StatusOk::Ok);
    }
}
