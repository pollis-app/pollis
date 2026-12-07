//! `GET /v1/deployment` (#2398): a Delivery Service describes itself, so an app needs only
//! the server's address to find everything else.
//!
//! Open (no auth), like `/version`. Pollis cloud serves it too, so a self-hosted server and
//! the cloud reach the app through one code path. The document only grows: a field is
//! added as optional or defaulted, never renamed or removed, and readers ignore fields they
//! do not know (no `deny_unknown_fields`), so an older app reads a newer server and the
//! other way round.
//!
//! ```json
//! { "v": 1, "api_level": 1, "name": "Acme",
//!   "livekit_url": "wss://chat.acme.lan:7881",
//!   "storage_origins": ["https://chat.acme.lan"],
//!   "transparency_url": "https://chat.acme.lan/log" }
//! ```

use std::fmt;

use serde::{Deserialize, Serialize};

/// Where the document is served.
pub const DEPLOYMENT_PATH: &str = "/v1/deployment";

/// The only document format this build writes; a reader accepts any `v` it can parse.
pub const DEPLOYMENT_FORMAT_VERSION: u32 = 1;

/// The API level this build of the Delivery Service speaks. Raised when the DS gains
/// something an app must know about before relying on it (#2402).
pub const DS_API_LEVEL: u32 = 1;

/// Upper bound on [`Deployment::name`], in characters.
pub const NAME_MAX_CHARS: usize = 64;

/// What a Delivery Service tells an app about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    /// Document format, [`DEPLOYMENT_FORMAT_VERSION`].
    pub v: u32,
    /// The API level the server speaks, [`DS_API_LEVEL`] for this build.
    pub api_level: u32,
    /// The server's display name ("Acme"); `None` when the operator set none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<ServerName>,
    /// The LiveKit address apps connect to (`ws://` or `wss://`); `None` when calls are off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub livekit_url: Option<String>,
    /// Every origin a presigned storage URL from this server may point at.
    #[serde(default)]
    pub storage_origins: Vec<Origin>,
    /// Base URL of the server's account-key transparency log; `None` when it names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transparency_url: Option<String>,
}

impl Deployment {
    /// A document naming nothing beyond this build's format and API level.
    pub fn bare() -> Self {
        Self {
            v: DEPLOYMENT_FORMAT_VERSION,
            api_level: DS_API_LEVEL,
            name: None,
            livekit_url: None,
            storage_origins: Vec::new(),
            transparency_url: None,
        }
    }
}

/// A server's display name: trimmed, non-empty, at most [`NAME_MAX_CHARS`] characters, and
/// free of every character a display name refuses ([`crate::profile::is_refused_display_char`]:
/// control, bidi-override and `<`/`>`), since apps show it on the screen that asks whether to
/// trust the server. Holding one means it passed those checks, on either end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServerName(String);

impl ServerName {
    /// The name, or why it is refused.
    pub fn parse(raw: &str) -> Result<Self, InvalidValue> {
        let name = raw.trim();
        if name.is_empty() {
            return Err(InvalidValue("a server name is empty"));
        }
        if name.chars().count() > NAME_MAX_CHARS {
            return Err(InvalidValue("a server name is longer than 64 characters"));
        }
        if name.chars().any(crate::profile::is_refused_display_char) {
            return Err(InvalidValue(
                "a server name contains a character a display name may not",
            ));
        }
        Ok(Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ServerName {
    type Error = InvalidValue;
    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::parse(&raw)
    }
}

impl From<ServerName> for String {
    fn from(name: ServerName) -> String {
        name.0
    }
}

/// A URL origin, `scheme://host[:port]` in lowercase, as [`origin_of`] gives it.
/// Holding one means it is already in that form, on either end.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Origin(String);

impl Origin {
    /// The origin of `url`, or why it has none.
    pub fn of(url: &str) -> Result<Self, InvalidValue> {
        origin_of(url.trim())
            .map(Self)
            .ok_or(InvalidValue("not a URL with a scheme and a host"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Origin {
    type Error = InvalidValue;
    /// Accepts only a value that is already an origin, so a path or query cannot ride along.
    fn try_from(raw: String) -> Result<Self, Self::Error> {
        let origin = Self::of(&raw)?;
        if origin.0 != raw {
            return Err(InvalidValue(
                "not an origin (scheme://host[:port], lowercase)",
            ));
        }
        Ok(origin)
    }
}

impl From<Origin> for String {
    fn from(origin: Origin) -> String {
        origin.0
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a value was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidValue(pub &'static str);

impl fmt::Display for InvalidValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidValue {}

/// `scheme://host[:port]`, lowercased. `None` when either half is missing, which includes
/// a bare path, so a relative URL can never match an origin. The host follows the last `@`,
/// as a URL parser resolves userinfo.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_of_keeps_scheme_host_and_port_only() {
        assert_eq!(
            origin_of("https://X.r2.Example/a/b?c#d").as_deref(),
            Some("https://x.r2.example")
        );
        assert_eq!(
            origin_of("http://10.0.0.5:9000/b").as_deref(),
            Some("http://10.0.0.5:9000")
        );
        assert_eq!(
            origin_of("https://user@evil@good.example/").as_deref(),
            Some("https://good.example")
        );
        assert_eq!(origin_of("/relative/path"), None);
        assert_eq!(origin_of("https://"), None);
        assert_eq!(origin_of("://host"), None);
    }

    #[test]
    fn an_origin_on_the_wire_must_already_be_one() {
        let ok: Origin = serde_json::from_str("\"https://chat.acme.lan:8443\"").unwrap();
        assert_eq!(ok.as_str(), "https://chat.acme.lan:8443");
        for bad in [
            "\"https://chat.acme.lan/path\"",
            "\"HTTPS://chat.acme.lan\"",
            "\"chat.acme.lan\"",
            "\"\"",
        ] {
            assert!(
                serde_json::from_str::<Origin>(bad).is_err(),
                "{bad} must be refused"
            );
        }
    }

    #[test]
    fn a_server_name_is_trimmed_bounded_and_printable() {
        assert_eq!(ServerName::parse("  Acme ").unwrap().as_str(), "Acme");
        assert!(ServerName::parse("   ").is_err());
        assert!(ServerName::parse(&"a".repeat(NAME_MAX_CHARS + 1)).is_err());
        assert!(ServerName::parse("Ac\nme").is_err());
        assert!(
            ServerName::parse("Acme\u{202E}nimda").is_err(),
            "a bidi override can spoof the name"
        );
        assert!(ServerName::parse("<b>Acme</b>").is_err());
        assert_eq!(
            ServerName::parse("Smith & Co").unwrap().as_str(),
            "Smith & Co"
        );
        assert!(serde_json::from_str::<ServerName>("\"\"").is_err());
    }

    #[test]
    fn a_reader_tolerates_missing_and_unknown_fields() {
        let doc: Deployment =
            serde_json::from_str(r#"{"v":1,"api_level":3,"something_new":{"x":1}}"#).unwrap();
        assert_eq!(doc.api_level, 3);
        assert_eq!(doc.name, None);
        assert!(doc.storage_origins.is_empty());
    }

    #[test]
    fn a_bare_document_round_trips_without_empty_optionals() {
        let json = serde_json::to_string(&Deployment::bare()).unwrap();
        assert_eq!(
            json,
            format!(r#"{{"v":1,"api_level":{DS_API_LEVEL},"storage_origins":[]}}"#)
        );
        assert_eq!(
            serde_json::from_str::<Deployment>(&json).unwrap(),
            Deployment::bare()
        );
    }
}
