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
//!
//! **Trust (#2400).** A self-hosted server's certificate is checked by [`crate::server_trust`]:
//! the one its join link pinned, or any the OS trusts. Its identity key is pinned at first contact
//! (`server.json`), and [`ensure_identity`] has it prove that key over a fresh nonce before this
//! process sends it anything else; an answer under another key, or none, stops every DS request
//! with [`UserError::ServerIdentityChanged`] until the user signs out and joins again. Pollis
//! cloud has neither pin and is never asked.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use base64::Engine as _;
use pollis_api::deployment::{
    encode_identity_nonce, identity_signed_message, Deployment, IdentityKey, IdentityProof, DEPLOYMENT_PATH,
    IDENTITY_NONCE_LEN, IDENTITY_NONCE_PARAM, IDENTITY_PATH,
};
use pollis_api::join_link::{IdentityDigest, InvitePass};
use serde::{Deserialize, Serialize};

use crate::config::{Config, PROD_DS_HOST};
use crate::error::{Error, Result, UserError};
use crate::server_trust::{CertFingerprint, ServerVerifier};
use crate::state::AppState;

/// The choice, in the install's base data dir. Absent means Pollis cloud.
pub const SERVER_FILE: &str = "server.json";

/// The server's last `/v1/deployment` document, in its own data dir.
pub const DEPLOYMENT_CACHE_FILE: &str = "deployment.json";

/// The sign-up pass from the invite link the server was joined with (#2401), in its own data
/// dir, until signing up spends it (#2403).
pub const INVITE_FILE: &str = "invite.json";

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

    fn identity_url(&self, nonce: &[u8; IDENTITY_NONCE_LEN]) -> String {
        format!("{}{IDENTITY_PATH}?{IDENTITY_NONCE_PARAM}={}", self.0, encode_identity_nonce(nonce))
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

/// `server.json`. The pins are optional fields, so a build from before #2400 still reads it.
#[derive(Serialize, Deserialize)]
struct ServerFile {
    v: u32,
    url: ServerUrl,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cert_sha256: Option<CertFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity_key: Option<IdentityKey>,
}

/// What a self-hosted server is held to (#2400).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pins {
    /// The certificate its join link pinned, trusted alongside what the OS trusts.
    pub cert_sha256: Option<CertFingerprint>,
    /// The identity key it proved at first contact; `None` while it has shown none.
    pub identity_key: Option<IdentityKey>,
}

/// Which server this process talks to.
// One per process, so the size of the self-hosted variant costs nothing worth a Box.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveServer {
    /// Pollis cloud: the compiled-in config, untouched.
    Cloud,
    /// A self-hosted server, with its last known deployment document (`None` before the first
    /// successful fetch) and its pins.
    SelfHosted {
        url: ServerUrl,
        deployment: Option<Deployment>,
        pins: Pins,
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
fn read_choice(base: &Path) -> Option<ServerFile> {
    let raw = match std::fs::read(server_file(base)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            crate::diag!("[server] {SERVER_FILE} unreadable, using Pollis cloud: {e}");
            return None;
        }
    };
    match serde_json::from_slice::<ServerFile>(&raw) {
        Ok(file) => Some(file),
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
        Some(file) => {
            let deployment = read_cached_deployment(&server_dir(base, &file.url));
            let pins = Pins { cert_sha256: file.cert_sha256, identity_key: file.identity_key };
            ActiveServer::SelfHosted { url: file.url, deployment, pins }
        }
    }
}

/// Point `config` at `server`. Pollis cloud leaves it exactly as compiled. A self-hosted server
/// replaces the DS address, LiveKit and storage origins with its own, and drops everything that
/// only exists for Pollis cloud: the dev gate key (never sent to a server we do not run), a
/// minimum-version URL override, and the relay overlay.
pub fn apply(config: &mut Config, server: &ActiveServer) {
    let ActiveServer::SelfHosted { url, deployment, .. } = server else {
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
        ActiveServer::SelfHosted { url, pins, .. } => {
            install_trust(pins);
            Some(url.slug())
        }
    };
    crate::db::local::set_server_slug(slug);
    *ACTIVE.write().expect("active-server lock") = Some(server.clone());
    server
}

/// The certificate check this process applies to its self-hosted server (#2400).
static TRUST: RwLock<Option<Arc<ServerVerifier>>> = RwLock::new(None);

/// Make `pins`' certificate check this process's for every first-party connection. Once per
/// process: a later call (an extension re-activating) keeps the first, which is the same server.
fn install_trust(pins: &Pins) {
    let mut trust = TRUST.write().expect("server-trust lock");
    if trust.is_some() {
        return;
    }
    let verifier = ServerVerifier::new(pins.cert_sha256);
    if !pollis_relay::http::set_server_tls(crate::server_trust::client_config(verifier.clone())) {
        crate::diag!("[server] an HTTP client was built before the server's trust was installed");
    }
    #[cfg(feature = "realtime")]
    crate::commands::livekit::transport::install(crate::server_trust::client_config(verifier.clone()));
    *trust = Some(verifier);
}

/// The self-hosted server's certificate check, for connections built outside the shared HTTP
/// client (HTTP/3). `None` on Pollis cloud.
pub(crate) fn tls_verifier() -> Option<Arc<ServerVerifier>> {
    TRUST.read().expect("server-trust lock").clone()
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
        ActiveServer::SelfHosted { url, deployment, .. } => ServerInfo {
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

/// A client for a server not yet this process's (choosing one), held to `verifier`.
fn candidate_client(verifier: Arc<ServerVerifier>, timeout: Duration) -> Result<reqwest::Client> {
    pollis_relay::http::http_client_builder(None)
        .use_preconfigured_tls(crate::server_trust::client_config(verifier))
        .timeout(timeout)
        .connect_timeout(timeout)
        .build()
        .map_err(|e| Error::Other(e.into()))
}

/// True when `e` failed because the server's certificate was refused.
pub(crate) fn is_certificate_refusal(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = Some(e);
    while let Some(err) = cur {
        if let Some(tls) = err.downcast_ref::<rustls::Error>() {
            return matches!(tls, rustls::Error::InvalidCertificate(_));
        }
        // An io::Error's `source()` skips the error it wraps, which is where rustls's sits.
        cur = match err.downcast_ref::<std::io::Error>().and_then(|io| io.get_ref()) {
            Some(inner) => Some(inner as &(dyn std::error::Error + 'static)),
            None => err.source(),
        };
    }
    false
}

/// The user-facing error for a request to `url` that got no answer.
fn unreachable(url: &ServerUrl, e: &reqwest::Error) -> Error {
    crate::diag!(
        "[server] {} unreachable: {}",
        url.as_str(),
        crate::commands::mls::ds_client::error_chain(e)
    );
    if is_certificate_refusal(e) {
        Error::User(UserError::ServerCertificateUntrusted)
    } else {
        Error::User(UserError::ServerUnreachable)
    }
}

/// Fetch `url`'s deployment document with `client`. Nothing answering is
/// [`UserError::ServerUnreachable`] ([`UserError::ServerCertificateUntrusted`] when its
/// certificate was refused); an answer that is not a deployment document is
/// [`UserError::ServerNotPollis`].
async fn fetch_deployment(client: &reqwest::Client, url: &ServerUrl) -> Result<Deployment> {
    let resp = client
        .get(url.deployment_url())
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .map_err(|e| unreachable(url, &e))?;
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

/// Record `doc` and `pins` as `url`'s and make `url` this install's server from the next start.
fn record_choice(base: &Path, url: &ServerUrl, doc: &Deployment, pins: &Pins) -> Result<()> {
    write_cached_deployment(&server_dir(base, url), doc)?;
    write_choice(
        base,
        &ServerFile {
            v: SERVER_FILE_VERSION,
            url: url.clone(),
            cert_sha256: pins.cert_sha256,
            identity_key: pins.identity_key.clone(),
        },
    )
}

fn write_choice(base: &Path, file: &ServerFile) -> Result<()> {
    crate::private_fs::create_dir_all(base).map_err(io)?;
    crate::private_fs::write(&server_file(base), serde_json::to_vec(file)?).map_err(io)?;
    Ok(())
}

fn forget_choice(base: &Path) -> Result<()> {
    remove_if_present(&server_file(base))
}

fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(e)),
    }
}

/// [`INVITE_FILE`].
#[derive(Serialize, Deserialize)]
struct InviteFile {
    v: u32,
    /// [`InvitePass::to_wire`].
    pass: String,
}

fn write_invite(dir: &Path, pass: &InvitePass) -> Result<()> {
    crate::private_fs::create_dir_all(dir).map_err(io)?;
    let file = InviteFile { v: 1, pass: pass.to_wire() };
    crate::private_fs::write(&dir.join(INVITE_FILE), serde_json::to_vec(&file)?).map_err(io)?;
    Ok(())
}

fn read_invite(dir: &Path) -> Option<InvitePass> {
    let raw = std::fs::read(dir.join(INVITE_FILE)).ok()?;
    let file: InviteFile = serde_json::from_slice(&raw).ok()?;
    InvitePass::from_wire(&file.pass).ok()
}

fn forget_invite(dir: &Path) -> Result<()> {
    remove_if_present(&dir.join(INVITE_FILE))
}

/// The sign-up pass the active self-hosted server was joined with, until [`spend_invite`].
pub fn pending_invite() -> Option<InvitePass> {
    if !is_self_hosted() {
        return None;
    }
    read_invite(&crate::db::local::dirs_path())
}

/// Forget the active server's sign-up pass, once signing up has used it (#2403).
pub fn spend_invite() -> Result<()> {
    forget_invite(&crate::db::local::dirs_path())
}

/// What a server answered when asked to prove its identity over a fresh nonce.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IdentityAnswer {
    /// A valid signature over the nonce under this key.
    Proved(IdentityKey),
    /// It holds no identity key (404).
    NoKey,
    /// An answer that proves nothing: not a proof, or a signature that does not verify.
    Invalid,
}

/// Why asking got no answer worth judging.
#[derive(Debug)]
enum AskFailed {
    Transport(reqwest::Error),
    Status(reqwest::StatusCode),
}

/// Ask `url` to sign a fresh random nonce with its identity key, and check the signature.
async fn ask_identity(client: &reqwest::Client, url: &ServerUrl) -> std::result::Result<IdentityAnswer, AskFailed> {
    use rand::RngCore as _;
    let mut nonce = [0u8; IDENTITY_NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let resp = client
        .get(url.identity_url(&nonce))
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .map_err(AskFailed::Transport)?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(IdentityAnswer::NoKey);
    }
    if !status.is_success() {
        return Err(AskFailed::Status(status));
    }
    let body = resp.bytes().await.map_err(AskFailed::Transport)?;
    Ok(verify_proof(&nonce, &body))
}

/// The answer `body` gives for `nonce`.
fn verify_proof(nonce: &[u8; IDENTITY_NONCE_LEN], body: &[u8]) -> IdentityAnswer {
    let Ok(proof) = serde_json::from_slice::<IdentityProof>(body) else {
        return IdentityAnswer::Invalid;
    };
    let Ok(signature) = base64::engine::general_purpose::STANDARD.decode(&proof.signature) else {
        return IdentityAnswer::Invalid;
    };
    if pollis_device_cert::mldsa44_verifies(&proof.key.bytes(), &identity_signed_message(nonce), &signature) {
        IdentityAnswer::Proved(proof.key)
    } else {
        IdentityAnswer::Invalid
    }
}

/// What an answer means for a server pinned to `pinned` (or not yet pinned).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// It proved the pinned key.
    Same,
    /// Not pinned yet, and it proved this key: pin it.
    Pin(IdentityKey),
    /// Not pinned, and it holds no key: nothing to hold it to yet.
    NoIdentity,
    /// Pinned, and it did not prove that key: another server at the address. A hard stop.
    Changed,
    /// Not pinned, and its answer proves nothing: refused, but not remembered.
    Unproven,
}

fn judge(pinned: Option<&IdentityKey>, answer: IdentityAnswer) -> Verdict {
    match (pinned, answer) {
        (Some(pin), IdentityAnswer::Proved(key)) if *pin == key => Verdict::Same,
        (Some(_), _) => Verdict::Changed,
        (None, IdentityAnswer::Proved(key)) => Verdict::Pin(key),
        (None, IdentityAnswer::NoKey) => Verdict::NoIdentity,
        (None, IdentityAnswer::Invalid) => Verdict::Unproven,
    }
}

const IDENTITY_UNCHECKED: u8 = 0;
const IDENTITY_VERIFIED: u8 = 1;
const IDENTITY_CHANGED: u8 = 2;

/// This process's identity check of its self-hosted server: unchecked until the first DS request,
/// then verified or changed for the rest of the process (choosing the server again resets it).
static IDENTITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(IDENTITY_UNCHECKED);

/// One check at a time, so a burst of first requests asks the server once.
static IDENTITY_CHECK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn identity_changed() -> Error {
    Error::User(UserError::ServerIdentityChanged)
}

/// Hold the self-hosted server to the identity pinned at first contact, before this process sends
/// it anything else. Pollis cloud returns at once. Asks the server once per process; a server that
/// does not answer is retried on the next request (its error is returned as is), while a changed
/// identity refuses every request from then on with [`UserError::ServerIdentityChanged`].
pub async fn ensure_identity() -> Result<()> {
    use std::sync::atomic::Ordering;
    match IDENTITY.load(Ordering::Acquire) {
        IDENTITY_VERIFIED => return Ok(()),
        IDENTITY_CHANGED => return Err(identity_changed()),
        _ => {}
    }
    let ActiveServer::SelfHosted { url, pins, .. } = active() else {
        return Ok(());
    };
    let _one_at_a_time = IDENTITY_CHECK.lock().await;
    match IDENTITY.load(Ordering::Acquire) {
        IDENTITY_VERIFIED => return Ok(()),
        IDENTITY_CHANGED => return Err(identity_changed()),
        _ => {}
    }
    let answer = match ask_identity(&pollis_relay::http::http_client(None), &url).await {
        Ok(answer) => answer,
        Err(AskFailed::Transport(e)) => return Err(Error::Network(e)),
        Err(AskFailed::Status(status)) => {
            return Err(Error::Other(anyhow::anyhow!("identity proof answered {}", status.as_u16())));
        }
    };
    match judge(pins.identity_key.as_ref(), answer) {
        Verdict::Same | Verdict::NoIdentity => {}
        Verdict::Pin(key) => {
            pin_identity(&crate::db::local::base_dirs_path(), &url, key);
        }
        Verdict::Changed => {
            crate::diag!("[server] {} no longer proves the identity pinned at first contact; stopping", url.as_str());
            IDENTITY.store(IDENTITY_CHANGED, Ordering::Release);
            return Err(identity_changed());
        }
        Verdict::Unproven => {
            crate::diag!("[server] {} sent an identity proof that does not verify", url.as_str());
            return Err(Error::User(UserError::ServerNotPollis));
        }
    }
    IDENTITY.store(IDENTITY_VERIFIED, Ordering::Release);
    Ok(())
}

/// Pin `key` as `url`'s identity, on disk and in this process. A server first chosen before it
/// had an identity key is held to the first one it proves.
fn pin_identity(base: &Path, url: &ServerUrl, key: IdentityKey) {
    match read_choice(base) {
        Some(mut file) if file.url == *url => {
            file.identity_key = Some(key.clone());
            if let Err(e) = write_choice(base, &file) {
                crate::diag!("[server] identity pin not written: {e}");
            }
        }
        _ => crate::diag!("[server] identity pin skipped: {} is no longer the chosen server", url.as_str()),
    }
    if let Some(ActiveServer::SelfHosted { url: active_url, pins, .. }) = ACTIVE.write().expect("active-server lock").as_mut() {
        if active_url == url {
            pins.identity_key = Some(key);
        }
    }
}

/// Make `raw` this install's server, from the next start. Signed out only. The server must answer
/// with a deployment document first, and prove the identity key it names, so an address that is
/// not a Pollis server is never recorded. `cert_sha256` pins its certificate (from a join link),
/// trusted alongside what the OS trusts. Pollis cloud's own address is the same as [`use_cloud`].
///
/// Choosing the server this process already runs against, with the same certificate pin, applies
/// at once: its identity pin is replaced by what it just proved, which is how a user clears the
/// hard stop of a changed identity (sign out, join again).
pub async fn choose(state: &AppState, raw: &str, cert_sha256: Option<&str>) -> Result<ServerInfo> {
    require_signed_out(state).await?;
    let url = ServerUrl::parse(raw)?;
    if url.is_pollis_cloud() {
        return use_cloud(state).await;
    }
    let cert_sha256 = cert_sha256
        .filter(|s| !s.trim().is_empty())
        .map(CertFingerprint::parse)
        .transpose()?;
    choose_pinned(&url, cert_sha256, None).await
}

/// Join the server a join link names (#2401): [`choose`], held from the first request to the
/// identity the link names (not merely the first one the address shows), with the certificate it
/// pins. An invite's sign-up pass is kept for signing up (#2403); a link without one clears any
/// kept from an earlier link.
pub async fn join(state: &AppState, raw_link: &str) -> Result<ServerInfo> {
    require_signed_out(state).await?;
    let link = crate::join_link::JoinLink::parse(raw_link)?;
    let cert_sha256 = link.secret.cert_sha256.map(CertFingerprint::from_bytes);
    let info = choose_pinned(&link.server, cert_sha256, Some(link.secret.identity)).await?;
    let dir = server_dir(&crate::db::local::base_dirs_path(), &link.server);
    match &link.secret.invite {
        Some(pass) => write_invite(&dir, pass)?,
        None => forget_invite(&dir)?,
    }
    Ok(info)
}

/// Refuse a server whose document does not name the identity a join link was made for. The key
/// it names must still prove itself; this only says it is the right key to ask for.
fn check_link_identity(doc: &Deployment, want: Option<IdentityDigest>) -> Result<()> {
    let Some(want) = want else {
        return Ok(());
    };
    match &doc.identity_key {
        Some(key) if IdentityDigest::of(key) == want => Ok(()),
        _ => Err(Error::User(UserError::JoinLinkServerMismatch)),
    }
}

/// [`choose`] after the address and certificate pin are settled: `identity`, from a join link,
/// is the identity the server must prove.
async fn choose_pinned(
    url: &ServerUrl,
    cert_sha256: Option<CertFingerprint>,
    identity: Option<IdentityDigest>,
) -> Result<ServerInfo> {
    let url = url.clone();
    let client = candidate_client(ServerVerifier::new(cert_sha256), FETCH_TIMEOUT)?;
    let doc = fetch_deployment(&client, &url).await?;
    check_link_identity(&doc, identity)?;
    let identity_key = match &doc.identity_key {
        None => None,
        Some(named) => match ask_identity(&client, &url).await {
            Ok(IdentityAnswer::Proved(key)) if key == *named => Some(key),
            Ok(answer) => {
                crate::diag!("[server] {} names an identity key it does not prove: {answer:?}", url.as_str());
                return Err(Error::User(UserError::ServerNotPollis));
            }
            Err(AskFailed::Transport(e)) => return Err(unreachable(&url, &e)),
            Err(AskFailed::Status(status)) => {
                crate::diag!("[server] {} answered {status} for {IDENTITY_PATH}", url.as_str());
                return Err(Error::User(UserError::ServerUnreachable));
            }
        },
    };
    let pins = Pins { cert_sha256, identity_key };
    record_choice(&crate::db::local::base_dirs_path(), &url, &doc, &pins)?;
    let chosen = ActiveServer::SelfHosted { url: url.clone(), deployment: Some(doc), pins: pins.clone() };
    let same_process_server = {
        let mut active = ACTIVE.write().expect("active-server lock");
        match active.as_mut() {
            Some(ActiveServer::SelfHosted { url: u, pins: p, .. }) if *u == url && p.cert_sha256 == pins.cert_sha256 => {
                p.identity_key = pins.identity_key.clone();
                true
            }
            _ => false,
        }
    };
    if same_process_server {
        IDENTITY.store(IDENTITY_VERIFIED, std::sync::atomic::Ordering::Release);
    }
    Ok(info(&chosen, !same_process_server))
}

/// Make Pollis cloud this install's server again, from the next start. Signed out only. The
/// self-hosted server's data stays in its own directory.
pub async fn use_cloud(state: &AppState) -> Result<ServerInfo> {
    require_signed_out(state).await?;
    forget_choice(&crate::db::local::base_dirs_path())?;
    Ok(info(&ActiveServer::Cloud, is_self_hosted()))
}

/// Refresh the active self-hosted server's cached deployment document, for the next start, once
/// it has proved its identity. A failure keeps the cache. Pollis cloud has nothing to refresh.
pub async fn refresh_deployment_cache() {
    let ActiveServer::SelfHosted { url, deployment, .. } = active() else {
        return;
    };
    if let Err(e) = ensure_identity().await {
        crate::diag!("[server] deployment refresh skipped, identity not confirmed: {e}");
        return;
    }
    match fetch_deployment(&pollis_relay::http::http_client(None), &url).await {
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
        apply(&mut c, &ActiveServer::SelfHosted { url, deployment: Some(acme()), pins: Pins::default() });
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
        apply(&mut c, &ActiveServer::SelfHosted { url, deployment: None, pins: Pins::default() });
        assert_eq!(c.livekit_url, "");
        assert_eq!(c.r2_endpoint, "");
        assert_eq!(c.r2_public_url, "");
    }

    #[test]
    fn a_choice_round_trips_and_forgetting_it_is_cloud_again() {
        let base = tempfile::tempdir().unwrap();
        assert_eq!(load(base.path()), ActiveServer::Cloud);
        let url = ServerUrl::parse("chat.acme.lan").unwrap();
        record_choice(base.path(), &url, &acme(), &Pins::default()).unwrap();
        assert_eq!(
            load(base.path()),
            ActiveServer::SelfHosted { url: url.clone(), deployment: Some(acme()), pins: Pins::default() }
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

    fn key(seed: u8) -> ml_dsa::SigningKey<ml_dsa::MlDsa44> {
        ml_dsa::SigningKey::<ml_dsa::MlDsa44>::from_seed(&[seed; 32].into())
    }

    fn public(key: &ml_dsa::SigningKey<ml_dsa::MlDsa44>) -> IdentityKey {
        use ml_dsa::Keypair as _;
        IdentityKey::from_bytes(key.verifying_key().encode().as_slice()).unwrap()
    }

    /// What a server holding `key` answers for the nonce in `target` (`...?nonce=...`).
    fn proof_body(key: &ml_dsa::SigningKey<ml_dsa::MlDsa44>, target: &str) -> Vec<u8> {
        use ml_dsa::Signer as _;
        let raw = target.split_once("nonce=").map(|(_, n)| n).unwrap_or("");
        let nonce = pollis_api::deployment::decode_identity_nonce(raw).unwrap();
        let signature = key.sign(&identity_signed_message(&nonce));
        serde_json::to_vec(&IdentityProof {
            key: public(key),
            signature: base64::engine::general_purpose::STANDARD.encode(signature.encode().as_slice()),
        })
        .unwrap()
    }

    #[test]
    fn pins_round_trip_and_a_file_from_before_them_still_loads() {
        let base = tempfile::tempdir().unwrap();
        let url = ServerUrl::parse("chat.acme.lan").unwrap();
        let pins = Pins {
            cert_sha256: Some(CertFingerprint::parse(&"ab".repeat(32)).unwrap()),
            identity_key: Some(public(&key(1))),
        };
        record_choice(base.path(), &url, &acme(), &pins).unwrap();
        assert!(matches!(load(base.path()), ActiveServer::SelfHosted { pins: p, .. } if p == pins));
        std::fs::write(base.path().join(SERVER_FILE), br#"{"v":1,"url":"https://chat.acme.lan"}"#).unwrap();
        assert!(matches!(load(base.path()), ActiveServer::SelfHosted { pins: p, .. } if p == Pins::default()));
    }

    #[test]
    fn a_pinned_identity_must_be_proved_again_and_anything_else_is_a_hard_stop() {
        let a = public(&key(1));
        let b = public(&key(2));
        assert_eq!(judge(Some(&a), IdentityAnswer::Proved(a.clone())), Verdict::Same);
        assert_eq!(judge(Some(&a), IdentityAnswer::Proved(b.clone())), Verdict::Changed);
        assert_eq!(judge(Some(&a), IdentityAnswer::NoKey), Verdict::Changed, "dropping the key is a change too");
        assert_eq!(judge(Some(&a), IdentityAnswer::Invalid), Verdict::Changed);
        assert_eq!(judge(None, IdentityAnswer::Proved(b.clone())), Verdict::Pin(b));
        assert_eq!(judge(None, IdentityAnswer::NoKey), Verdict::NoIdentity);
        assert_eq!(judge(None, IdentityAnswer::Invalid), Verdict::Unproven);
    }

    #[test]
    fn a_proof_counts_only_for_the_nonce_asked_and_under_its_own_key() {
        let k = key(1);
        let nonce = [7u8; IDENTITY_NONCE_LEN];
        let target = format!("{IDENTITY_PATH}?nonce={}", encode_identity_nonce(&nonce));
        let body = proof_body(&k, &target);
        assert_eq!(verify_proof(&nonce, &body), IdentityAnswer::Proved(public(&k)));
        assert_eq!(verify_proof(&[8u8; IDENTITY_NONCE_LEN], &body), IdentityAnswer::Invalid, "a replayed proof");
        let mut forged: IdentityProof = serde_json::from_slice(&body).unwrap();
        forged.key = public(&key(2));
        assert_eq!(verify_proof(&nonce, &serde_json::to_vec(&forged).unwrap()), IdentityAnswer::Invalid);
        assert_eq!(verify_proof(&nonce, b"<html>"), IdentityAnswer::Invalid);
    }

    #[test]
    fn a_join_link_holds_the_server_to_the_identity_it_names() {
        let named = Deployment { identity_key: Some(public(&key(1))), ..acme() };
        let link_for = |seed: u8| Some(IdentityDigest::of(&public(&key(seed))));
        assert!(check_link_identity(&named, link_for(1)).is_ok());
        assert!(check_link_identity(&named, None).is_ok(), "choosing by address checks no link");
        for (doc, want, what) in [
            (named.clone(), link_for(2), "another server's key"),
            (acme(), link_for(1), "a server naming no key"),
        ] {
            assert!(
                matches!(check_link_identity(&doc, want), Err(Error::User(UserError::JoinLinkServerMismatch))),
                "{what}"
            );
        }
    }

    #[test]
    fn an_invite_pass_is_kept_privately_until_spent() {
        let dir = tempfile::tempdir().unwrap();
        let pass = InvitePass::from_bytes(&[4; 32]).unwrap();
        assert_eq!(read_invite(dir.path()), None);
        write_invite(dir.path(), &pass).unwrap();
        assert_eq!(read_invite(dir.path()), Some(pass));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join(INVITE_FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "only this user reads the pass");
        }
        forget_invite(dir.path()).unwrap();
        forget_invite(dir.path()).unwrap();
        assert_eq!(read_invite(dir.path()), None);
    }

    #[test]
    fn a_first_identity_is_pinned_only_for_the_chosen_server() {
        let base = tempfile::tempdir().unwrap();
        let url = ServerUrl::parse("chat.acme.lan").unwrap();
        record_choice(base.path(), &url, &acme(), &Pins::default()).unwrap();
        pin_identity(base.path(), &ServerUrl::parse("other.lan").unwrap(), public(&key(2)));
        assert!(matches!(load(base.path()), ActiveServer::SelfHosted { pins, .. } if pins.identity_key.is_none()));
        pin_identity(base.path(), &url, public(&key(1)));
        assert!(matches!(
            load(base.path()),
            ActiveServer::SelfHosted { pins, .. } if pins.identity_key == Some(public(&key(1)))
        ));
    }

    /// Over real TLS: the pinned certificate connects, the identity is proved, and a server that
    /// answers under another key is judged a different server.
    #[tokio::test]
    async fn over_tls_a_wrong_certificate_or_identity_refuses_to_connect() {
        use crate::server_trust::tests::{os_trusting_nothing_local, spawn_https, TestPki};
        let pki = TestPki::new("localhost");
        let held = key(1);
        let mut doc = acme();
        doc.identity_key = Some(public(&held));
        let doc_json = serde_json::to_vec(&doc).unwrap();
        let addr = spawn_https(pki.leaf.clone(), pki.key.clone_key(), move |target| {
            if target.starts_with(IDENTITY_PATH) {
                (200, proof_body(&held, target))
            } else if target == DEPLOYMENT_PATH {
                (200, doc_json.clone())
            } else {
                (404, Vec::new())
            }
        })
        .await;
        let url = ServerUrl(format!("https://localhost:{}", addr.port()));
        let client_for = |pin: CertFingerprint| {
            let verifier = ServerVerifier::with_os(Some(pin), os_trusting_nothing_local());
            pollis_relay::http::http_client_builder(None)
                .use_preconfigured_tls(crate::server_trust::client_config(verifier))
                .build()
                .unwrap()
        };

        let right = client_for(CertFingerprint::of(pki.leaf.as_ref()));
        let fetched = fetch_deployment(&right, &url).await.expect("pinned certificate connects");
        assert_eq!(fetched.identity_key, Some(public(&key(1))));
        let answer = ask_identity(&right, &url).await.expect("answers");
        assert_eq!(judge(Some(&public(&key(1))), answer.clone()), Verdict::Same);
        assert_eq!(judge(Some(&public(&key(2))), answer), Verdict::Changed, "another server's key");

        let wrong = client_for(CertFingerprint::of(TestPki::new("localhost").leaf.as_ref()));
        assert!(matches!(
            fetch_deployment(&wrong, &url).await,
            Err(Error::User(UserError::ServerCertificateUntrusted))
        ));
        assert!(matches!(ask_identity(&wrong, &url).await, Err(AskFailed::Transport(_))));
    }

    #[tokio::test]
    async fn over_tls_a_server_without_an_identity_key_answers_no_key() {
        use crate::server_trust::tests::{os_trusting_nothing_local, spawn_https, TestPki};
        let pki = TestPki::new("localhost");
        let addr = spawn_https(pki.leaf.clone(), pki.key.clone_key(), |_| (404, Vec::new())).await;
        let url = ServerUrl(format!("https://localhost:{}", addr.port()));
        let verifier = ServerVerifier::with_os(Some(CertFingerprint::of(pki.leaf.as_ref())), os_trusting_nothing_local());
        let client = pollis_relay::http::http_client_builder(None)
            .use_preconfigured_tls(crate::server_trust::client_config(verifier))
            .build()
            .unwrap();
        assert_eq!(ask_identity(&client, &url).await.unwrap(), IdentityAnswer::NoKey);
    }

}
