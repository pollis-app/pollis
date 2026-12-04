//! The text of the emails the DS sends, in the app's language (#1724).
//!
//! The copy lives with the apps' catalogues, as the `server` namespace
//! (`frontend/src/i18n/locales/<lng>/server.json`, kept by `scripts/i18n-check.mjs` like every
//! other namespace and loaded by neither app), and is compiled in here. The language comes with
//! the request that sends the email (`lang` on the OTP and email-change bodies) and is used for
//! that email alone: nothing stores or logs it. No `lang` (an older client) or one we do not ship
//! gets English.

use std::collections::HashMap;
use std::sync::OnceLock;

macro_rules! catalogues {
    ($($code:literal),+ $(,)?) => {
        &[$(($code, include_str!(concat!("../../frontend/src/i18n/locales/", $code, "/server.json")))),+]
    };
}

/// Every shipped locale's `server.json`; `en` is the base the others fall back to.
const CATALOGUES: &[(&str, &str)] = catalogues!(
    "am", "ar", "bn", "en", "es", "fa", "fr", "ha", "hi", "ja", "ko", "mr", "pa-Arab", "pa-Guru",
    "ps", "pt", "ru", "sw", "ta", "te", "uk", "ur", "yo", "zh", "zu",
);

const BASE: &str = "en";

/// Which email is being written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailKind {
    /// A sign-in code.
    SignIn,
    /// #2351: the code that proves the address an account is moving TO.
    ChangeNew,
    /// #1161: the code that lets the CURRENT address approve moving the account off it.
    ChangeChallenge,
    /// After the change: tells the address that was left, naming the new one.
    ChangeNotice,
}

impl EmailKind {
    fn key(self) -> &'static str {
        match self {
            EmailKind::SignIn => "signIn",
            EmailKind::ChangeNew => "changeNew",
            EmailKind::ChangeChallenge => "changeChallenge",
            EmailKind::ChangeNotice => "changeNotice",
        }
    }
}

/// One rendered email.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Email {
    pub subject: String,
    pub text: String,
}

fn parsed() -> &'static HashMap<&'static str, serde_json::Value> {
    static PARSED: OnceLock<HashMap<&'static str, serde_json::Value>> = OnceLock::new();
    PARSED.get_or_init(|| {
        CATALOGUES
            .iter()
            .map(|(code, json)| {
                let value = serde_json::from_str(json)
                    .unwrap_or_else(|e| panic!("locales/{code}/server.json is not JSON: {e}"));
                (*code, value)
            })
            .collect()
    })
}

/// The shipped locale for a requested language tag, or `en`.
///
/// Clients send their catalogue code (`fr`, `pa-Arab`); a regional or script variant (`fr-CA`,
/// `zh-Hans-CN`, `pa-Arab-PK`) resolves to the code it narrows, and bare `pa` to Gurmukhi, as the
/// apps' own resolver does. Case and `_` separators are ignored.
pub fn resolve_lang(tag: Option<&str>) -> &'static str {
    let Some(tag) = tag.map(str::trim).filter(|t| !t.is_empty() && t.len() <= 35) else {
        return BASE;
    };
    let tag = tag.replace('_', "-").to_ascii_lowercase();
    let codes = CATALOGUES.iter().map(|(code, _)| *code);
    if let Some(code) = codes.clone().find(|c| c.to_ascii_lowercase() == tag) {
        return code;
    }
    let mut subtags = tag.split('-');
    let primary = subtags.next().unwrap_or_default();
    if primary == "pa" {
        let arabic = subtags.any(|s| s == "arab" || s == "pk");
        return if arabic { "pa-Arab" } else { "pa-Guru" };
    }
    codes.into_iter().find(|c| *c == primary).unwrap_or(BASE)
}

fn lookup(lang: &str, kind: EmailKind, field: &str) -> Option<&'static str> {
    parsed().get(lang)?["email"][kind.key()][field].as_str()
}

fn interpolate(template: &str, params: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (name, value) in params {
        out = out.replace(&format!("{{{{{name}}}}}"), value);
    }
    out
}

/// The email of `kind` in `lang` (see [`resolve_lang`]), with `{{name}}` placeholders filled from
/// `params`. A string a locale lacks falls back to English.
pub fn render(kind: EmailKind, lang: Option<&str>, params: &[(&str, &str)]) -> Email {
    let lang = resolve_lang(lang);
    let pick = |field: &str| {
        let template = lookup(lang, kind, field)
            .or_else(|| lookup(BASE, kind, field))
            .unwrap_or_else(|| panic!("locales/en/server.json lacks email.{}.{field}", kind.key()));
        interpolate(template, params)
    };
    Email {
        subject: pick("subject"),
        text: pick("body"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [EmailKind; 4] = [
        EmailKind::SignIn,
        EmailKind::ChangeNew,
        EmailKind::ChangeChallenge,
        EmailKind::ChangeNotice,
    ];

    /// The English text is exactly what the DS sent before the copy moved to the catalogue.
    #[test]
    fn english_is_unchanged() {
        let sign_in = render(EmailKind::SignIn, None, &[("code", "123456")]);
        assert_eq!(sign_in.subject, "Your Pollis sign-in code");
        assert_eq!(
            sign_in.text,
            "Your verification code is: 123456\n\nThis code expires in 10 minutes."
        );
        let challenge = render(EmailKind::ChangeChallenge, None, &[("code", "654321")]);
        assert_eq!(challenge.subject, "Confirm the email change on your Pollis account");
        assert_eq!(
            challenge.text,
            "Someone asked to change the email address on your Pollis account away \
             from this one.\n\n\
             To approve it, enter this code in Pollis: 654321\n\n\
             It expires in 10 minutes.\n\n\
             If this was not you, do NOT enter the code. Someone has access to one \
             of your devices — revoke that device from Settings on a device you \
             still control, and contact support@pollis.com."
        );
        let new_address = render(EmailKind::ChangeNew, None, &[("code", "246810")]);
        assert_eq!(new_address.subject, "Confirm your new email address for Pollis");
        assert!(new_address.text.contains("246810"), "{}", new_address.text);
        assert_ne!(new_address.subject, sign_in.subject);
        let notice = render(EmailKind::ChangeNotice, None, &[("newEmail", "new@x.com")]);
        assert_eq!(notice.subject, "Your Pollis email address was changed");
        assert_eq!(
            notice.text,
            "The email address on your Pollis account was changed to new@x.com.\n\n\
             If this was you, nothing further is needed.\n\n\
             If it was not, someone has access to one of your devices. Revoke that \
             device from Settings on a device you still control, and contact \
             support@pollis.com."
        );
    }

    /// Every shipped locale parses, carries every email, and fills its placeholder.
    #[test]
    fn every_locale_renders_every_email() {
        for (code, _) in CATALOGUES {
            for kind in KINDS {
                let email = render(kind, Some(code), &[("code", "918273"), ("newEmail", "n@x.com")]);
                assert!(!email.subject.trim().is_empty(), "{code} {kind:?}");
                assert!(!email.text.contains("{{"), "{code} {kind:?}: {}", email.text);
                assert!(lookup(code, kind, "subject").is_some(), "{code} {kind:?} subject");
                assert!(lookup(code, kind, "body").is_some(), "{code} {kind:?} body");
                match kind {
                    EmailKind::ChangeNotice => assert!(email.text.contains("n@x.com"), "{code}"),
                    _ => assert!(email.text.contains("918273"), "{code} {kind:?}"),
                }
                if !matches!(kind, EmailKind::SignIn | EmailKind::ChangeNew) {
                    assert!(email.text.contains("support@pollis.com"), "{code} {kind:?}");
                }
            }
        }
    }

    #[test]
    fn a_translated_email_is_in_its_language() {
        let fr = render(EmailKind::SignIn, Some("fr"), &[("code", "1")]);
        assert_eq!(fr.subject, "Votre code de connexion Pollis");
        let ar = render(EmailKind::SignIn, Some("ar"), &[("code", "1")]);
        assert_ne!(ar.subject, render(EmailKind::SignIn, None, &[]).subject);
    }

    #[test]
    fn language_tags_resolve_to_shipped_locales() {
        for (tag, want) in [
            (None, "en"),
            (Some(""), "en"),
            (Some("  "), "en"),
            (Some("fr"), "fr"),
            (Some("FR"), "fr"),
            (Some("fr-CA"), "fr"),
            (Some("pt_BR"), "pt"),
            (Some("zh-Hans-CN"), "zh"),
            (Some("pa-Arab"), "pa-Arab"),
            (Some("pa-arab-pk"), "pa-Arab"),
            (Some("pa-PK"), "pa-Arab"),
            (Some("pa"), "pa-Guru"),
            (Some("pa-Guru-IN"), "pa-Guru"),
            (Some("de"), "en"),
            (Some("x-klingon"), "en"),
            (Some(&"f".repeat(64)), "en"),
        ] {
            assert_eq!(resolve_lang(tag), want, "{tag:?}");
        }
    }
}
