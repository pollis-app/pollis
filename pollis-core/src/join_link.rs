//! Reading a join link (#2401). The secret's format is `pollis_api::join_link`; this checks the
//! rest: which server the link names, and that it names nothing else.
//!
//! Two forms are accepted, both ending in `#<secret>`:
//! - `https://host[:port]/join` (or `http://` on this machine's loopback, for development), as
//!   a browser, a QR code or a paste carries it;
//! - `pollis://join/host[:port]`, the app link an "Open in Pollis" button opens; always HTTPS.
//!
//! The server is the link's origin and nothing else: a link with credentials, a query, or a path
//! other than `/join` is refused rather than trimmed, so what the user was shown is what is
//! joined.

use pollis_api::join_link::{JoinSecret, JOIN_PATH};

/// The app-link prefix, `pollis://join/`, for a host that routes app links.
pub use pollis_api::join_link::APP_LINK_PREFIX;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, UserError};
use crate::server::ServerUrl;

/// A parsed join link: the server it names and what its fragment carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinLink {
    pub server: ServerUrl,
    pub secret: JoinSecret,
}

/// What an app may show about a join link before joining (`parse_join_link`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinLinkInfo {
    /// The server's address, `https://host[:port]`.
    pub url: String,
    /// True when the link carries a sign-up pass (an invite).
    pub invite: bool,
    /// True when the link pins the server's certificate.
    pub cert_pinned: bool,
}

fn invalid() -> Error {
    Error::User(UserError::JoinLinkInvalid)
}

impl JoinLink {
    /// `raw` as a join link, or [`UserError::JoinLinkInvalid`].
    pub fn parse(raw: &str) -> Result<Self> {
        let raw = raw.trim();
        let (base, fragment) = raw.split_once('#').ok_or_else(invalid)?;
        let secret = JoinSecret::decode(fragment).map_err(|_| invalid())?;
        let server = match strip_prefix_ignoring_case(base, APP_LINK_PREFIX) {
            Some(authority) => app_link_server(authority)?,
            None => web_link_server(base)?,
        };
        Ok(Self { server, secret })
    }

    /// What an app may show before joining.
    pub fn info(&self) -> JoinLinkInfo {
        JoinLinkInfo {
            url: self.server.as_str().to_owned(),
            invite: self.secret.invite.is_some(),
            cert_pinned: self.secret.cert_sha256.is_some(),
        }
    }
}

fn strip_prefix_ignoring_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

/// The server in `pollis://join/<authority>`: `host[:port]`, nothing more.
fn app_link_server(authority: &str) -> Result<ServerUrl> {
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority.is_empty() || authority.contains(['/', '?', '@', '\\']) {
        return Err(invalid());
    }
    ServerUrl::parse(&format!("https://{authority}")).map_err(|_| invalid())
}

/// The server in `https://<authority>/join`.
fn web_link_server(base: &str) -> Result<ServerUrl> {
    let url = reqwest::Url::parse(base).map_err(|_| invalid())?;
    let path = url.path();
    let on_join_path = path == JOIN_PATH || path.strip_suffix('/') == Some(JOIN_PATH);
    if !on_join_path || url.query().is_some() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    ServerUrl::parse(&url.origin().ascii_serialization()).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollis_api::join_link::{IdentityDigest, InvitePass};

    fn secret() -> JoinSecret {
        JoinSecret {
            identity: IdentityDigest([7; 32]),
            cert_sha256: Some([9; 32]),
            invite: Some(InvitePass::from_bytes(&[5; 24]).unwrap()),
        }
    }

    #[test]
    fn both_forms_name_the_same_server_and_secret() {
        let s = secret();
        for raw in [
            s.link("https://chat.acme.lan:8443"),
            format!("  https://Chat.Acme.LAN:8443/join/#{}\n", s.encode()),
            s.app_link("https://chat.acme.lan:8443").unwrap(),
            format!("POLLIS://join/chat.acme.lan:8443/#{}", s.encode()),
        ] {
            let link = JoinLink::parse(&raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
            assert_eq!(link.server.as_str(), "https://chat.acme.lan:8443", "{raw}");
            assert_eq!(link.secret, s, "{raw}");
        }
        let info = JoinLink::parse(&s.link("https://chat.acme.lan")).unwrap().info();
        assert_eq!(
            info,
            JoinLinkInfo { url: "https://chat.acme.lan".into(), invite: true, cert_pinned: true }
        );
    }

    #[test]
    fn loopback_http_is_allowed_for_development_and_nothing_else_is() {
        let s = secret().encode();
        assert!(JoinLink::parse(&format!("http://localhost:8080/join#{s}")).is_ok());
        assert!(JoinLink::parse(&format!("http://127.0.0.1:8080/join#{s}")).is_ok());
        assert!(JoinLink::parse(&format!("http://chat.acme.lan/join#{s}")).is_err());
    }

    #[test]
    fn a_link_naming_more_than_its_server_is_refused() {
        let s = secret().encode();
        for raw in [
            String::new(),
            "https://chat.acme.lan/join".to_string(),
            "https://chat.acme.lan/join#".to_string(),
            format!("https://chat.acme.lan/join#{s}x"),
            format!("https://chat.acme.lan/#{s}"),
            format!("https://chat.acme.lan/joinx#{s}"),
            format!("https://chat.acme.lan/join/more#{s}"),
            format!("https://chat.acme.lan/x/join#{s}"),
            format!("https://chat.acme.lan/join?next=evil#{s}"),
            format!("https://user:pw@chat.acme.lan/join#{s}"),
            format!("https://evil.example@chat.acme.lan/join#{s}"),
            format!("ftp://chat.acme.lan/join#{s}"),
            format!("pollis://join/#{s}"),
            format!("pollis://join/chat.acme.lan/join#{s}"),
            format!("pollis://join/evil@chat.acme.lan#{s}"),
            format!("pollis://join/chat.acme.lan?x=1#{s}"),
            format!("pollis://m/chat.acme.lan#{s}"),
            format!("chat.acme.lan/join#{s}"),
        ] {
            assert!(
                matches!(JoinLink::parse(&raw), Err(Error::User(UserError::JoinLinkInvalid))),
                "{raw}"
            );
        }
    }
}
