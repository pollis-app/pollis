//! Which server this install talks to (#2399).
//!
//! One server per install. Pollis cloud is the compiled-in default and needs nothing on disk: with
//! no `server.json`, every path, keystore name and config value is exactly what it was before
//! self-hosting existed. Choosing a self-hosted server writes `server.json` in the install's base
//! data dir; from the next start the process reads it first ([`activate`]), moves its data dir to
//! `<base>/servers/<slug>` and its keystore names to their own namespace, and takes LiveKit and the
//! storage origins from the server's `GET /v1/deployment` document (#2398), cached beside its data.
//!
//! Switching server means signing out: [`choose`] and [`use_cloud`] refuse while an account is
//! open, and the change takes effect when the app next starts. Each server's data stays where it
//! is, so switching back finds it again.

use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Duration;

use pollis_api::deployment::{Deployment, DEPLOYMENT_PATH};
use serde::{Deserialize, Serialize};

use crate::config::{Config, PROD_DS_HOST};
use crate::error::{Error, Result, UserError};
use crate::state::AppState;

/// The choice, in the install's base data dir. Absent means Pollis cloud.
pub const SERVER_FILE: &str = "server.json";

/// The server's last `/v1/deployment` document, in its own data dir.
pub const DEPLOYMENT_CACHE_FILE: &str = "deployment.json";

/// How long [`choose`] waits for the server to answer.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// The only `server.json` format this build writes.
const SERVER_FILE_VERSION: u32 = 1;

/// A self-hosted server's address: its origin, `https://host[:port]` in lowercase (or `http://`
/// on this machine's loopback, for development). Holding one means it parsed; it never carries a
/// path, query, or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServerUrl(String);

impl ServerUrl {
    /// `raw` as a server address. A bare host means `https://`. Refuses anything with a path,
    /// query, fragment or credentials, and plain `http://` anywhere but loopback.
    pub fn parse(raw: &str) -> Result<Self> {
        let invalid = || Error::User(UserError::ServerAddressInvalid);
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(invalid());
        }
        let with_scheme = if raw.contains("://") {
            raw.to_owned()
        } else {
            format!("https://{raw}")
        };
        let url = reqwest::Url::parse(&with_scheme).map_err(|_| invalid())?;
        let host = url.host().ok_or_else(invalid)?;
        let loopback = match &host {
            url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
            url::Host::Ipv4(ip) => ip.is_loopback(),
            url::Host::Ipv6(ip) => ip.is_loopback(),
        };
        let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && loopback);
        let bare = url.username().is_empty()
            && url.password().is_none()
            && matches!(url.path(), "" | "/")
            && url.query().is_none()
            && url.fragment().is_none();
        if !scheme_ok || !bare {
            return Err(invalid());
        }
        Ok(Self(url.origin().ascii_serialization()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True when this names Pollis cloud itself, which needs no `server.json`.
    pub fn is_pollis_cloud(&self) -> bool {
        self.0 == format!("https://{PROD_DS_HOST}")
    }

    /// A directory- and keystore-safe name for this server: the origin without `://`, every
    /// character outside `[a-z0-9.-]` turned into `_`. Distinct origins give distinct slugs
    /// (the scheme stays in, so `http://localhost` and `https://localhost` differ).
    pub fn slug(&self) -> String {
        self.0
            .replacen("://", "_", 1)
            .chars()
            .map(|c| match c {
                'a'..='z' | '0'..='9' | '.' | '-' => c,
                _ => '_',
            })
            .collect()
    }

    fn deployment_url(&self) -> String {
        format!("{}{DEPLOYMENT_PATH}", self.0)
    }
}

impl TryFrom<String> for ServerUrl {
    type Error = Error;
    /// Accepts only an address already in [`ServerUrl::parse`]'s canonical form.
    fn try_from(raw: String) -> Result<Self> {
        let url = Self::parse(&raw)?;
        if url.0 != raw {
            return Err(Error::User(UserError::ServerAddressInvalid));
        }
        Ok(url)
    }
}

impl From<ServerUrl> for String {
    fn from(url: ServerUrl) -> String {
        url.0
    }
}

#[derive(Serialize, Deserialize)]
struct ServerFile {
    v: u32,
    url: ServerUrl,
}

/// Which server this process talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveServer {
    /// Pollis cloud: the compiled-in config, untouched.
    Cloud,
    /// A self-hosted server, with its last known deployment document (`None` before the first
    /// successful fetch).
    SelfHosted {
        url: ServerUrl,
        deployment: Option<Deployment>,
    },
}

/// What the apps are told about the server (`get_server`, `choose_server`, `use_pollis_cloud`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// `"cloud"` or `"self_hosted"`.
    pub kind: String,
    /// The self-hosted server's address; `None` for Pollis cloud.
    pub url: Option<String>,
    /// The name the server gives itself, if any.
    pub name: Option<String>,
    /// True when the choice differs from the server this process is running against, so the app
    /// must restart before it applies.
    pub restart_required: bool,
}

/// The server this process activated at startup.
static ACTIVE: RwLock<Option<ActiveServer>> = RwLock::new(None);

fn active() -> ActiveServer {
    ACTIVE.read().expect("active-server lock").clone().unwrap_or(ActiveServer::Cloud)
}

fn server_file(base: &Path) -> PathBuf {
    base.join(SERVER_FILE)
}

fn server_dir(base: &Path, url: &ServerUrl) -> PathBuf {
    base.join(crate::db::local::SERVERS_DIR).join(url.slug())
}

/// The choice recorded in `base`. No file is Pollis cloud; so is a file that does not parse,
/// which is logged and left in place for a later look rather than guessed at.
fn read_choice(base: &Path) -> Option<ServerUrl> {
    let raw = match std::fs::read(server_file(base)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            crate::diag!("[server] {SERVER_FILE} unreadable, using Pollis cloud: {e}");
            return None;
        }
    };
    match serde_json::from_slice::<ServerFile>(&raw) {
        Ok(file) => Some(file.url),
        Err(e) => {
            crate::diag!("[server] {SERVER_FILE} does not parse, using Pollis cloud: {e}");
            None
        }
    }
}

fn io(e: std::io::Error) -> Error {
    Error::Other(e.into())
}

fn read_cached_deployment(dir: &Path) -> Option<Deployment> {
    let raw = std::fs::read(dir.join(DEPLOYMENT_CACHE_FILE)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn write_cached_deployment(dir: &Path, doc: &Deployment) -> Result<()> {
    crate::private_fs::create_dir_all(dir).map_err(io)?;
    crate::private_fs::write(&dir.join(DEPLOYMENT_CACHE_FILE), serde_json::to_vec(doc)?).map_err(io)?;
    Ok(())
}

/// The server recorded under `base`, with its cached deployment document.
fn load(base: &Path) -> ActiveServer {
    match read_choice(base) {
        None => ActiveServer::Cloud,
        Some(url) => {
            let deployment = read_cached_deployment(&server_dir(base, &url));
            ActiveServer::SelfHosted { url, deployment }
        }
    }
}

/// Point `config` at `server`. Pollis cloud leaves it exactly as compiled. A self-hosted server
/// replaces the DS address, LiveKit and storage origins with its own, and drops everything that
/// only exists for Pollis cloud: the dev gate key (never sent to a server we do not run), a
/// minimum-version URL override, and the relay overlay.
pub fn apply(config: &mut Config, server: &ActiveServer) {
    let ActiveServer::SelfHosted { url, deployment } = server else {
        return;
    };
    let origins: Vec<String> = deployment
        .as_ref()
        .map(|d| d.storage_origins.iter().map(|o| o.as_str().to_owned()).collect())
        .unwrap_or_default();
    config.pollis_delivery_url = Some(url.as_str().to_owned());
    config.livekit_url = deployment
        .as_ref()
        .and_then(|d| d.livekit_url.clone())
        .unwrap_or_default();
    config.r2_endpoint = origins.first().cloned().unwrap_or_default();
    config.r2_public_url = origins.get(1).or(origins.first()).cloned().unwrap_or_default();
    config.dev_access_key = None;
    config.client_policy_url = None;
    config.overlay_mode = crate::config::OverlayMode::Off;
    config.overlay_relay_url = None;
    config.overlay_relay_cert = None;
    config.overlay_directory_url = None;
    config.overlay_directory_key = None;
}

/// Read the install's server choice and make it this process's: move the data dir and keystore
/// namespace for a self-hosted server, and point `config` at it. Call once at startup, before
/// anything reads a data path or the keystore.
pub fn activate(config: &mut Config) -> ActiveServer {
    let server = activate_dirs();
    apply(config, &server);
    server
}

/// [`activate`] without a config: for an extension process that reads the app's saved config
/// from the (now moved) data dir.
pub fn activate_dirs() -> ActiveServer {
    let server = load(&crate::db::local::base_dirs_path());
    let slug = match &server {
        ActiveServer::Cloud => None,
        ActiveServer::SelfHosted { url, .. } => Some(url.slug()),
    };
    crate::db::local::set_server_slug(slug);
    *ACTIVE.write().expect("active-server lock") = Some(server.clone());
    server
}

/// True when this process talks to a self-hosted server.
pub fn is_self_hosted() -> bool {
    matches!(active(), ActiveServer::SelfHosted { .. })
}

fn info(server: &ActiveServer, restart_required: bool) -> ServerInfo {
    match server {
        ActiveServer::Cloud => ServerInfo {
            kind: "cloud".into(),
            url: None,
            name: None,
            restart_required,
        },
        ActiveServer::SelfHosted { url, deployment } => ServerInfo {
            kind: "self_hosted".into(),
            url: Some(url.as_str().to_owned()),
            name: deployment
                .as_ref()
                .and_then(|d| d.name.as_ref())
                .map(|n| n.as_str().to_owned()),
            restart_required,
        },
    }
}

/// The server this process runs against.
pub fn current() -> ServerInfo {
    info(&active(), false)
}

/// Fetch `url`'s deployment document. Nothing answering is [`UserError::ServerUnreachable`];
/// an answer that is not a deployment document is [`UserError::ServerNotPollis`].
pub async fn fetch_deployment(url: &ServerUrl, timeout: Duration) -> Result<Deployment> {
    pollis_relay::tls::ensure_crypto_provider();
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout)
        .build()
        .map_err(|e| Error::Other(e.into()))?;
    let resp = client
        .get(url.deployment_url())
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .map_err(|e| {
            crate::diag!(
                "[server] {} unreachable: {}",
                url.as_str(),
                crate::commands::mls::ds_client::error_chain(&e)
            );
            Error::User(UserError::ServerUnreachable)
        })?;
    if !resp.status().is_success() {
        crate::diag!("[server] {} answered {} for {DEPLOYMENT_PATH}", url.as_str(), resp.status());
        return Err(Error::User(UserError::ServerNotPollis));
    }
    let body = resp.bytes().await.map_err(|_| Error::User(UserError::ServerUnreachable))?;
    serde_json::from_slice(&body).map_err(|e| {
        crate::diag!("[server] {} sent no deployment document: {e}", url.as_str());
        Error::User(UserError::ServerNotPollis)
    })
}

/// Signed out means no account is open in this process and none would be restored at the next
/// start (the accounts index names no last active user; signing out clears it).
async fn require_signed_out(state: &AppState) -> Result<()> {
    let restorable = crate::accounts::read_accounts_index()
        .map(|index| index.last_active_user.is_some())
        .unwrap_or(false);
    if restorable || state.local_db.lock().await.is_some() {
        return Err(Error::User(UserError::ServerSwitchSignedIn));
    }
    Ok(())
}

/// Record `doc` as `url`'s and make `url` this install's server from the next start.
fn record_choice(base: &Path, url: &ServerUrl, doc: &Deployment) -> Result<()> {
    write_cached_deployment(&server_dir(base, url), doc)?;
    let file = ServerFile {
        v: SERVER_FILE_VERSION,
        url: url.clone(),
    };
    crate::private_fs::create_dir_all(base).map_err(io)?;
    crate::private_fs::write(&server_file(base), serde_json::to_vec(&file)?).map_err(io)?;
    Ok(())
}

fn forget_choice(base: &Path) -> Result<()> {
    match std::fs::remove_file(server_file(base)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(e)),
    }
}

/// Make `raw` this install's server, from the next start. Signed out only. The server must answer
/// with a deployment document first, so an address that is not a Pollis server is never recorded.
/// Pollis cloud's own address is the same as [`use_cloud`].
pub async fn choose(state: &AppState, raw: &str) -> Result<ServerInfo> {
    require_signed_out(state).await?;
    let url = ServerUrl::parse(raw)?;
    if url.is_pollis_cloud() {
        return use_cloud(state).await;
    }
    let doc = fetch_deployment(&url, FETCH_TIMEOUT).await?;
    record_choice(&crate::db::local::base_dirs_path(), &url, &doc)?;
    let chosen = ActiveServer::SelfHosted {
        url: url.clone(),
        deployment: Some(doc),
    };
    let restart = !matches!(active(), ActiveServer::SelfHosted { url: ref u, .. } if *u == url);
    Ok(info(&chosen, restart))
}

/// Make Pollis cloud this install's server again, from the next start. Signed out only. The
/// self-hosted server's data stays in its own directory.
pub async fn use_cloud(state: &AppState) -> Result<ServerInfo> {
    require_signed_out(state).await?;
    forget_choice(&crate::db::local::base_dirs_path())?;
    Ok(info(&ActiveServer::Cloud, is_self_hosted()))
}

/// Refresh the active self-hosted server's cached deployment document, for the next start. A
/// failure keeps the cache. Pollis cloud has nothing to refresh.
pub async fn refresh_deployment_cache() {
    let ActiveServer::SelfHosted { url, deployment } = active() else {
        return;
    };
    match fetch_deployment(&url, FETCH_TIMEOUT).await {
        Ok(doc) if Some(&doc) != deployment.as_ref() => {
            if let Err(e) = write_cached_deployment(&crate::db::local::dirs_path(), &doc) {
                crate::diag!("[server] deployment cache not written: {e}");
            }
        }
        Ok(_) => {}
        Err(e) => crate::diag!("[server] deployment refresh failed, keeping the cache: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollis_api::deployment::{Origin, ServerName};

    fn acme() -> Deployment {
        Deployment {
            name: Some(ServerName::parse("Acme").unwrap()),
            livekit_url: Some("wss://chat.acme.lan:7881".into()),
            storage_origins: vec![
                Origin::of("https://chat.acme.lan").unwrap(),
                Origin::of("https://media.acme.lan").unwrap(),
            ],
            ..Deployment::bare()
        }
    }

    fn cloud_config() -> Config {
        let mut c = Config::for_test().unwrap();
        c.pollis_delivery_url = Some("https://api.pollis.com".into());
        c.livekit_url = "wss://rtc.pollis.com".into();
        c.r2_endpoint = "https://acct.r2.cloudflarestorage.com".into();
        c.r2_public_url = "https://media.pollis.com".into();
        c.dev_access_key = Some("dev".into());
        c.overlay_mode = crate::config::OverlayMode::Prefer;
        c.overlay_relay_url = Some("relay.pollis.com:443".into());
        c
    }

    #[test]
    fn an_address_parses_to_its_origin() {
        for (raw, want) in [
            ("chat.acme.lan", "https://chat.acme.lan"),
            ("  HTTPS://Chat.Acme.LAN/ ", "https://chat.acme.lan"),
            ("https://chat.acme.lan:8443", "https://chat.acme.lan:8443"),
            ("https://chat.acme.lan:443", "https://chat.acme.lan"),
            ("http://localhost:8788", "http://localhost:8788"),
            ("http://127.0.0.1:8788", "http://127.0.0.1:8788"),
            ("https://10.0.0.5", "https://10.0.0.5"),
        ] {
            assert_eq!(ServerUrl::parse(raw).unwrap().as_str(), want, "{raw}");
        }
    }

    #[test]
    fn an_address_with_more_than_an_origin_is_refused() {
        for raw in [
            "",
            "   ",
            "http://chat.acme.lan",
            "https://chat.acme.lan/pollis",
            "https://chat.acme.lan/?x=1",
            "https://chat.acme.lan/#x",
            "https://user:pw@chat.acme.lan",
            "ftp://chat.acme.lan",
            "https://",
        ] {
            assert!(
                matches!(ServerUrl::parse(raw), Err(Error::User(UserError::ServerAddressInvalid))),
                "{raw:?} must be refused"
            );
        }
    }

    #[test]
    fn a_stored_address_must_already_be_canonical() {
        assert!(serde_json::from_str::<ServerUrl>("\"https://chat.acme.lan\"").is_ok());
        assert!(serde_json::from_str::<ServerUrl>("\"chat.acme.lan\"").is_err());
        assert!(serde_json::from_str::<ServerUrl>("\"https://Chat.acme.lan\"").is_err());
    }

    #[test]
    fn distinct_servers_get_distinct_safe_slugs() {
        let slugs: Vec<String> = [
            "https://chat.acme.lan",
            "https://chat.acme.lan:8443",
            "http://localhost:8788",
            "https://localhost:8788",
            "https://[::1]:8443",
        ]
        .iter()
        .map(|u| ServerUrl::parse(u).unwrap().slug())
        .collect();
        assert_eq!(slugs[0], "https_chat.acme.lan");
        for s in &slugs {
            assert!(s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(c)), "{s}");
            assert!(!s.contains(':') && !s.contains('/'), "{s}");
        }
        let mut unique = slugs.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), slugs.len(), "{slugs:?}");
    }

    #[test]
    fn pollis_cloud_is_recognised() {
        assert!(ServerUrl::parse("api.pollis.com").unwrap().is_pollis_cloud());
        assert!(!ServerUrl::parse("api-dev.pollis.com").unwrap().is_pollis_cloud());
    }

    #[test]
    fn cloud_leaves_the_compiled_config_untouched() {
        let mut c = cloud_config();
        apply(&mut c, &ActiveServer::Cloud);
        let want = cloud_config();
        assert_eq!(c.pollis_delivery_url, want.pollis_delivery_url);
        assert_eq!(c.livekit_url, want.livekit_url);
        assert_eq!(c.r2_endpoint, want.r2_endpoint);
        assert_eq!(c.r2_public_url, want.r2_public_url);
        assert_eq!(c.dev_access_key, want.dev_access_key);
        assert_eq!(c.overlay_relay_url, want.overlay_relay_url);
    }

    #[test]
    fn a_self_hosted_server_replaces_every_cloud_address() {
        let mut c = cloud_config();
        let url = ServerUrl::parse("chat.acme.lan").unwrap();
        apply(&mut c, &ActiveServer::SelfHosted { url, deployment: Some(acme()) });
        assert_eq!(c.pollis_delivery_url.as_deref(), Some("https://chat.acme.lan"));
        assert_eq!(c.livekit_url, "wss://chat.acme.lan:7881");
        assert_eq!(c.r2_endpoint, "https://chat.acme.lan");
        assert_eq!(c.r2_public_url, "https://media.acme.lan");
        assert_eq!(c.dev_access_key, None, "the dev gate key never goes to a server we do not run");
        assert_eq!(c.dev_access_key_for_ds(), None);
        assert_eq!(c.overlay_mode, crate::config::OverlayMode::Off);
        assert_eq!(c.overlay_relay_url, None);
    }

    #[test]
    fn a_self_hosted_server_without_a_document_yet_names_no_cloud_service() {
        let mut c = cloud_config();
        let url = ServerUrl::parse("chat.acme.lan").unwrap();
        apply(&mut c, &ActiveServer::SelfHosted { url, deployment: None });
        assert_eq!(c.livekit_url, "");
        assert_eq!(c.r2_endpoint, "");
        assert_eq!(c.r2_public_url, "");
    }

    #[test]
    fn a_choice_round_trips_and_forgetting_it_is_cloud_again() {
        let base = tempfile::tempdir().unwrap();
        assert_eq!(load(base.path()), ActiveServer::Cloud);
        let url = ServerUrl::parse("chat.acme.lan").unwrap();
        record_choice(base.path(), &url, &acme()).unwrap();
        assert_eq!(
            load(base.path()),
            ActiveServer::SelfHosted { url: url.clone(), deployment: Some(acme()) }
        );
        assert!(base.path().join("servers/https_chat.acme.lan/deployment.json").exists());
        forget_choice(base.path()).unwrap();
        forget_choice(base.path()).unwrap();
        assert_eq!(load(base.path()), ActiveServer::Cloud);
        assert!(
            base.path().join("servers/https_chat.acme.lan").exists(),
            "the server's data stays for a switch back"
        );
    }

    #[test]
    fn an_unreadable_choice_is_cloud() {
        let base = tempfile::tempdir().unwrap();
        std::fs::write(base.path().join(SERVER_FILE), b"{not json").unwrap();
        assert_eq!(load(base.path()), ActiveServer::Cloud);
        std::fs::write(base.path().join(SERVER_FILE), br#"{"v":1,"url":"chat.acme.lan/x"}"#).unwrap();
        assert_eq!(load(base.path()), ActiveServer::Cloud);
    }
}
