//! Account-key transparency: client-side self-audit and peer audit.
//!
//! Client half of the account-key tenant (#330), reusing the auditor's exact verifier
//! ([`verifiable_log_serve::account::verify_account`]) so verdicts cannot diverge.
//!
//! **Pinned trust root.** A served key matching no pin is a hard [`AuditStatus::Alarm`].
//!
//! **Root-signed key set (#754, #1454):** an unverifiable served set is an `Alarm`.
//!
//! **Advisory, never blocking:** `Unavailable` means "couldn't check", not "failed".

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use verifiable_log_serve::release::{
    verify_release_holding_via_trusting, verify_release_via_trusting, Layer, ReleaseRecord,
    ReleaseReport,
};
// The real served type: a local stand-in dropped the rotation `keys` array (#875).
use verifiable_log_serve::{AccountKeyVersion, AccountReport, PublicKeyDoc};

use crate::error::{Error, Result};
use crate::state::AppState;

/// One key this build will accept from the transparency log.
///
/// A set so rotation is not a flag day: ship the successor pinned before the log moves
/// to it. Design: `docs/sth-signing-key-custody.md` §5.
pub struct PinnedKey {
    /// `verifiable_log_serve::key_id_for` of `public_key`, for logs and diagnostics.
    /// Never a trust input — the key bytes are what is compared.
    pub key_id: &'static str,
    /// The ML-DSA-44 public key, lowercase hex (1312 bytes).
    pub public_key: &'static str,
    /// Millis since epoch after which this key is rejected; `None` = the current key.
    pub not_after: Option<u64>,
}

/// The transparency log's pinned ML-DSA-44 public keys (lowercase hex, 1312
/// bytes each). Empty only if a build deliberately ships unpinned.
///
/// A served key matching none of them is a hard ALARM. An empty set only withholds trust
/// ([`check_pin`] gives `Unavailable`, never `Ok` or `Alarm`).
pub const PINNED_LOG_PUBLIC_KEYS: &[PinnedKey] = &[PinnedKey {
    key_id: "6cbd4b2aed5c4bf1",
    public_key: "56ab128f3f10107382802e69d3de8659d0127c711feb9c849f5b213c6f2d0af3b5fe41f581b202b385906fc42e4421747e84939054d160c551536131e41508a82b1f3ff0a07bcc4cee5e2eae8e85155d5c9e0dbc6e7683811649fb9e3b1f18c7ed070dbf61f2a058915b33f8ad3edcd135dd18770053e5ac971b13d17d95e16e98f47a852d600c47cbc0349354af2898803cfec7112660076d20027cb67870e18fb25ee327a36743fa812ccf93ba0769ddbd3d42ab40849ac8c98357b64eaf1ffc242abb12fddef4d8cdfa02448b4d99546b448e589657f898a47c6f30ddd88edd3f4456470e0a151e5fd601750c8b0489d3471897cfa78e0d7a00d938dfe876ef243117c972e041fdb00aa7af30d34184153cfd7b1e3b481dc562bbfc82bc20fe8ac4d9845f41de49fc33b6f94494df7088b06c7cb9ae35db86ac0fd293ca403046cec46ca9b12c755670d3d9b14c300b11ec292cd5e37d9f9e5e5d1729222a33bf1e13440f44dbf1b4d4104c612db4e269760868be5ff99f9ed269625fa4f39e21713a14293285e95f8a8e8cecd9db8e6a70c36340280322eab3490270ac640f706a23e81d79111dead641eaf7b926582ed0b0422f9addc0091d731a4fe1b9079be8bd75df23f5f9bf287beab7f67f763e04f0245bf9c705136d04eb8391fb4b4f12bfba44ae49bb6f32ddb0d539e59cd0159120b2fb1718f57e12a846638dbe0b650bfcd5a6cc74cd315b49136ea4e13d431a7f3a4c38fc783a82ca2b4c44a2f379c8aa9704d4639de3f94466662c97fbbd834db97a90405c382b5039803f4e4ed5c6b57487c8d23ad9e4d319df3466c49ef1e1cef526ddad1db5fa14f3b067b40580e068582dc428e21dbdc3df848e8e00fe1181f8e0d1409ab9a8757aef008b67191f4368f37cbd587ff65acdf07adbb989d09cc3318e346ca71c029557f2c523c204defab472b3dcb09bfbb95d5d1665a360a00faeb09b660f13fdc00f7b53fbfeaa58f87a208ad4551bcbe4307bf4d8451e027f4cc33cd55700016795c3164b1bc90d9dd1737b49d2e9e4b190128d2e62a44a80c1375c616aa2871ae7ad4a914102551380a8f8edb68c2df02bdf52607a7432ea7026f6a1efcdb37ecc11ecf1623ec6979e5d65c2812a997121010cd5fd9a98b9ed34edc17b667bfd37ef2be6dfe67fbdde03fa95bb80d0e1c7336263042ef44c4f9d28f1bf959bdc24c09cf8269378705022ff476fce91dbba6c8ffec00b27572eaa4835b59948d7a625ccc84ff4ac062176f4972f5131a961b17c7ff0010d2f2f3f8c12b7bf05fb9771d64a24fdab058f4bf3a155ade6a496b9a09d43a7673b5d8fb6519e01bf911ca78cc23f95943f63db72883d522fe24d4b7c7a26c7fd43b4f6f7496acf9ea2cab2e3cd6fc274964b576084c820bae79dbaa331d11751ec718660cd8e7847b7bacf31180803f681fb349b96338c98c791f74bc95e0d37b2810632159bc3175fed2e16038d45d35e4628250e8c9fb66c5bb2238f6456901f657e9655d3d5a09ff4952a0b9eb9c614f78c27626a136ef281f7099f68e898628530ef690851c179ef6a02448d498e49b2c362c839832100f4a9bf4abf17d496c71bfb5263da345d952b275f04707b31b9f6575da6dd2be799b90cc615f52ec32b4833a7e619d7f34f91f16edc38bc0a869c7211473f3ab90255446e0b7efbb2b97e8111d43b039ec0469b020f38925aad61e229836c96fad5bf3c3cad8f2c1c8b56cd819e8972d108dbfa8cd518177feaa7f4e0b547584a9a5d39ad4f1e8010cfead998ec18991cb89031a11c03cbd1ee7e0a1436da10ef154db13d4850c687c0a668215c9c8b7b1c",
    not_after: None,
}];

/// A pinned ROOT key — the offline anchor that vouches for signer keys (#754).
///
/// Pinning the root lets a leaked signing seed be revoked by a root-signed statement
/// rather than by a release the leaked key itself attests.
#[derive(Debug, Clone, Copy)]
pub struct PinnedRoot {
    pub key_id: &'static str,
    /// ML-DSA-44 public key, lowercase hex (1312 bytes).
    pub public_key: &'static str,
    /// Millis since epoch after which this root is rejected; `None` = current.
    pub not_after: Option<u64>,
}

/// The pinned offline roots.
///
/// Minted 2026-08-10 (#754); the private half is offline, never in CI or Doppler.
pub const PINNED_LOG_ROOT_KEYS: &[PinnedRoot] = &[PinnedRoot {
    key_id: "511fed0e9f262467",
    public_key: "c415c83da3d9035a0cd86087d7f4850299e45213f4e28d6b979c791165fdeeb4ca8430eb91c8106f65075649455525a902ce1b10a661d7129d6aa7d25d99ab5033fdadf902d89fc9a5d5740f46c2665e33868336e4002cca6d94359eca45d4dd83e0f6509986d3959fe0a0990ab8b5f7dd6c60b4def0c2a3122e03f654332db10c41d1b9e19d88d659add64f9b3485687bd7fab5fe0b01242f9d74d0ebfa8d5436b3180f72cfdf78873ec5d04251ed25f898b37db5c9b71e0bf1bd15c1cf71e84db053462b55c80870f8aec1351196b6c0459fd5e1683d00d1a27f33b21b195bd0e3238d76ea9f613b46556e3b86a6df71e64af8a0a78327fe248f158a902152413b1d6e0e8bfb43b0186d4b34b34dc3e71c6bacc6770e88ac52f5f5989b550025e016091efa3245fedd7b12997288b0b3e1f2b01e0924f2c80044198ad90a6f595a0d06ffe851f33bd4487f293c6a63970c2432c538180700495ba755bdbaf525fce59f6c75fcfbced8e0df1b16e00c185438d437cd4fc6fe8aa1dccc52dc6757958766ecce9064a19ff6f441cb823601cc20a2bf27e0b59499f7e4a5d5c0ed117012ede65982ffc160d20256eb42f5eaa06230a91b999afaa4514b74fb2896d049251d912016c5dae3767f3a08f079ce96ce34dbf7a8bbd677a9008ebcd45f214438788db8dfde3276ff2de38a42217025f3e86da8afe2278357f0fd80ae10c010e1f1bf74acb774f3bfe8d26cefe9004e16d7ee2267ee0358664853c0d5ae71c8f9a0e5376cee3ccb5f0d956f7db7253ce1f035bd446bda49dbf3461aae23ce685a4c7d4dfb9c14429685e55d84dc0f819f0bcb3ee7b02b4901f8c2fb87f3bd10606096716fb9862787717e2e3c3930340ce7d9c2a8bd591297130f55edb6398e6b8243012b22dd8d7ff9937c651bca6cb45373a433b500f9a219d488ac2320742e89128f0799a834e5e01dacf500e2b0998954edc87dfffc3cf85bebe6bca9608a34e4efc4092de97b2ddef75a2669060fe2522ad5ac8157d15e0e983055145f824b4a4705a6a5a6952d6c3b234932505d9274157bed8aa77cfa836e63e79f41a881da33257dec31b5aa85be39746310db532b65639bae569e56fbbf05019bdb8ab1f7ef0cdc6adb3854d73534d78d96dcd6e1d9d357fa9a7ac5d90c5c4680c08e46cf3f9103c3b4aaa2e12115bf9d428e6754ec11430846025a4e03abf3df748e1cb446d518d0bb57584f94bf14dc407cce3321d2545b7d03d35f247149ca842d29796f6de0f0bb61b18143dbe1bac184eefaca43fad62abd7443eeb8d55f6640701e34373b1417c36bb0caee24762efc85f26eb4b369cdf9cb281d825ed924eb83b48d1f00586d0e893d0f87345b31bdb2efca8ae77200accc33f8292ea927af781f3de0f5ad761c1f3adb83d78067a79f78fb816e22877aa6caf565bfa6493de957b89d48c840018dcaa9856880648d55f6b341fe8caf5cb5c611ba6b5d0554c368017cac85bdd06989631ceb9d976bbdce89804584bc9b92678dee148631e1805ae1155798e9d6c2c223f27297fd1ca7510d14f9f4ccd47a032a0ffc02840cf84ee2286c7b5db863b8ca1ea86f08f29798a2be748ecf283ad5e11304c72a6254737b69c278951ae5b0611ac01576edda99fca114e2f5a3b4dc913d07bb7313a8a907b5544e22cfffd35166357a0e0cfafc70d1ef8f9eb22fc96bd3f00a165c0f64d0f01d2f050445570d7d292502ca37004633b401796d2372f1881d64bc86cf9722e4a34e8bd97e36fa129e58cec74fe87d7ef6b568549013d7aacff4086ccce0dfab996dcd613a7b920187f05efae94711972372aebd7a7bcea19e",
    not_after: None,
}];

// Shared with `pollis-verify` so verdicts on a key set cannot diverge (#1454).
pub use verifiable_log_serve::{KeySetOutcome, KeySetTrust};

/// Derive the acceptable signer keys for `context` from a served key-set document.
pub fn signers_from_key_set(
    document: &str,
    roots: &[PinnedRoot],
    context: &[u8],
    now_ms: u64,
) -> KeySetOutcome {
    verifiable_log_serve::pinned::signers_from_key_set(
        document,
        roots.iter().map(|r| (r.public_key, r.not_after)),
        context,
        now_ms,
    )
}

/// Resolve the served `/v1/key-set.json` against [`PINNED_LOG_ROOT_KEYS`] for one
/// tree, on the blocking pool and through the overlay like the verifier itself.
///
/// A failed fetch means compiled pins only, no alarm; an unverifiable set carries one.
async fn fetch_key_set_trust(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
    context: &'static [u8],
) -> std::result::Result<KeySetTrust, String> {
    let proxy = overlay_proxy(overlay);
    let base_owned = base.to_string();
    // The verifier resolves against its mirror of the roots, which a test below
    // holds identical to PINNED_LOG_ROOT_KEYS.
    tokio::task::spawn_blocking(move || {
        verifiable_log_serve::key_set_trust_via(&base_owned, proxy.as_deref(), context)
            .map_err(|e| format!("could not fetch the log's key set: {e}"))
    })
    .await
    .map_err(|e| format!("key-set task failed: {e}"))?
}

/// Detail for an audit whose served key set could not be attributed to the root.
fn key_set_alarm_detail(why: &str) -> String {
    format!(
        "the transparency log serves a key set this build cannot attribute to its pinned \
         root ({why}) — refusing to trust the log until that is explained"
    )
}

/// Default base URL of the published transparency log.
const DEFAULT_TRANSPARENCY_URL: &str = "https://verify.pollis.com";

/// Env var overriding [`DEFAULT_TRANSPARENCY_URL`] (dev/staging hosts).
const TRANSPARENCY_URL_ENV: &str = "POLLIS_TRANSPARENCY_URL";

/// The base URL of the account-key transparency log to verify against.
fn transparency_base_url() -> String {
    option_env!("POLLIS_TRANSPARENCY_URL")
        .map(|s| s.to_string())
        .or_else(|| std::env::var(TRANSPARENCY_URL_ENV).ok())
        .unwrap_or_else(|| DEFAULT_TRANSPARENCY_URL.to_string())
}

/// Verdict of an account-key audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditStatus {
    /// Chain verifies and the published latest entry matches the local key.
    Ok,
    /// Not in the published tree yet (the log publishes daily). Absence alone is NOT an alarm.
    Pending,
    /// A real discrepancy: the published chain disagrees with the local key at
    /// the same-or-higher version (selective targeting), the served key does not
    /// match the pinned key, or chain/proof verification failed.
    Alarm,
    /// Host unreachable or malformed prerequisites: "couldn't check", not "failed".
    Unavailable,
}

/// Why a check came out as it did, for the apps to word in the user's language (#2340).
///
/// Set wherever a renderer shows a reason (an audit alarm, a build mismatch, a build check that
/// could not run); `None` elsewhere. `detail` keeps the English, for the TUI and for apps built
/// before the reason existed. Serialized as `{"kind": "<snake_case>", …params}`; the apps map
/// it in `checkReason.ts` and fall back to `detail` for a kind they do not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckReason {
    /// The log is signed by a key that matches no pin.
    LogKeyUntrusted,
    /// The served key set cannot be attributed to the pinned root.
    LogKeySetUnattributed,
    /// The account-key chain failed verification.
    HistoryInvalid,
    /// The binaries tree failed verification.
    ReleaseLogInvalid,
    /// The log publishes a different key for this user at this device's version.
    SelfDifferentKey { version: i64 },
    /// The log publishes a newer version than this device holds.
    SelfNewerKey { published: i64, local: i64 },
    /// The key pinned for a peer is absent from the published history.
    PeerKeyAbsent,
    /// This build's fingerprint is not published for its release.
    BuildNotAttested { release: String },
    /// No live pin (rotation in flight): nothing to check the log against.
    LogKeyUnpinned,
    /// The log could not be fetched or read.
    LogUnreachable,
    /// The running binary could not be located or hashed.
    BuildUnreadable,
    /// The release predates in-app verification: nothing comparable is published.
    BuildNoFingerprint { release: String },
    /// A mobile app running the code it shipped with, which carries no fingerprint it can
    /// compare itself against (#2480).
    BuildEmbedded,
}

/// Result of [`self_audit_account_key`]: the verified published report plus the
/// derived verdict against this device's own current key.
#[derive(Debug, Clone, Serialize)]
pub struct SelfAuditReport {
    pub status: AuditStatus,
    /// One-line, human-readable explanation of `status` (English; the TUI shows it).
    pub detail: String,
    /// The same, as a code the apps word (#2340).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<CheckReason>,
    /// This user's current key/version as this device sees it (`users` row).
    pub my_identity_version: i64,
    /// This user's current `account_id_pub`, lowercase hex.
    pub my_account_id_pub: String,
    /// The verified key-history report from the log, or `None` when unavailable.
    pub report: Option<AccountReport>,
}

/// Result of [`audit_peer_account_key`]: the verified published report plus the
/// derived verdict against the locally TOFU-pinned key for the peer.
#[derive(Debug, Clone, Serialize)]
pub struct PeerAuditReport {
    pub status: AuditStatus,
    pub detail: String,
    /// See [`SelfAuditReport::reason`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<CheckReason>,
    pub peer_user_id: String,
    /// The TOFU-pinned version we compared against (`None` if no local pin).
    pub pinned_identity_version: Option<i64>,
    /// True when the pinned key is present in the history AND a newer version
    /// has since been published (the peer rotated their key — still `Ok`).
    pub key_rotated: bool,
    /// The verified key-history report from the log, or `None` when unavailable.
    pub report: Option<AccountReport>,
}

/// Verdict of an in-app "verify this build" check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildVerifyStatus {
    /// This build's payload fingerprint is published for its release tag.
    Verified,
    /// Release tag not in the binaries tree yet. Absence alone is NOT an alarm.
    Pending,
    /// Tag in the log but this payload absent, verification failed, or the key is unpinned.
    Mismatch,
    /// Host unreachable or the payload could not be hashed: "couldn't check".
    Unavailable,
}

/// Result of [`verify_own_build`]: the running build's identity, the payload hash
/// this device computed, the verified release report, and the derived verdict.
#[derive(Debug, Clone, Serialize)]
pub struct BuildVerifyReport {
    pub status: BuildVerifyStatus,
    /// One-line, human-readable explanation of `status` (English; the TUI shows it).
    pub detail: String,
    /// See [`SelfAuditReport::reason`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<CheckReason>,
    /// This build's package version (`CARGO_PKG_VERSION`), e.g. `1.1.0`.
    pub version: String,
    /// The source commit baked at build time, if any. Never fabricated.
    pub commit: Option<String>,
    /// The payload hash this device computed for its own binary, lowercase hex.
    pub my_payload_sha256: String,
    /// The verified release report, or `None` when unavailable or unpinned.
    pub report: Option<ReleaseReport>,
}

/// Self-audit: verify OWN account-key history against the published log, then
/// compare the chain's latest published version to this device's current key.
pub async fn self_audit_account_key(
    state: &Arc<AppState>,
    my_user_id: String,
) -> Result<SelfAuditReport> {
    // The log must stay on a separate origin from the DS, or this audit is the DS attesting
    // to itself.
    let (my_pub, my_version) =
        crate::commands::ds_reads::account_key(state, &my_user_id).await?;
    let my_pub_hex = hex::encode(&my_pub);

    let base = transparency_base_url();
    let overlay = state.overlay_handle();
    match fetch_and_verify(overlay.as_deref(), &base, &my_user_id).await {
        Ok((report, served_key, key_set)) => {
            Ok(derive_self_audit(
                &report,
                &served_key,
                PINNED_LOG_PUBLIC_KEYS,
                &key_set,
                &my_pub_hex,
                my_version,
            ))
        }
        Err(detail) => Ok(SelfAuditReport {
            status: AuditStatus::Unavailable,
            detail,
            reason: Some(CheckReason::LogUnreachable),
            my_identity_version: my_version,
            my_account_id_pub: my_pub_hex,
            report: None,
        }),
    }
}

/// Peer audit: verify a peer's account-key history against the published log,
/// then compare it to the key this device TOFU-pinned for that peer.
pub async fn audit_peer_account_key(
    state: &Arc<AppState>,
    peer_user_id: String,
) -> Result<PeerAuditReport> {
    // The TOFU pin for this peer; `None` if never pinned.
    let pinned = load_pinned_key(state, &peer_user_id).await?;
    let pinned_hex = pinned.as_ref().map(|(p, _)| hex::encode(p));
    let pinned_version = pinned.as_ref().map(|(_, v)| *v);

    let base = transparency_base_url();
    let overlay = state.overlay_handle();
    match fetch_and_verify(overlay.as_deref(), &base, &peer_user_id).await {
        Ok((report, served_key, key_set)) => {
            let pin = match (&pinned_hex, pinned_version) {
                (Some(h), Some(v)) => Some((h.as_str(), v)),
                _ => None,
            };
            Ok(derive_peer_audit(
                &report,
                &served_key,
                PINNED_LOG_PUBLIC_KEYS,
                &key_set,
                &peer_user_id,
                pin,
            ))
        }
        Err(detail) => Ok(PeerAuditReport {
            status: AuditStatus::Unavailable,
            detail,
            reason: Some(CheckReason::LogUnreachable),
            peer_user_id,
            pinned_identity_version: pinned_version,
            key_rotated: false,
            report: None,
        }),
    }
}

/// Verify THIS build against the published binaries transparency log: compute
/// the running binary's reproducible payload hash, fetch + verify the release
/// tree for its tag (trusting only the pinned key), and report whether the hash
/// is publicly attested.
pub async fn verify_own_build(state: &Arc<AppState>) -> Result<BuildVerifyReport> {
    let version = env!("CARGO_PKG_VERSION").to_string();
    // Baked by `build.rs`; `None` when this build had no git checkout.
    let commit = option_env!("POLLIS_GIT_COMMIT").map(str::to_string);
    // Leaves are tagged with the git tag (`v1.1.0`); the package version drops the `v`.
    let release_tag = format!("v{version}");

    let my_payload = match hash_off_thread(compute_my_payload).await {
        Ok(payload) => payload,
        Err(detail) => {
            return Ok(unread_verdict(detail, &version, commit.as_deref()));
        }
    };

    let base = transparency_base_url();
    let overlay = state.overlay_handle();
    Ok(
        match fetch_trusted_release(overlay.as_deref(), &base, &release_tag, PINNED_LOG_PUBLIC_KEYS)
            .await
        {
            Ok(report) => derive_build_verify(&report, &my_payload, &version, commit.as_deref()),
            Err(e) => fetch_error_verdict(e, &version, commit.as_deref(), my_payload.sha256()),
        },
    )
}

/// Run a hashing step on the blocking pool; a failed task is a failed hash.
async fn hash_off_thread<T, F>(hash: F) -> std::result::Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> std::result::Result<T, String> + Send + 'static,
{
    tokio::task::spawn_blocking(hash)
        .await
        .unwrap_or_else(|e| Err(format!("hashing this build failed: {e}")))
}

/// A verdict without a release report: the check did not get as far as comparing.
fn verdict_without_report(
    status: BuildVerifyStatus,
    detail: String,
    reason: CheckReason,
    version: &str,
    commit: Option<&str>,
    my_hash: &str,
) -> BuildVerifyReport {
    BuildVerifyReport {
        status,
        detail,
        reason: Some(reason),
        version: version.to_string(),
        commit: commit.map(str::to_string),
        my_payload_sha256: my_hash.to_string(),
        report: None,
    }
}

/// The running build could not be read to hash it.
fn unread_verdict(detail: String, version: &str, commit: Option<&str>) -> BuildVerifyReport {
    verdict_without_report(
        BuildVerifyStatus::Unavailable,
        detail,
        CheckReason::BuildUnreadable,
        version,
        commit,
        "",
    )
}

/// No report from the log: an untrusted log is loud, an unreachable one "couldn't check".
fn fetch_error_verdict(
    err: ReleaseFetchError,
    version: &str,
    commit: Option<&str>,
    my_hash: &str,
) -> BuildVerifyReport {
    let (status, detail, reason) = match err {
        ReleaseFetchError::Untrusted(d, r) => (BuildVerifyStatus::Mismatch, d, r),
        ReleaseFetchError::Unavailable(d, r) => (BuildVerifyStatus::Unavailable, d, r),
    };
    verdict_without_report(status, detail, reason, version, commit, my_hash)
}

/// What a mobile app is running, as its JS knows it (#2480): the app's own version and,
/// when it launched an over-the-air update, that update.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileBuild {
    /// `ios` | `android`: the `platform` the OTA leaves carry.
    pub platform: String,
    /// The store build's native version, shown beside the verdict.
    pub app_version: String,
    /// The update it launched; `None` when it runs the JS it shipped with.
    pub update: Option<RunningUpdate>,
    /// The install channel the native build embedded (`sideload` | `store` | `dev`).
    /// `sideload` on Android means this is the pollis.com APK, which is itself logged
    /// (#2470). Absent from JS older than #2470, which then checks only its update.
    #[serde(default)]
    pub install_channel: Option<String>,
}

/// One launched over-the-air update.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningUpdate {
    /// The update id (a UUID), which names its leaves.
    pub id: String,
    /// Absolute path of the JS bundle expo-updates launched.
    pub bundle_path: String,
}

/// Mobile's "verify this build" (#2480): the running over-the-air JS bundle against the
/// binaries transparency log, with the same pin, key-set and verdict code as
/// [`verify_own_build`]. The bundle's leaf is found by its own hash (falling back to the
/// update id, so a different file under a logged update is a mismatch, not "pending").
pub async fn verify_mobile_build(
    state: &Arc<AppState>,
    build: MobileBuild,
) -> Result<BuildVerifyReport> {
    let version = build.app_version.clone();
    // The pollis.com APK is logged whole (#2470), so it checks the file it was installed
    // from first. Store builds are re-signed by Apple and Google and are not logged.
    if build.platform == "android" && build.install_channel.as_deref() == Some(SIDELOAD_CHANNEL) {
        let apk = verify_sideload_apk(state, &version).await;
        let Some(update) = build.update else {
            return Ok(apk);
        };
        if apk.status != BuildVerifyStatus::Verified {
            return Ok(apk);
        }
        let mut ota = verify_ota_update(state, &build.platform, update, &version).await;
        if ota.status == BuildVerifyStatus::Verified {
            ota.detail = "this APK and the update it runs are both published in the public \
                          binaries transparency log"
                .to_string();
        }
        return Ok(ota);
    }
    let Some(update) = build.update else {
        return Ok(verdict_without_report(
            BuildVerifyStatus::Unavailable,
            "this install runs the code it shipped with, which carries no fingerprint it can \
             compare itself against"
                .to_string(),
            CheckReason::BuildEmbedded,
            &version,
            None,
            "",
        ));
    };
    Ok(verify_ota_update(state, &build.platform, update, &version).await)
}

/// [`verify_mobile_build`]'s check of one running over-the-air update.
async fn verify_ota_update(
    state: &Arc<AppState>,
    platform: &str,
    update: RunningUpdate,
    version: &str,
) -> BuildVerifyReport {
    let path = std::path::PathBuf::from(&update.bundle_path);
    let my_hash = match hash_off_thread(move || sha256_file(&path)).await {
        Ok(hash) => hash,
        Err(detail) => return unread_verdict(detail, version, None),
    };
    let base = transparency_base_url();
    let overlay = state.overlay_handle();
    let platform = platform.to_string();
    let update_id = update.id;
    let update_id_for_pick = update_id.clone();
    let hash_for_pick = my_hash.clone();
    // The picked leaf's source commit, shown once the verdict proves that leaf.
    let picked_commit = Arc::new(std::sync::Mutex::new(None::<String>));
    let commit_slot = Arc::clone(&picked_commit);
    let verify = move |base: &str, proxy: Option<&str>, key_set: &KeySetTrust| {
        verify_release_holding_via_trusting(base, proxy, key_set, |records| {
            let leaf = ota_bundle_leaf(records, &platform, &update_id_for_pick, &hash_for_pick)?;
            if let Ok(mut slot) = commit_slot.lock() {
                *slot = Some(leaf.commit.clone());
            }
            Some(leaf.release_tag.clone())
        })
    };
    let fetched =
        fetch_trusted_release_with(overlay.as_deref(), &base, PINNED_LOG_PUBLIC_KEYS, verify).await;
    let commit = picked_commit.lock().ok().and_then(|c| c.clone());
    match fetched {
        Ok(report) => derive_ota_verify(&report, &my_hash, &update_id, version, commit.as_deref()),
        Err(e) => fetch_error_verdict(e, version, None, &my_hash),
    }
}

/// The install channel the pollis.com APK embeds (`mobile/app.config.js`, #1443).
const SIDELOAD_CHANNEL: &str = "sideload";

/// The Android package the APK installs as.
const ANDROID_PACKAGE: &str = "com.pollis.mobile";

/// The pollis.com APK this app was installed from, against its `mobile-v<version>` release
/// (#2470). Android keeps the installed APK byte-for-byte as `base.apk`, so its hash is the
/// release's `signed` leaf, the same one `sha256sum` of the download gives.
async fn verify_sideload_apk(state: &Arc<AppState>, version: &str) -> BuildVerifyReport {
    let my_hash = match hash_off_thread(|| sha256_file(&installed_apk_path()?)).await {
        Ok(hash) => hash,
        Err(detail) => return unread_verdict(detail, version, None),
    };
    let release_tag = format!("mobile-v{version}");
    let base = transparency_base_url();
    let overlay = state.overlay_handle();
    let hash_for_pick = my_hash.clone();
    let picked_commit = Arc::new(std::sync::Mutex::new(None::<String>));
    let commit_slot = Arc::clone(&picked_commit);
    let tag = release_tag.clone();
    let verify = move |base: &str, proxy: Option<&str>, key_set: &KeySetTrust| {
        verify_release_holding_via_trusting(base, proxy, key_set, |records| {
            if let Some(leaf) = sideload_apk_leaf(records, &tag, &hash_for_pick) {
                if let Ok(mut slot) = commit_slot.lock() {
                    *slot = Some(leaf.commit.clone());
                }
            }
            Some(tag)
        })
    };
    let fetched =
        fetch_trusted_release_with(overlay.as_deref(), &base, PINNED_LOG_PUBLIC_KEYS, verify).await;
    let commit = picked_commit.lock().ok().and_then(|c| c.clone());
    match fetched {
        Ok(report) => derive_apk_verify(&report, &my_hash, version, commit.as_deref()),
        Err(e) => fetch_error_verdict(e, version, None, &my_hash),
    }
}

/// The `signed` APK leaf of `release_tag` hashing to `apk_sha256`, if logged. Pure.
pub fn sideload_apk_leaf<'a>(
    records: &'a [ReleaseRecord],
    release_tag: &str,
    apk_sha256: &str,
) -> Option<&'a ReleaseRecord> {
    records.iter().find(|r| {
        r.release_tag == release_tag
            && r.platform == "android"
            && r.bundle == APK_LEAF
            && r.layer == Layer::Signed
            && r.artifact_sha256.eq_ignore_ascii_case(apk_sha256)
    })
}

/// The `bundle` of the sideload APK's leaves (#2470, `mobile/scripts/apk/lib.ts`).
const APK_LEAF: &str = "apk";

/// Derive the verdict for the sideload APK. Pure; [`derive_build_verify`]'s wording, with
/// the APK compared against its release's `signed` leaves.
pub fn derive_apk_verify(
    report: &ReleaseReport,
    apk_sha256: &str,
    version: &str,
    commit: Option<&str>,
) -> BuildVerifyReport {
    let mut verdict =
        derive_build_verify(report, &MyPayload::Signed(apk_sha256.to_string()), version, None);
    if verdict.status == BuildVerifyStatus::Verified {
        verdict.commit = commit.map(str::to_string);
        verdict.detail = format!(
            "this APK is published in the public binaries transparency log for {}",
            report.release_tag
        );
    }
    verdict
}

/// Where Android installed this app's APK. Read from `/proc/self/maps`: the runtime maps
/// `base.apk` into every app process (its code and resources), and the path names the
/// package, so no Java call is needed.
fn installed_apk_path() -> std::result::Result<std::path::PathBuf, String> {
    if !cfg!(target_os = "android") {
        return Err("only an Android install has an APK to check".to_string());
    }
    let maps = std::fs::read_to_string("/proc/self/maps")
        .map_err(|e| format!("could not read this process's mappings: {e}"))?;
    apk_path_from_maps(&maps, ANDROID_PACKAGE)
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "could not find this app's installed APK".to_string())
}

/// The installed `base.apk` of `package` in a `/proc/<pid>/maps` listing. Pure.
///
/// Android installs to `/data/app/[~~<random>/]<package>-<random>/base.apk`; anything
/// elsewhere (another app's APK, a split) is ignored.
pub fn apk_path_from_maps(maps: &str, package: &str) -> Option<String> {
    let dir = format!("/{package}-");
    maps.lines()
        .filter_map(|line| line.split_whitespace().nth(5))
        .find(|path| path.starts_with("/data/app/") && path.ends_with("/base.apk") && path.contains(&dir))
        .map(str::to_string)
}

/// Why [`fetch_trusted_release`] produced no report.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReleaseFetchError {
    /// The host answered with a key this build cannot trust (pin mismatch, or a key set
    /// the pinned root does not vouch for): a hostile or broken log, never "try later".
    Untrusted(String, CheckReason),
    /// "Couldn't check": unreachable host, unreadable answer, or no live pin.
    Unavailable(String, CheckReason),
}

impl ReleaseFetchError {
    fn detail(self) -> String {
        match self {
            ReleaseFetchError::Untrusted(d, _) | ReleaseFetchError::Unavailable(d, _) => d,
        }
    }
}

/// Fetch and verify one release tag's leaves from the binaries tree at `base`, trusting
/// only `pins` plus the signers the pinned root vouches for (#754, #1454).
///
/// The served key is pinned FIRST: `verify_release` alone trusts whatever key the host
/// serves. Shared by the in-app build check and the updater's log check (#2315), so the two
/// can never disagree about what the log says.
async fn fetch_trusted_release(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
    release_tag: &str,
    pins: &[PinnedKey],
) -> std::result::Result<ReleaseReport, ReleaseFetchError> {
    let tag_owned = release_tag.to_string();
    fetch_trusted_release_with(overlay, base, pins, move |base, proxy, key_set| {
        verify_release_via_trusting(base, &tag_owned, proxy, key_set)
    })
    .await
}

/// [`fetch_trusted_release`] with the verifier call supplied. The pin and key-set checks run
/// first either way, so a release named by its tag (desktop) and one found by the file it
/// holds (mobile, #2480) are trusted on exactly the same terms.
async fn fetch_trusted_release_with<F>(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
    pins: &[PinnedKey],
    verify: F,
) -> std::result::Result<ReleaseReport, ReleaseFetchError>
where
    F: FnOnce(&str, Option<&str>, &KeySetTrust) -> verifiable_log_serve::Result<ReleaseReport>
        + Send
        + 'static,
{
    let unreachable = |d: String| ReleaseFetchError::Unavailable(d, CheckReason::LogUnreachable);
    let key_set = fetch_key_set_trust(overlay, base, verifiable_log_serve::STH_CONTEXT_BINARIES)
        .await
        .map_err(unreachable)?;
    let served = fetch_served_binaries_public_key(overlay, base)
        .await
        .map_err(unreachable)?;
    match check_pin(&served, pins, &key_set.signers) {
        PinCheck::Match => {}
        PinCheck::Mismatch => {
            return Err(ReleaseFetchError::Untrusted(
                pin_mismatch_detail(&served, pins),
                CheckReason::LogKeyUntrusted,
            ));
        }
        PinCheck::RotationPending => {
            return Err(ReleaseFetchError::Unavailable(
                PIN_PENDING_DETAIL.to_string(),
                CheckReason::LogKeyUnpinned,
            ));
        }
    }
    if let Some(why) = &key_set.alarm {
        return Err(ReleaseFetchError::Untrusted(
            key_set_alarm_detail(why),
            CheckReason::LogKeySetUnattributed,
        ));
    }

    // Blocking ureq on the blocking pool; a proxied connect failure is `Unavailable`, never
    // a direct fetch.
    let proxy = overlay_proxy(overlay);
    let base_owned = base.to_string();
    match tokio::task::spawn_blocking(move || verify(&base_owned, proxy.as_deref(), &key_set))
    .await
    {
        Ok(Ok(report)) => Ok(report),
        Ok(Err(e)) => Err(unreachable(format!("verifying the binaries log failed: {e}"))),
        Err(e) => Err(unreachable(format!("release verifier task failed: {e}"))),
    }
}

/// The binaries-log `platform` of the desktop build this code runs in.
pub fn update_log_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

/// Check a downloaded desktop update against the binaries transparency log before it is
/// installed (#2315). `Err` carries a one-line reason and means **do not install**.
///
/// Fail-closed by design: an unreachable log refuses the install exactly like a missing
/// entry. The release pipeline publishes the update manifests only once the release is in
/// the published tree (`desktop-release.yml`, `publish-update-manifests`), so a genuine
/// update is always there to be found. This is the post-quantum gate on updates: the log's
/// heads are ML-DSA-44-signed, while the updater's own signature is Ed25519.
pub async fn verify_update_artifact(
    overlay: Option<&pollis_relay::OverlayHandle>,
    version: &str,
    artifact_sha256: &str,
) -> std::result::Result<(), String> {
    verify_update_artifact_at(
        overlay,
        &transparency_base_url(),
        PINNED_LOG_PUBLIC_KEYS,
        update_log_platform(),
        version,
        artifact_sha256,
    )
    .await
}

/// [`verify_update_artifact`] against an explicit log, pin set and platform (tests run
/// it against a local log signed by a test key).
pub async fn verify_update_artifact_at(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
    pins: &[PinnedKey],
    platform: &str,
    version: &str,
    artifact_sha256: &str,
) -> std::result::Result<(), String> {
    // Leaves carry the release tag (`v1.19.24`); the manifest version has no `v`.
    let release_tag = format!("v{}", version.trim_start_matches('v'));
    let report = fetch_trusted_release(overlay, base, &release_tag, pins)
        .await
        .map_err(|e| {
            format!(
                "the update could not be checked against the transparency log, so it was not \
                 installed: {}",
                e.detail()
            )
        })?;
    derive_update_verdict(&report, platform, artifact_sha256)
}

/// Decide whether a downloaded update is the file the log published for its release.
/// Pure; the pin check happened in [`fetch_trusted_release`].
///
/// The download must equal the `artifact_sha256` of an included, non-`exe` leaf of the
/// same release for this platform: the `signed` installer (Windows), the `payload` package
/// (AppImage, deb, rpm) or the macOS updater bundle (`app`, logged since #2315).
pub fn derive_update_verdict(
    report: &ReleaseReport,
    platform: &str,
    artifact_sha256: &str,
) -> std::result::Result<(), String> {
    if !report.chain_valid {
        return Err(format!(
            "the transparency log failed verification, so the update was not installed: {}",
            first_release_violation(report, "the published binaries tree failed verification")
        ));
    }
    if !report.found {
        return Err(format!(
            "release {} is not in the binaries transparency log, so the update was not installed",
            report.release_tag
        ));
    }
    let logged = report.artifacts.iter().any(|a| {
        a.included
            && a.platform == platform
            && a.layer != Layer::Exe
            && a.release_document().is_none()
            && a.artifact_sha256.eq_ignore_ascii_case(artifact_sha256)
    });
    if logged {
        Ok(())
    } else {
        Err(format!(
            "the downloaded update ({}) is not a file the transparency log lists for release {} \
             on {platform}, so it was not installed",
            short_hex(artifact_sha256),
            report.release_tag
        ))
    }
}

// Network (the only IO; everything below derive_* is pure).

/// The SOCKS5 proxy URL for the blocking `ureq` transparency verifier, or `None`
/// when the overlay is off.
///
/// `socks5://`, not `socks5h://`: ureq rejects the latter but already resolves hostnames
/// proxy-side, so no local DNS lookup leaks.
fn overlay_proxy(overlay: Option<&pollis_relay::OverlayHandle>) -> Option<String> {
    overlay.map(|h| format!("socks5://{}", h.socks_addr()))
}

/// Fetch the served public key and run the shared account verifier for
/// `user_id`. `Err(detail)` maps to [`AuditStatus::Unavailable`].
async fn fetch_and_verify(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
    user_id: &str,
) -> std::result::Result<(AccountReport, String, KeySetTrust), String> {
    // Root-then-signers (#754, #1454), resolved once for the pin check and the verifier.
    let key_set =
        fetch_key_set_trust(overlay, base, verifiable_log_serve::STH_CONTEXT_ACCOUNT_KEYS).await?;

    // Fetched separately: the shared verifier uses the served key but does not surface it.
    let served_key = fetch_served_public_key(overlay, base)
        .await
        .map_err(|e| format!("could not fetch the log's public key: {e}"))?;

    // Blocking ureq on the blocking pool. A proxied connect failure is `Unavailable`, never
    // a silent direct fetch that would leak the IP the overlay hides.
    let proxy = overlay_proxy(overlay);
    let base_owned = base.to_string();
    let user_owned = user_id.to_string();
    let trust_owned = key_set.clone();
    let report = tokio::task::spawn_blocking(move || {
        verifiable_log_serve::account::verify_account_via_trusting(
            &base_owned,
            &user_owned,
            proxy.as_deref(),
            &trust_owned,
        )
    })
    .await
    .map_err(|e| format!("account verifier task failed: {e}"))?
    .map_err(|e| format!("verifying the account-key log failed: {e}"))?;

    Ok((report, served_key, key_set))
}

/// Fetch `/v1/account-keys/public_key.json` and return its key (lowercase hex).
async fn fetch_served_public_key(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
) -> Result<String> {
    let url = format!(
        "{}/v1/account-keys/public_key.json",
        base.trim_end_matches('/')
    );
    let client = crate::net::overlay::http_client(overlay);
    let doc: PublicKeyDoc = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(active_served_key(&doc))
}

/// The key a served [`PublicKeyDoc`] says is signing **right now**, lowercase hex
/// — the single value [`check_pin`] compares against this build's pin.
///
/// The pin is checked against the active signer only, not the served overlap set: a hostile
/// host could list the genuine pinned key as retired and sign with its own.
fn active_served_key(doc: &PublicKeyDoc) -> String {
    doc.public_key.to_lowercase()
}

/// Fetch `/v1/binaries/public_key.json` and return its active key (lowercase hex).
async fn fetch_served_binaries_public_key(
    overlay: Option<&pollis_relay::OverlayHandle>,
    base: &str,
) -> std::result::Result<String, String> {
    let url = format!("{}/v1/binaries/public_key.json", base.trim_end_matches('/'));
    let client = crate::net::overlay::http_client(overlay);
    let doc: PublicKeyDoc = client
        .get(&url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("could not fetch the binaries log's public key: {e}"))?
        .json()
        .await
        .map_err(|e| format!("could not parse the binaries log's public key: {e}"))?;
    Ok(active_served_key(&doc))
}

/// This build's own hash, paired with the leaf layer it is comparable against.
///
/// The `payload` leaf hashes what an installed process has no preimage for; the `exe` leaf
/// is the executable's own sha256. Comparing across layers libels a genuine build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MyPayload {
    /// Compare against `payload` leaves (Linux AppImage: `$APPIMAGE` is the hashed file).
    Payload(String),
    /// Compare against `exe` leaves: the sha256 of the executable this process
    /// is running, which `scripts/attest-binaries.sh` logs per bundle.
    Exe(String),
    /// Compare against `signed` leaves' shipped-file hash: the sideload APK, which
    /// Android keeps byte-for-byte as the installed `base.apk` (#2470).
    Signed(String),
}

impl MyPayload {
    /// The hex digest, for display in the report either way.
    fn sha256(&self) -> &str {
        match self {
            MyPayload::Payload(h) | MyPayload::Exe(h) | MyPayload::Signed(h) => h,
        }
    }

    /// The leaf layer this hash is meaningful against.
    fn layer(&self) -> Layer {
        match self {
            MyPayload::Payload(_) => Layer::Payload,
            MyPayload::Exe(_) => Layer::Exe,
            MyPayload::Signed(_) => Layer::Signed,
        }
    }
}

/// Compute this build's hash with the SAME method `scripts/attest-binaries.sh`
/// logs, and say which layer it is to be compared against.
fn compute_my_payload() -> std::result::Result<MyPayload, String> {
    #[cfg(target_os = "linux")]
    {
        if let Some(appimage) = std::env::var_os("APPIMAGE") {
            return Ok(MyPayload::Payload(sha256_file(std::path::Path::new(
                &appimage,
            ))?));
        }
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("could not locate the running executable: {e}"))?;
    Ok(MyPayload::Exe(sha256_file(&exe)?))
}

/// Stream a file through SHA-256, returning the lowercase-hex digest.
fn sha256_file(path: &std::path::Path) -> std::result::Result<String, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("could not open {} for hashing: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .map_err(|e| format!("could not read {} for hashing: {e}", path.display()))?;
    Ok(hex::encode(hasher.finalize()))
}

/// Read the TOFU-pinned `(account_id_pub, identity_version)` for a peer from the
/// local `contact_verification` table (same store the safety module owns).
async fn load_pinned_key(
    state: &Arc<AppState>,
    peer_user_id: &str,
) -> Result<Option<(Vec<u8>, i64)>> {
    let guard = state.local_db.lock().await;
    let db = guard
        .as_ref()
        .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
    let pin = db
        .conn()
        .query_row(
            "SELECT account_id_pub, identity_version FROM contact_verification \
             WHERE peer_user_id = ?1",
            rusqlite::params![peer_user_id],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?)),
        )
        .ok();
    Ok(pin)
}

// Pure status derivation (unit-tested without HTTP/DB).

/// Derive the self-audit verdict from a verified report, the served public key,
/// and this device's own current key/version. Pure — no IO.
pub fn derive_self_audit(
    report: &AccountReport,
    served_public_key: &str,
    log_pin: &[PinnedKey],
    key_set: &KeySetTrust,
    my_account_id_pub: &str,
    my_identity_version: i64,
) -> SelfAuditReport {
    let mk = |status, detail: String, reason: Option<CheckReason>| SelfAuditReport {
        status,
        detail,
        reason,
        my_identity_version,
        my_account_id_pub: my_account_id_pub.to_string(),
        report: Some(report.clone()),
    };

    // Pin first: an unpinned key invalidates every signature check below.
    match check_pin(served_public_key, log_pin, &key_set.signers) {
        PinCheck::Match => {}
        PinCheck::Mismatch => {
            return mk(
                AuditStatus::Alarm,
                pin_mismatch_detail(served_public_key, log_pin),
                Some(CheckReason::LogKeyUntrusted),
            );
        }
        PinCheck::RotationPending => {
            return mk(
                AuditStatus::Unavailable,
                PIN_PENDING_DETAIL.to_string(),
                Some(CheckReason::LogKeyUnpinned),
            );
        }
    }
    // A served key set we cannot attribute to the root: never a silent accept.
    if let Some(why) = &key_set.alarm {
        return mk(
            AuditStatus::Alarm,
            key_set_alarm_detail(why),
            Some(CheckReason::LogKeySetUnattributed),
        );
    }

    // A head/proof we can't verify is worth nothing — alarm.
    if !report.chain_valid {
        return mk(
            AuditStatus::Alarm,
            first_violation_detail(report, "the published account-key chain failed verification"),
            Some(CheckReason::HistoryInvalid),
        );
    }

    let Some(latest) = latest_version(report) else {
        return mk(
            AuditStatus::Pending,
            "your key history is not in the published log yet — the log publishes daily, so a \
             recent signup is invisible until the next publish"
                .to_string(),
            None,
        );
    };

    match (latest.identity_version as i64).cmp(&my_identity_version) {
        // Not published yet: the daily publish hasn't run.
        std::cmp::Ordering::Less => mk(
            AuditStatus::Pending,
            format!(
                "your current key version {my_identity_version} is not in the published log yet \
                 (newest published is version {}) — the log publishes daily",
                latest.identity_version
            ),
            None,
        ),
        // Same version: it must be the same key, or the server published a
        // different key for us at our version — selective targeting.
        std::cmp::Ordering::Equal => {
            if latest.account_id_pub.eq_ignore_ascii_case(my_account_id_pub) {
                mk(
                    AuditStatus::Ok,
                    format!(
                        "your account key is correctly published at version {my_identity_version}"
                    ),
                    None,
                )
            } else {
                mk(
                    AuditStatus::Alarm,
                    format!(
                        "the log publishes a DIFFERENT key for you at version \
                         {my_identity_version} than this device holds — possible selective \
                         targeting"
                    ),
                    Some(CheckReason::SelfDifferentKey { version: my_identity_version }),
                )
            }
        }
        // The log shows a rotation this device never performed.
        std::cmp::Ordering::Greater => mk(
            AuditStatus::Alarm,
            format!(
                "the log publishes a newer key version ({}) than this device holds \
                 ({my_identity_version}) — possible unauthorized key rotation",
                latest.identity_version
            ),
            Some(CheckReason::SelfNewerKey {
                published: latest.identity_version as i64,
                local: my_identity_version,
            }),
        ),
    }
}

/// Derive the peer-audit verdict from a verified report, the served public key,
/// the peer id, and the locally pinned `(account_id_pub_hex, version)` (if any).
/// Pure — no IO.
pub fn derive_peer_audit(
    report: &AccountReport,
    served_public_key: &str,
    log_pin: &[PinnedKey],
    key_set: &KeySetTrust,
    peer_user_id: &str,
    pinned: Option<(&str, i64)>,
) -> PeerAuditReport {
    let mk = |status, detail: String, reason: Option<CheckReason>, key_rotated| PeerAuditReport {
        status,
        detail,
        reason,
        peer_user_id: peer_user_id.to_string(),
        pinned_identity_version: pinned.map(|(_, v)| v),
        key_rotated,
        report: Some(report.clone()),
    };

    match check_pin(served_public_key, log_pin, &key_set.signers) {
        PinCheck::Match => {}
        PinCheck::Mismatch => {
            return mk(
                AuditStatus::Alarm,
                pin_mismatch_detail(served_public_key, log_pin),
                Some(CheckReason::LogKeyUntrusted),
                false,
            );
        }
        PinCheck::RotationPending => {
            return mk(
                AuditStatus::Unavailable,
                PIN_PENDING_DETAIL.to_string(),
                Some(CheckReason::LogKeyUnpinned),
                false,
            );
        }
    }
    if let Some(why) = &key_set.alarm {
        return mk(
            AuditStatus::Alarm,
            key_set_alarm_detail(why),
            Some(CheckReason::LogKeySetUnattributed),
            false,
        );
    }
    if !report.chain_valid {
        return mk(
            AuditStatus::Alarm,
            first_violation_detail(report, "the published account-key chain failed verification"),
            Some(CheckReason::HistoryInvalid),
            false,
        );
    }

    // No TOFU pin yet — there is nothing to audit the published history against.
    let Some((pinned_pub, pinned_version)) = pinned else {
        return mk(
            AuditStatus::Pending,
            "you have not pinned this peer's key yet, so there is nothing to audit against"
                .to_string(),
            None,
            false,
        );
    };

    // No published history for this peer (never signed up, or not yet published).
    if !report.found || report.keys.is_empty() {
        return mk(
            AuditStatus::Pending,
            "this peer has no published key history yet — the log publishes daily".to_string(),
            None,
            false,
        );
    }

    // The pinned key MUST appear in the verifying published history. Absent → the
    // server showed us a key it never published: alarm.
    let pinned_present = report
        .keys
        .iter()
        .any(|k| k.account_id_pub.eq_ignore_ascii_case(pinned_pub));
    if !pinned_present {
        return mk(
            AuditStatus::Alarm,
            "the key you pinned for this peer is ABSENT from the published log — the server \
             showed you a key it never published"
                .to_string(),
            Some(CheckReason::PeerKeyAbsent),
            false,
        );
    }

    // Present: a rotation to a newer version is still Ok.
    let latest = latest_version(report);
    let key_rotated = latest.is_some_and(|l| (l.identity_version as i64) > pinned_version);
    let detail = if key_rotated {
        format!(
            "the key you pinned is in the published history; the peer has since rotated to a \
             newer version ({})",
            latest.map(|l| l.identity_version).unwrap_or_default()
        )
    } else {
        "the key you pinned for this peer is correctly published".to_string()
    };
    mk(AuditStatus::Ok, detail, None, key_rotated)
}

/// Derive the build-verify verdict. Pure; the pin check happened in [`verify_own_build`].
pub fn derive_build_verify(
    report: &ReleaseReport,
    my_payload: &MyPayload,
    version: &str,
    commit: Option<&str>,
) -> BuildVerifyReport {
    let mk = |status, detail: String, reason: Option<CheckReason>| BuildVerifyReport {
        status,
        detail,
        reason,
        version: version.to_string(),
        commit: commit.map(str::to_string),
        my_payload_sha256: my_payload.sha256().to_string(),
        report: Some(report.clone()),
    };

    // A head/proof/invariant we can't verify is worth nothing — loud.
    if !report.chain_valid {
        return mk(
            BuildVerifyStatus::Mismatch,
            first_release_violation(report, "the published binaries tree failed verification"),
            Some(CheckReason::ReleaseLogInvalid),
        );
    }

    // Tree verifies, but this release tag has no artifacts published yet.
    if !report.found {
        return mk(
            BuildVerifyStatus::Pending,
            format!(
                "release {} is not published in the binaries transparency log yet — the log \
                 republishes after each release",
                report.release_tag
            ),
            None,
        );
    }

    // Only leaves of our layer count. Not filtered by platform/arch: a mislabelled leaf must
    // never become a false tamper alarm.
    let want = my_payload.layer();
    let comparable: Vec<&str> = report
        .artifacts
        .iter()
        .filter(|a| a.layer == want)
        .map(|a| match want {
            Layer::Exe | Layer::Signed => a.artifact_sha256.as_str(),
            Layer::Payload => a.payload_sha256.as_str(),
        })
        .collect();

    // Pre-`exe` tags (<= v1.5.2) have nothing to compare: "couldn't check", not tampering.
    if comparable.is_empty() {
        return mk(
            BuildVerifyStatus::Unavailable,
            format!(
                "{} is published and its tree verifies, but it carries no fingerprint this \
                 install can compare itself against (releases before in-app verification \
                 shipped logged only the installer payload, which an installed app has no \
                 preimage for). Verify this build independently instead.",
                report.release_tag
            ),
            Some(CheckReason::BuildNoFingerprint { release: report.release_tag.clone() }),
        );
    }

    let my_payload_sha256 = my_payload.sha256();
    let published = comparable
        .iter()
        .any(|h| h.eq_ignore_ascii_case(my_payload_sha256));
    if published {
        mk(
            BuildVerifyStatus::Verified,
            format!(
                "this build's payload fingerprint is published in the public binaries \
                 transparency log for {}",
                report.release_tag
            ),
            None,
        )
    } else {
        mk(
            BuildVerifyStatus::Mismatch,
            format!(
                "this build's payload fingerprint is NOT in the published binaries log for {} — \
                 the running binary is not one Pollis publicly attested",
                report.release_tag
            ),
            Some(CheckReason::BuildNotAttested { release: report.release_tag.clone() }),
        )
    }
}

/// The leaf `bundle` of an OTA update's launch bundle (`mobile/scripts/ota/lib.ts`).
const OTA_BUNDLE_LEAF: &str = "ota-bundle";

/// The `ota-bundle` leaf that names the release this device's launch bundle is checked in
/// (#2480). Pure.
///
/// The newest leaf for `platform` hashing to `bundle_sha256` first (a republish re-logs the
/// same bytes under a new group); else the newest named for `update_id`, so the verdict
/// compares against what that update published. `None` when neither is logged.
pub fn ota_bundle_leaf<'a>(
    records: &'a [ReleaseRecord],
    platform: &str,
    update_id: &str,
    bundle_sha256: &str,
) -> Option<&'a ReleaseRecord> {
    let bundles = || {
        records
            .iter()
            .rev()
            .filter(|r| r.bundle == OTA_BUNDLE_LEAF && r.platform == platform)
    };
    let name = format!("pollis-ota-{update_id}-{platform}.bundle.hbc");
    bundles()
        .find(|r| r.artifact_sha256.eq_ignore_ascii_case(bundle_sha256))
        .or_else(|| bundles().find(|r| r.artifact_name == name))
}

/// Derive the verdict for an OTA bundle. Pure; the pin check happened in
/// [`verify_mobile_build`]. The release-level verdict is [`derive_build_verify`]'s, so mobile
/// and desktop word a verified, tampered or unverifiable log identically. `commit` is the
/// picked leaf's, shown only once the verdict proves this bundle is in its release.
pub fn derive_ota_verify(
    report: &ReleaseReport,
    bundle_sha256: &str,
    update_id: &str,
    version: &str,
    commit: Option<&str>,
) -> BuildVerifyReport {
    let mut verdict = derive_build_verify(
        report,
        &MyPayload::Payload(bundle_sha256.to_string()),
        version,
        None,
    );
    if verdict.status == BuildVerifyStatus::Verified {
        verdict.commit = commit.map(str::to_string);
    }
    // The tree verifies but holds nothing for this update: the log republishes shortly after
    // an update goes live, so absence alone is pending, never an alarm.
    if report.chain_valid && !report.found {
        verdict.detail = format!(
            "update {update_id} is not published in the binaries transparency log yet — the log \
             republishes after each update"
        );
    }
    verdict
}

/// Outcome of comparing the served log key against the build's pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinCheck {
    /// Served key equals the pin — proceed.
    Match,
    /// Served key differs from the pin — hostile host, hard alarm.
    Mismatch,
    /// No live pin (rotation in flight): "couldn't check", never "failed".
    RotationPending,
}

/// Compare the served key against the build's pinned set (case-insensitive hex),
/// ignoring any pin whose overlap window closed before `now_ms`.
///
/// Expiry is enforced client-side; an empty or expired set withholds trust.
#[cfg(test)]
fn check_pin_at(served: &str, pins: &[PinnedKey], now_ms: u64) -> PinCheck {
    check_pin_trusting_at(served, pins, &[], now_ms)
}

/// [`check_pin_at`], also accepting root-authorised `key_set_signers` (#754, #1454).
fn check_pin_trusting_at(
    served: &str,
    pins: &[PinnedKey],
    key_set_signers: &[String],
    now_ms: u64,
) -> PinCheck {
    if key_set_signers.iter().any(|k| served.eq_ignore_ascii_case(k)) {
        return PinCheck::Match;
    }
    let mut any_live = !key_set_signers.is_empty();
    for p in pins {
        if p.not_after.is_some_and(|exp| now_ms > exp) {
            continue;
        }
        any_live = true;
        if served.eq_ignore_ascii_case(p.public_key) {
            return PinCheck::Match;
        }
    }
    if any_live {
        PinCheck::Mismatch
    } else {
        PinCheck::RotationPending
    }
}

/// [`check_pin_trusting_at`] against the current wall clock.
fn check_pin(served: &str, pins: &[PinnedKey], key_set_signers: &[String]) -> PinCheck {
    check_pin_trusting_at(served, pins, key_set_signers, now_ms())
}

/// Wall-clock millis for pin expiry; a skewed clock never produces a false alarm.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Detail shown when this build carries no live log pin.
const PIN_PENDING_DETAIL: &str =
    "this build pins no transparency-log key, so the published tree cannot be checked against \
     anything — treating it as unverified rather than trusted";

/// The chain's latest published key version (highest `identity_version`).
fn latest_version(report: &AccountReport) -> Option<&AccountKeyVersion> {
    report.keys.iter().max_by_key(|k| k.identity_version)
}

/// The first verifier-reported violation, or a fallback if (somehow) empty.
fn first_violation_detail(report: &AccountReport, fallback: &str) -> String {
    report
        .violations
        .first()
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

/// The first verifier-reported release violation, or a fallback.
fn first_release_violation(report: &ReleaseReport, fallback: &str) -> String {
    report
        .violations
        .first()
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

fn pin_mismatch_detail(served: &str, pins: &[PinnedKey]) -> String {
    let pinned = if pins.is_empty() {
        "(none)".to_string()
    } else {
        pins.iter()
            .map(|p| short_hex(p.public_key))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "the log served public key {} but this build pins {} — refusing to trust the served tree",
        short_hex(served),
        pinned
    )
}

/// Abbreviate a long hex string for human-readable detail messages.
fn short_hex(s: &str) -> String {
    if s.len() <= 12 {
        s.to_string()
    } else {
        format!("{}\u{2026}{}", &s[..6], &s[s.len() - 4..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in pin, so the derivation logic is tested apart from the shipped constant.
    const LOG_PIN: &str = "10900000000000000000000000000000000000000000000000000000000000ff";
    /// A build pinning exactly the key the fixtures serve.
    const PIN_SET: &[PinnedKey] = &[PinnedKey {
        key_id: "0000000000000000",
        public_key: LOG_PIN,
        not_after: None,
    }];
    /// A build shipping no pin at all — can only withhold trust, never alarm.
    const NO_PINS: &[PinnedKey] = &[];

    const KEY_A: &str = "aa00000000000000000000000000000000000000000000000000000000000000";
    const KEY_B: &str = "bb00000000000000000000000000000000000000000000000000000000000000";
    const KEY_Z: &str = "zz_not_in_history_000000000000000000000000000000000000000000000";

    fn version(v: u64, seq: i64, key: &str) -> AccountKeyVersion {
        AccountKeyVersion {
            identity_version: v,
            seq,
            account_id_pub: key.to_string(),
            included: true,
        }
    }

    fn report(keys: Vec<AccountKeyVersion>, chain_valid: bool) -> AccountReport {
        AccountReport {
            user_id: "u1".to_string(),
            found: !keys.is_empty(),
            sth_tree_size: 10,
            root_hex: "deadbeef".to_string(),
            keys,
            chain_valid,
            violations: if chain_valid {
                Vec::new()
            } else {
                vec!["account STH signature is invalid".to_string()]
            },
        }
    }

    #[test]
    fn self_ok_when_latest_matches_my_key() {
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Ok);
    }

    #[test]
    fn self_ok_is_case_insensitive_on_key() {
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), &KEY_A.to_uppercase(), 1);
        assert_eq!(out.status, AuditStatus::Ok);
    }

    #[test]
    fn self_pending_when_history_empty() {
        let r = report(vec![], true);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Pending);
    }

    #[test]
    fn self_pending_when_my_version_newer_than_published() {
        // Published latest is v1; this device already rotated to v2.
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), KEY_B, 2);
        assert_eq!(out.status, AuditStatus::Pending);
    }

    #[test]
    fn self_alarm_when_same_version_different_key() {
        // Selective targeting: log shows a different key at my current version.
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), KEY_B, 1);
        assert_eq!(out.status, AuditStatus::Alarm);
        assert_eq!(out.reason, Some(CheckReason::SelfDifferentKey { version: 1 }));
    }

    #[test]
    fn self_alarm_when_published_version_higher() {
        // The log shows a rotation this device never performed.
        let r = report(vec![version(1, 0, KEY_A), version(2, 1, KEY_B)], true);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Alarm);
        assert_eq!(out.reason, Some(CheckReason::SelfNewerKey { published: 2, local: 1 }));
        // The apps read it as `{"kind": …, …params}` beside the English detail.
        let wire = serde_json::to_value(&out).unwrap();
        assert_eq!(wire["reason"], serde_json::json!({ "kind": "self_newer_key", "published": 2, "local": 1 }));
        assert!(wire["detail"].as_str().unwrap().contains("newer key version"));
    }

    #[test]
    fn self_alarm_on_pin_mismatch_even_if_chain_valid() {
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_self_audit(&r, KEY_B, PIN_SET, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Alarm);
        assert_eq!(out.reason, Some(CheckReason::LogKeyUntrusted));
    }

    #[test]
    fn self_alarm_on_invalid_chain() {
        let r = report(vec![version(1, 0, KEY_A)], false);
        let out = derive_self_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Alarm);
        assert_eq!(out.reason, Some(CheckReason::HistoryInvalid));
    }

    /// A build with no pin must WITHHOLD trust: `Unavailable`, never `Ok` or `Alarm`.
    #[test]
    fn no_pin_withholds_trust_without_alarming() {
        let good = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_self_audit(&good, KEY_A, NO_PINS, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Unavailable);

        let bad = report(vec![version(1, 0, KEY_A)], false);
        let out = derive_self_audit(&bad, KEY_B, NO_PINS, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Unavailable);

        let out = derive_peer_audit(&good, KEY_A, NO_PINS, &KeySetTrust::default(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Unavailable);
    }

    /// Pins must be full 1312-byte ML-DSA-44 keys.
    #[test]
    fn shipping_pins_are_ml_dsa_sized_with_derived_ids() {
        for pin in PINNED_LOG_PUBLIC_KEYS {
            assert_eq!(pin.public_key.len(), verifiable_log_serve::STH_PUB_LEN * 2);
            assert!(pin.public_key.chars().all(|c| c.is_ascii_hexdigit()));
            // The id must be DERIVED from the key, not typed in beside it —
            // otherwise a copy-paste slip ships an id naming a different key.
            let vk = verifiable_log_serve::verifying_key_from_hex(pin.public_key)
                .expect("pinned key must parse as ML-DSA-44");
            assert_eq!(pin.key_id, verifiable_log_serve::key_id_for(&vk));
        }
    }

    const OLD_KEY: &str = "aa900000000000000000000000000000000000000000000000000000000000ff";
    const NEW_KEY: &str = "bb900000000000000000000000000000000000000000000000000000000000ff";
    const WINDOW_CLOSES: u64 = 2_000;

    /// A build mid-rotation: still trusts the outgoing key until its window
    /// closes, and already trusts the incoming one.
    const OVERLAP: &[PinnedKey] = &[
        PinnedKey { key_id: "new", public_key: NEW_KEY, not_after: None },
        PinnedKey { key_id: "old", public_key: OLD_KEY, not_after: Some(WINDOW_CLOSES) },
    ];

    /// Inside the window BOTH keys verify, so moving the log between them is invisible.
    #[test]
    fn overlap_window_accepts_both_keys() {
        assert_eq!(check_pin_at(OLD_KEY, OVERLAP, 1_000), PinCheck::Match);
        assert_eq!(check_pin_at(NEW_KEY, OVERLAP, 1_000), PinCheck::Match);
    }

    /// Once the window closes the retired key is rejected even though it is still listed.
    #[test]
    fn retired_key_stops_being_accepted_after_its_window() {
        assert_eq!(check_pin_at(OLD_KEY, OVERLAP, WINDOW_CLOSES), PinCheck::Match);
        assert_eq!(
            check_pin_at(OLD_KEY, OVERLAP, WINDOW_CLOSES + 1),
            PinCheck::Mismatch
        );
        // ...while the incoming key is unaffected by the expiry.
        assert_eq!(
            check_pin_at(NEW_KEY, OVERLAP, WINDOW_CLOSES + 1),
            PinCheck::Match
        );
    }

    /// An unknown key is still a hard alarm.
    #[test]
    fn overlap_still_alarms_on_an_unpinned_key() {
        assert_eq!(check_pin_at(LOG_PIN, OVERLAP, 1_000), PinCheck::Mismatch);
    }

    /// Pins aging out is not evidence of a hostile host: withhold trust, don't alarm.
    #[test]
    fn wholly_expired_set_withholds_trust_instead_of_alarming() {
        const ALL_EXPIRED: &[PinnedKey] = &[PinnedKey {
            key_id: "old",
            public_key: OLD_KEY,
            not_after: Some(WINDOW_CLOSES),
        }];
        assert_eq!(
            check_pin_at(OLD_KEY, ALL_EXPIRED, WINDOW_CLOSES + 1),
            PinCheck::RotationPending
        );
        assert_eq!(check_pin_at(LOG_PIN, NO_PINS, 1_000), PinCheck::RotationPending);
    }

    /// Hex case must not decide trust.
    #[test]
    fn pin_comparison_is_case_insensitive() {
        assert_eq!(
            check_pin_at(&NEW_KEY.to_uppercase(), OVERLAP, 1_000),
            PinCheck::Match
        );
    }

    /// Exactly one pin may be open-ended. Two keys with no `not_after` means a
    /// retired key was never given a deadline and would be trusted forever.
    #[test]
    fn at_most_one_pin_has_no_expiry() {
        let open = PINNED_LOG_PUBLIC_KEYS
            .iter()
            .filter(|p| p.not_after.is_none())
            .count();
        assert!(open <= 1, "{open} pins have no not_after; at most one may");
    }

    /// A served document mid-rotation, as `public_key.json` really carries it.
    fn served_doc(active: &str, retiring: &str, not_after: u64) -> String {
        format!(
            r#"{{"public_key":"{active}","keys":[
                 {{"key_id":"new","algorithm":"ML-DSA-44","public_key":"{active}"}},
                 {{"key_id":"old","algorithm":"ML-DSA-44","public_key":"{retiring}","not_after":{not_after}}}
               ]}}"#
        )
    }

    /// The overlap set survives deserialization; the active key is the one with no expiry.
    #[test]
    fn a_served_key_set_is_parsed_not_discarded() {
        let doc: PublicKeyDoc =
            serde_json::from_str(&served_doc(NEW_KEY, OLD_KEY, WINDOW_CLOSES)).unwrap();

        assert_eq!(doc.keys.len(), 2, "the rotation key set must survive parsing");
        assert_eq!(doc.public_key, NEW_KEY);
        assert!(doc.keys[0].not_after.is_none());
        assert_eq!(doc.keys[1].public_key, OLD_KEY);
        assert_eq!(doc.keys[1].not_after, Some(WINDOW_CLOSES));

        // Inside the window both keys are live; past it only the active one is.
        assert_eq!(doc.active_keys(WINDOW_CLOSES).len(), 2);
        assert_eq!(doc.active_keys(WINDOW_CLOSES + 1).len(), 1);
    }

    /// A pre-key-set document still parses to its single key.
    #[test]
    fn a_legacy_served_document_without_a_key_set_still_parses() {
        let doc: PublicKeyDoc =
            serde_json::from_str(&format!(r#"{{"public_key":"{NEW_KEY}"}}"#)).unwrap();

        assert!(doc.keys.is_empty());
        assert_eq!(active_served_key(&doc), NEW_KEY);
    }

    /// The pin is checked against the key signing NOW, never against the served set.
    #[test]
    fn publishing_the_pinned_key_as_retired_does_not_launder_a_hostile_active_key() {
        // Hostile host: active key unpinned; our pinned key listed as retiring to look honest.
        let doc: PublicKeyDoc =
            serde_json::from_str(&served_doc(LOG_PIN, NEW_KEY, WINDOW_CLOSES)).unwrap();

        // The pinned key is right there in the served set...
        assert!(doc.keys.iter().any(|k| k.public_key == NEW_KEY));
        // ...and it changes nothing: the verdict is still a hard mismatch.
        assert_eq!(active_served_key(&doc), LOG_PIN);
        assert_eq!(
            check_pin_at(&active_served_key(&doc), OVERLAP, 1_000),
            PinCheck::Mismatch
        );
    }

    /// The honest counterpart.
    #[test]
    fn an_active_key_this_build_pins_matches() {
        let doc: PublicKeyDoc =
            serde_json::from_str(&served_doc(NEW_KEY, OLD_KEY, WINDOW_CLOSES)).unwrap();
        assert_eq!(
            check_pin_at(&active_served_key(&doc), OVERLAP, 1_000),
            PinCheck::Match
        );
    }

    /// The fetch paths normalise hex case through this one function.
    #[test]
    fn the_active_served_key_is_lowercased() {
        let doc: PublicKeyDoc =
            serde_json::from_str(&format!(r#"{{"public_key":"{}"}}"#, NEW_KEY.to_uppercase()))
                .unwrap();
        assert_eq!(active_served_key(&doc), NEW_KEY);
    }

    #[test]
    fn peer_ok_when_pinned_key_present() {
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_peer_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Ok);
        assert!(!out.key_rotated);
    }

    #[test]
    fn peer_ok_notes_rotation_when_newer_version_exists() {
        let r = report(vec![version(1, 0, KEY_A), version(2, 1, KEY_B)], true);
        let out = derive_peer_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Ok);
        assert!(out.key_rotated);
    }

    #[test]
    fn peer_alarm_when_pinned_key_absent_from_history() {
        // The server showed us KEY_Z but the published history only has KEY_A.
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_peer_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), "peer", Some((KEY_Z, 1)));
        assert_eq!(out.status, AuditStatus::Alarm);
        assert_eq!(out.reason, Some(CheckReason::PeerKeyAbsent));
    }

    #[test]
    fn peer_pending_when_no_local_pin() {
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_peer_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), "peer", None);
        assert_eq!(out.status, AuditStatus::Pending);
        // Nothing a renderer shows, so no reason; the wire leaves the field out.
        assert_eq!(out.reason, None);
        assert!(serde_json::to_value(&out).unwrap().get("reason").is_none());
    }

    #[test]
    fn peer_pending_when_peer_never_published() {
        let r = report(vec![], true);
        let out = derive_peer_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Pending);
    }

    #[test]
    fn peer_alarm_on_pin_mismatch() {
        let r = report(vec![version(1, 0, KEY_A)], true);
        let out = derive_peer_audit(&r, KEY_B, PIN_SET, &KeySetTrust::default(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Alarm);
    }

    #[test]
    fn peer_alarm_on_invalid_chain() {
        let r = report(vec![version(1, 0, KEY_A)], false);
        let out = derive_peer_audit(&r, LOG_PIN, PIN_SET, &KeySetTrust::default(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Alarm);
    }

    const HASH_MINE: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const HASH_OTHER: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const HASH_SIGNED: &str = "3333333333333333333333333333333333333333333333333333333333333333";

    // Every leaf carries a build recipe (#944), so fixtures do too.
    fn fixture_toolchain() -> serde_json::Value {
        serde_json::json!({
            "rustc": "1.96.0",
            "node": "20.11.1",
            "pnpm": "10.26.1",
            "runner_image": "ubuntu22@20260810.260.1+helper:ubuntu24@20260810.260.1",
            "source_date_epoch": 1_786_661_317_u64,
        })
    }

    // One `payload` leaf per hash, like a pre-`exe` release (<= v1.5.2).
    fn release_report(
        tag: &str,
        found: bool,
        chain_valid: bool,
        payloads: &[&str],
    ) -> ReleaseReport {
        let artifacts: Vec<serde_json::Value> = payloads
            .iter()
            .map(|h| {
                serde_json::json!({
                    "platform": "linux",
                    "arch": "x86_64",
                    "bundle": "appimage",
                    "layer": "payload",
                    "artifact_name": "pollis-linux.AppImage",
                    "payload_sha256": h,
                    "artifact_sha256": h,
                    "provenance_uri": "cdn.pollis.com/x.intoto.jsonl",
                    "toolchain": fixture_toolchain(),
                    "included": true,
                })
            })
            .collect();
        let value = serde_json::json!({
            "release_tag": tag,
            "found": found,
            "sth_tree_size": 10,
            "root_hex": "deadbeef",
            "artifacts": artifacts,
            "chain_valid": chain_valid,
            "violations": if chain_valid {
                Vec::<String>::new()
            } else {
                vec!["binaries STH signature is invalid".to_string()]
            },
        });
        serde_json::from_value(value).expect("fixture ReleaseReport deserializes")
    }

    // A modern macOS-shaped release: `.app` payload, `signed` dmg and `exe` leaves.
    fn release_report_with_exe(
        tag: &str,
        chain_valid: bool,
        payload: &str,
        exes: &[&str],
    ) -> ReleaseReport {
        let mut artifacts = vec![
            serde_json::json!({
                "platform": "darwin", "arch": "aarch64", "bundle": "dmg",
                "layer": "payload", "artifact_name": "pollis-macos.dmg",
                "payload_sha256": payload, "artifact_sha256": payload,
                "provenance_uri": "cdn.pollis.com/x.intoto.jsonl",
                "toolchain": fixture_toolchain(), "included": true,
            }),
            serde_json::json!({
                "platform": "darwin", "arch": "aarch64", "bundle": "dmg",
                "layer": "signed", "artifact_name": "pollis-macos.dmg",
                "payload_sha256": payload, "artifact_sha256": HASH_SIGNED,
                "provenance_uri": "cdn.pollis.com/x.intoto.jsonl",
                "toolchain": fixture_toolchain(), "included": true,
            }),
        ];
        for e in exes {
            artifacts.push(serde_json::json!({
                "platform": "darwin", "arch": "aarch64", "bundle": "dmg",
                "layer": "exe", "artifact_name": "pollis-macos.dmg",
                "payload_sha256": payload, "artifact_sha256": e,
                "provenance_uri": "cdn.pollis.com/x.intoto.jsonl",
                "toolchain": fixture_toolchain(), "included": true,
            }));
        }
        let value = serde_json::json!({
            "release_tag": tag,
            "found": true,
            "sth_tree_size": 10,
            "root_hex": "deadbeef",
            "artifacts": artifacts,
            "chain_valid": chain_valid,
            "violations": if chain_valid {
                Vec::<String>::new()
            } else {
                vec!["binaries STH signature is invalid".to_string()]
            },
        });
        serde_json::from_value(value).expect("fixture ReleaseReport deserializes")
    }

    fn mine() -> MyPayload {
        MyPayload::Payload(HASH_MINE.to_string())
    }

    // #2315: a modern macOS release plus the updater bundle's `app` leaf.
    fn release_report_with_updater(tag: &str, updater: &str, included: bool) -> ReleaseReport {
        let r = release_report_with_exe(tag, true, HASH_MINE, &[HASH_OTHER]);
        let mut value = serde_json::to_value(&r).unwrap();
        value["artifacts"].as_array_mut().unwrap().push(serde_json::json!({
            "platform": "darwin", "arch": "aarch64", "bundle": "app",
            "layer": "signed", "artifact_name": "Pollis.app.tar.gz",
            "payload_sha256": HASH_MINE, "artifact_sha256": updater,
            "provenance_uri": "cdn.pollis.com/x.intoto.jsonl",
            "toolchain": fixture_toolchain(), "included": included,
        }));
        serde_json::from_value(value).unwrap()
    }

    const HASH_UPDATER: &str = "abababababababababababababababababababababababababababababababab";

    #[test]
    fn update_accepted_when_the_download_is_the_logged_updater_bundle() {
        let r = release_report_with_updater("v1.20.0", HASH_UPDATER, true);
        assert_eq!(derive_update_verdict(&r, "darwin", HASH_UPDATER), Ok(()));
        // Hex case does not matter.
        assert_eq!(derive_update_verdict(&r, "darwin", &HASH_UPDATER.to_uppercase()), Ok(()));
    }

    #[test]
    fn update_accepted_when_the_download_is_a_logged_package() {
        // AppImage / deb / rpm: the shipped package is the `payload` leaf itself.
        let r = release_report("v1.20.0", true, true, &[HASH_MINE]);
        assert_eq!(derive_update_verdict(&r, "linux", HASH_MINE), Ok(()));
        // Windows: the NSIS installer is the `signed` leaf.
        let r = release_report_with_exe("v1.20.0", true, HASH_MINE, &[]);
        assert_eq!(derive_update_verdict(&r, "darwin", HASH_SIGNED), Ok(()));
    }

    #[test]
    fn update_refused_when_the_download_is_not_logged() {
        let r = release_report_with_updater("v1.20.0", HASH_UPDATER, true);
        let unlogged = "4".repeat(64);
        let err = derive_update_verdict(&r, "darwin", &unlogged).unwrap_err();
        assert!(err.contains("not a file the transparency log lists"), "{err}");
    }

    #[test]
    fn update_refused_when_the_hash_only_matches_an_exe_leaf() {
        // An `exe` leaf is the bare executable, never something the updater downloads.
        let r = release_report_with_updater("v1.20.0", HASH_UPDATER, true);
        assert!(derive_update_verdict(&r, "darwin", HASH_OTHER).is_err());
    }

    #[test]
    fn update_refused_when_the_hash_is_logged_for_another_platform() {
        let r = release_report("v1.20.0", true, true, &[HASH_MINE]);
        assert!(derive_update_verdict(&r, "windows", HASH_MINE).is_err());
    }

    #[test]
    fn update_refused_when_the_matching_leaf_is_not_included() {
        let r = release_report_with_updater("v1.20.0", HASH_UPDATER, false);
        assert!(derive_update_verdict(&r, "darwin", HASH_UPDATER).is_err());
    }

    #[test]
    fn update_refused_when_the_release_is_not_in_the_log() {
        let r = release_report("v1.20.0", false, true, &[]);
        let err = derive_update_verdict(&r, "linux", HASH_MINE).unwrap_err();
        assert!(err.contains("not in the binaries transparency log"), "{err}");
    }

    #[test]
    fn update_refused_when_the_log_does_not_verify() {
        let r = release_report("v1.20.0", true, false, &[HASH_MINE]);
        let err = derive_update_verdict(&r, "linux", HASH_MINE).unwrap_err();
        assert!(err.contains("failed verification"), "{err}");
    }

    #[test]
    fn update_platforms_match_the_log_vocabulary() {
        assert!(["darwin", "windows", "linux"].contains(&update_log_platform()));
    }

    fn my_exe() -> MyPayload {
        MyPayload::Exe(HASH_MINE.to_string())
    }

    #[test]
    fn build_verified_when_my_hash_is_published() {
        let r = release_report("v1.1.0", true, true, &[HASH_OTHER, HASH_MINE]);
        let out = derive_build_verify(&r, &mine(), "1.1.0", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Verified);
        assert_eq!(out.commit.as_deref(), Some("abc1234"));
    }

    #[test]
    fn build_verified_is_case_insensitive_on_hash() {
        let r = release_report("v1.1.0", true, true, &[HASH_MINE]);
        let out = derive_build_verify(
            &r,
            &MyPayload::Payload(HASH_MINE.to_uppercase()),
            "1.1.0",
            None,
        );
        assert_eq!(out.status, BuildVerifyStatus::Verified);
        assert_eq!(out.commit, None);
    }

    #[test]
    fn build_mismatch_when_tag_present_but_hash_absent() {
        // The tag is in the log, but our payload hash is not among its leaves.
        let r = release_report("v1.1.0", true, true, &[HASH_OTHER]);
        let out = derive_build_verify(&r, &mine(), "1.1.0", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);
        assert_eq!(out.reason, Some(CheckReason::BuildNotAttested { release: "v1.1.0".into() }));
        assert_eq!(
            serde_json::to_value(&out).unwrap()["reason"],
            serde_json::json!({ "kind": "build_not_attested", "release": "v1.1.0" })
        );
    }

    #[test]
    fn build_pending_when_tag_not_in_log_yet() {
        let r = release_report("v1.1.0", false, true, &[]);
        let out = derive_build_verify(&r, &mine(), "1.1.0", None);
        assert_eq!(out.status, BuildVerifyStatus::Pending);
    }

    #[test]
    fn build_mismatch_when_tree_fails_verification() {
        // A tampered tree is loud even if our hash appears among its leaves.
        let r = release_report("v1.1.0", true, false, &[HASH_MINE]);
        let out = derive_build_verify(&r, &mine(), "1.1.0", None);
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);
    }

    #[test]
    fn exe_build_verified_against_exe_leaf() {
        // macOS/Windows: the running executable's hash matches the tag's `exe` leaf.
        let r = release_report_with_exe("v1.1.0", true, HASH_OTHER, &[HASH_MINE]);
        let out = derive_build_verify(&r, &my_exe(), "1.1.0", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Verified);
        assert_eq!(out.my_payload_sha256, HASH_MINE);
    }

    #[test]
    fn exe_build_mismatch_when_exe_leaf_present_but_ours_absent() {
        // With a comparable leaf published, a miss IS the real signal again.
        let r = release_report_with_exe("v1.1.0", true, HASH_OTHER, &[HASH_SIGNED]);
        let out = derive_build_verify(&r, &my_exe(), "1.1.0", None);
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);
    }

    #[test]
    fn layers_are_never_compared_across() {
        // Our exe hash equals the tag's *payload* leaf: a coincidence, not Verified.
        let r = release_report_with_exe("v1.1.0", true, HASH_MINE, &[HASH_OTHER]);
        assert_eq!(
            derive_build_verify(&r, &my_exe(), "1.1.0", None).status,
            BuildVerifyStatus::Mismatch
        );

        // And symmetrically for an AppImage against an `exe` leaf.
        let r = release_report_with_exe("v1.1.0", true, HASH_OTHER, &[HASH_MINE]);
        assert_eq!(
            derive_build_verify(&r, &mine(), "1.1.0", None).status,
            BuildVerifyStatus::Mismatch
        );
    }

    #[test]
    fn pre_exe_release_is_unavailable_not_mismatch() {
        // Releases up to v1.5.2 logged no `exe` leaves: "couldn't check", never unattested.
        let old = release_report("v1.5.2", true, true, &[HASH_OTHER]);
        let out = derive_build_verify(&old, &my_exe(), "1.5.2", Some("c3f8cf5"));
        assert_eq!(out.status, BuildVerifyStatus::Unavailable);
        assert_eq!(out.my_payload_sha256, HASH_MINE);

        // Not even if the exe hash coincidentally equals the payload leaf.
        let old = release_report("v1.5.2", true, true, &[HASH_MINE]);
        let out = derive_build_verify(&old, &my_exe(), "1.5.2", None);
        assert_eq!(out.status, BuildVerifyStatus::Unavailable);
    }

    #[test]
    fn missing_comparable_layer_still_reports_real_alarms() {
        // The Unavailable gate covers only the leaf comparison.
        let broken = release_report("v1.5.2", true, false, &[HASH_MINE]);
        let out = derive_build_verify(&broken, &my_exe(), "1.5.2", None);
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);

        let unpublished = release_report("v1.5.2", false, true, &[]);
        let out = derive_build_verify(&unpublished, &my_exe(), "1.5.2", None);
        assert_eq!(out.status, BuildVerifyStatus::Pending);
    }

    // One OTA leaf, in the shape `mobile/scripts/ota/lib.ts` `attestedFiles` writes.
    fn ota_record(group: &str, platform: &str, bundle: &str, update_id: &str, hash: &str) -> ReleaseRecord {
        let suffix = match bundle {
            "ota-bundle" => "bundle.hbc",
            "ota-manifest" => "manifest.json",
            _ => "assets.sha256",
        };
        serde_json::from_value(serde_json::json!({
            "release_tag": format!("mobile-ota-{group}"),
            "commit": "e".repeat(40),
            "platform": platform,
            "arch": "376466c81d9428da79f80525da44567b98aa4e4a",
            "bundle": bundle,
            "artifact_name": format!("pollis-ota-{update_id}-{platform}.{suffix}"),
            "layer": "payload",
            "payload_sha256": hash,
            "artifact_sha256": hash,
            "toolchain": fixture_toolchain(),
            "provenance_uri": "cdn.pollis.com/releases/mobile-ota/x.intoto.jsonl",
        }))
        .expect("fixture record deserializes")
    }

    const UPDATE: &str = "11111111-1111-4111-8111-111111111111";

    #[test]
    fn ota_tag_is_found_by_the_bundle_hash_first() {
        let records = vec![
            ota_record("g1", "ios", "ota-manifest", UPDATE, HASH_OTHER),
            ota_record("g1", "ios", "ota-bundle", UPDATE, HASH_MINE),
            ota_record("g1", "android", "ota-bundle", UPDATE, HASH_SIGNED),
            // A later group naming the same update with other bytes does not hide the match.
            ota_record("g2", "ios", "ota-bundle", UPDATE, HASH_OTHER),
        ];
        assert_eq!(
            ota_bundle_leaf(&records, "ios", UPDATE, &HASH_MINE.to_uppercase()).map(|r| r.release_tag.as_str()),
            Some("mobile-ota-g1")
        );
        // The same bytes republished: the newest group holding them.
        let mut republished = records.clone();
        republished.push(ota_record("g3", "ios", "ota-bundle", UPDATE, HASH_MINE));
        assert_eq!(
            ota_bundle_leaf(&republished, "ios", UPDATE, HASH_MINE).map(|r| r.release_tag.as_str()),
            Some("mobile-ota-g3")
        );
    }

    #[test]
    fn ota_tag_falls_back_to_the_update_id_then_to_none() {
        let records = vec![
            ota_record("g1", "ios", "ota-bundle", UPDATE, HASH_OTHER),
            // Another platform's leaf with our hash never counts.
            ota_record("g2", "android", "ota-bundle", UPDATE, HASH_MINE),
            // Nor does a non-bundle leaf.
            ota_record("g3", "ios", "ota-manifest", UPDATE, HASH_MINE),
        ];
        assert_eq!(
            ota_bundle_leaf(&records, "ios", UPDATE, HASH_MINE).map(|r| r.release_tag.as_str()),
            Some("mobile-ota-g1")
        );
        let other_update = "22222222-2222-4222-8222-222222222222";
        assert!(ota_bundle_leaf(&records, "ios", other_update, HASH_MINE).is_none());
    }

    #[test]
    fn ota_verdicts_follow_the_desktop_verdict() {
        // The group holds our bundle.
        let r = release_report("mobile-ota-g1", true, true, &[HASH_OTHER, HASH_MINE]);
        let out = derive_ota_verify(&r, HASH_MINE, UPDATE, "1.0.20", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Verified);
        assert_eq!(out.version, "1.0.20");
        assert_eq!(out.commit.as_deref(), Some("abc1234"));
        assert_eq!(out.my_payload_sha256, HASH_MINE);

        // The update is logged, our bytes are not.
        let r = release_report("mobile-ota-g1", true, true, &[HASH_OTHER]);
        let out = derive_ota_verify(&r, HASH_MINE, UPDATE, "1.0.20", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);
        // An unproven leaf's commit is never shown.
        assert_eq!(out.commit, None);
        assert_eq!(
            out.reason,
            Some(CheckReason::BuildNotAttested { release: "mobile-ota-g1".into() })
        );

        // Not logged yet: pending, worded for the update.
        let r = release_report("", false, true, &[]);
        let out = derive_ota_verify(&r, HASH_MINE, UPDATE, "1.0.20", None);
        assert_eq!(out.status, BuildVerifyStatus::Pending);
        assert!(out.detail.contains(UPDATE), "{}", out.detail);
        assert_eq!(out.reason, None);

        // A tree that does not verify is loud, found or not.
        for found in [true, false] {
            let r = release_report("", found, false, &[HASH_MINE]);
            let out = derive_ota_verify(&r, HASH_MINE, UPDATE, "1.0.20", None);
            assert_eq!(out.status, BuildVerifyStatus::Mismatch);
            assert_eq!(out.reason, Some(CheckReason::ReleaseLogInvalid));
        }
    }

    #[test]
    fn mobile_build_reads_the_bridge_shape() {
        let b: MobileBuild = serde_json::from_value(serde_json::json!({
            "platform": "android",
            "appVersion": "1.0.20",
            "update": { "id": UPDATE, "bundlePath": "/data/x/.expo-internal/abc.bundle" },
        }))
        .unwrap();
        assert_eq!(b.update.unwrap().bundle_path, "/data/x/.expo-internal/abc.bundle");
        let embedded: MobileBuild = serde_json::from_value(serde_json::json!({
            "platform": "ios", "appVersion": "1.0.20", "update": null,
        }))
        .unwrap();
        assert!(embedded.update.is_none());
        assert_eq!(
            serde_json::to_value(CheckReason::BuildEmbedded).unwrap(),
            serde_json::json!({ "kind": "build_embedded" })
        );
    }

    // #2470: a `mobile-v<version>` release, a payload + signed leaf per ABI.
    fn apk_release(tag: &str, found: bool, chain_valid: bool, signed: &[&str]) -> ReleaseReport {
        let mut artifacts = Vec::new();
        for (i, h) in signed.iter().enumerate() {
            let abi = ["arm64-v8a", "armeabi-v7a", "x86_64"][i % 3];
            let payload = format!("{:064x}", i + 1);
            for (layer, artifact) in [("payload", payload.as_str()), ("signed", *h)] {
                artifacts.push(serde_json::json!({
                    "platform": "android", "arch": abi, "bundle": "apk",
                    "layer": layer, "artifact_name": format!("pollis-v1.0.47-android-{abi}.apk"),
                    "payload_sha256": payload, "artifact_sha256": artifact,
                    "provenance_uri": "cdn.pollis.com/releases/android/v1.0.47/x.intoto.jsonl",
                    "toolchain": fixture_toolchain(), "included": true,
                }));
            }
        }
        serde_json::from_value(serde_json::json!({
            "release_tag": tag, "found": found, "sth_tree_size": 10, "root_hex": "deadbeef",
            "artifacts": artifacts, "chain_valid": chain_valid,
            "violations": if chain_valid { Vec::<String>::new() } else { vec!["bad".to_string()] },
        }))
        .expect("fixture ReleaseReport deserializes")
    }

    #[test]
    fn apk_verdicts_compare_the_installed_file_with_the_signed_leaves() {
        // The installed APK is one of the release's shipped files.
        let r = apk_release("mobile-v1.0.47", true, true, &[HASH_OTHER, HASH_MINE, HASH_SIGNED]);
        let out = derive_apk_verify(&r, &HASH_MINE.to_uppercase(), "1.0.47", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Verified);
        assert_eq!(out.commit.as_deref(), Some("abc1234"));
        assert!(out.detail.contains("mobile-v1.0.47"), "{}", out.detail);

        // A payload hash (the APK minus its signature) is never the installed file's.
        let r = apk_release("mobile-v1.0.47", true, true, &[HASH_OTHER]);
        let payload_of_first = format!("{:064x}", 1);
        let out = derive_apk_verify(&r, &payload_of_first, "1.0.47", Some("abc1234"));
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);
        assert_eq!(out.commit, None);
        assert_eq!(
            out.reason,
            Some(CheckReason::BuildNotAttested { release: "mobile-v1.0.47".into() })
        );

        // Not logged yet: pending, not an alarm.
        let r = apk_release("mobile-v1.0.47", false, true, &[]);
        assert_eq!(derive_apk_verify(&r, HASH_MINE, "1.0.47", None).status, BuildVerifyStatus::Pending);

        // A tree that does not verify is loud.
        let r = apk_release("mobile-v1.0.47", true, false, &[HASH_MINE]);
        let out = derive_apk_verify(&r, HASH_MINE, "1.0.47", None);
        assert_eq!(out.status, BuildVerifyStatus::Mismatch);
        assert_eq!(out.reason, Some(CheckReason::ReleaseLogInvalid));
    }

    #[test]
    fn apk_leaf_is_the_signed_leaf_of_the_release_with_this_hash() {
        let mut records: Vec<ReleaseRecord> = vec![
            ota_record("g1", "android", "ota-bundle", UPDATE, HASH_MINE),
        ];
        for (layer, hash) in [("payload", HASH_OTHER), ("signed", HASH_MINE)] {
            records.push(
                serde_json::from_value(serde_json::json!({
                    "release_tag": "mobile-v1.0.47", "commit": "f".repeat(40),
                    "platform": "android", "arch": "arm64-v8a", "bundle": "apk",
                    "artifact_name": "pollis-v1.0.47-android-arm64-v8a.apk", "layer": layer,
                    "payload_sha256": HASH_OTHER, "artifact_sha256": hash,
                    "toolchain": fixture_toolchain(),
                    "provenance_uri": "cdn.pollis.com/releases/android/v1.0.47/x.intoto.jsonl",
                }))
                .unwrap(),
            );
        }
        let leaf = sideload_apk_leaf(&records, "mobile-v1.0.47", HASH_MINE).expect("signed leaf");
        assert_eq!(leaf.layer, Layer::Signed);
        assert_eq!(leaf.commit, "f".repeat(40));
        // The OTA leaf with the same hash, another tag, or the payload hash never match.
        assert!(sideload_apk_leaf(&records, "mobile-v1.0.48", HASH_MINE).is_none());
        assert!(sideload_apk_leaf(&records, "mobile-v1.0.47", HASH_OTHER).is_none());
    }

    #[test]
    fn installed_apk_is_found_in_the_process_maps() {
        let maps = "\
7f00000000-7f00001000 r--p 00000000 fd:05 1 /system/framework/framework.jar
7f10000000-7f10400000 r--p 00000000 fd:05 2 /data/app/~~Zx1==/com.other.app-Ab==/base.apk
7f20000000-7f20800000 r--p 00000000 fd:05 3 /data/app/~~Q9w==/com.pollis.mobile-Hk2==/split_config.en.apk
7f30000000-7f39000000 r-xp 01d4c000 fd:05 4 /data/app/~~Q9w==/com.pollis.mobile-Hk2==/base.apk
7f40000000-7f40001000 rw-p 00000000 00:00 0 [anon:dalvik]
";
        assert_eq!(
            apk_path_from_maps(maps, "com.pollis.mobile").as_deref(),
            Some("/data/app/~~Q9w==/com.pollis.mobile-Hk2==/base.apk")
        );
        // Older layout, no random parent directory.
        let old = "7f00-7f01 r--p 0 fd:05 1 /data/app/com.pollis.mobile-1/base.apk\n";
        assert_eq!(
            apk_path_from_maps(old, "com.pollis.mobile").as_deref(),
            Some("/data/app/com.pollis.mobile-1/base.apk")
        );
        // A package whose name only starts with ours is not ours.
        let other = "7f00-7f01 r--p 0 fd:05 1 /data/app/com.pollis.mobilex-1/base.apk\n";
        assert!(apk_path_from_maps(other, "com.pollis.mobile").is_none());
        assert!(apk_path_from_maps("", "com.pollis.mobile").is_none());
    }

    #[test]
    fn mobile_build_reads_the_install_channel() {
        let b: MobileBuild = serde_json::from_value(serde_json::json!({
            "platform": "android", "appVersion": "1.0.47", "update": null,
            "installChannel": "sideload",
        }))
        .unwrap();
        assert_eq!(b.install_channel.as_deref(), Some("sideload"));
        // JS from before #2470 sends none.
        let old: MobileBuild = serde_json::from_value(serde_json::json!({
            "platform": "android", "appVersion": "1.0.47", "update": null,
        }))
        .unwrap();
        assert!(old.install_channel.is_none());
    }

    #[test]
    fn appimage_payload_path_is_unchanged_by_the_exe_layer() {
        // A tag that also carries exe leaves does not disturb the AppImage payload match.
        let r = release_report_with_exe("v1.1.0", true, HASH_MINE, &[HASH_OTHER]);
        assert_eq!(
            derive_build_verify(&r, &mine(), "1.1.0", None).status,
            BuildVerifyStatus::Verified
        );
    }
}

#[cfg(test)]
mod key_set_client_tests {
    use super::*;

    const CONTEXT: &[u8] = b"pollis-verifiable-log:sth:v2";
    const NOW: u64 = 1_700_000_000_000;

    /// Build a real root-signed statement, not a stub that could diverge from the verifier.
    fn fixture(root_seed: u8, signer_seed: u8, stmt_expiry: Option<u64>) -> (String, String) {
        use ml_dsa::{Keypair, MlDsa44, SigningKey};
        let root = SigningKey::<MlDsa44>::from_seed(&[root_seed; 32].into());
        let signer = SigningKey::<MlDsa44>::from_seed(&[signer_seed; 32].into());
        let svk = signer.verifying_key();
        let entry = verifiable_log_serve::SignerEntry {
            key_id: verifiable_log_serve::key_id_for(&svk),
            public_key: hex::encode(svk.encode()),
            trees: vec![String::from_utf8_lossy(CONTEXT).to_string()],
            not_after_ms: None,
        };
        let st = verifiable_log_serve::KeySetStatement::create(&root, NOW, stmt_expiry, vec![entry])
            .expect("create");
        (
            serde_json::to_string(&st).expect("json"),
            hex::encode(root.verifying_key().encode()),
        )
    }

    fn pins(hex_key: &str, not_after: Option<u64>) -> Vec<PinnedRoot> {
        vec![PinnedRoot {
            key_id: "test",
            public_key: Box::leak(hex_key.to_string().into_boxed_str()),
            not_after,
        }]
    }

    #[test]
    fn a_statement_signed_by_the_pinned_root_yields_its_signers() {
        let (doc, root_hex) = fixture(1, 2, None);
        match signers_from_key_set(&doc, &pins(&root_hex, None), CONTEXT, NOW) {
            KeySetOutcome::Signers(keys) => assert_eq!(keys.len(), 1),
            other => panic!("expected signers, got {other:?}"),
        }
    }

    // The core attack: a holder of the online signing seed authorising themselves.
    #[test]
    fn a_statement_signed_by_anyone_else_is_untrusted() {
        let (doc, _) = fixture(1, 2, None);
        let (_, other_root) = fixture(9, 3, None);
        assert!(matches!(
            signers_from_key_set(&doc, &pins(&other_root, None), CONTEXT, NOW),
            KeySetOutcome::Untrusted(_)
        ));
    }

    // No root pinned: withhold trust, do not accuse the server.
    #[test]
    fn a_build_with_no_root_pinned_withholds_trust_rather_than_alarming() {
        let (doc, _) = fixture(1, 2, None);
        assert_eq!(
            signers_from_key_set(&doc, &[], CONTEXT, NOW),
            KeySetOutcome::NoRootPinned
        );
    }

    #[test]
    fn an_expired_root_pin_is_treated_as_no_pin() {
        let (doc, root_hex) = fixture(1, 2, None);
        assert_eq!(
            signers_from_key_set(&doc, &pins(&root_hex, Some(NOW - 1)), CONTEXT, NOW + 1),
            KeySetOutcome::NoRootPinned
        );
    }

    // Anti-freeze: blocking fresh statements cannot keep a compromised signer authorised.
    #[test]
    fn an_expired_statement_authorises_nobody() {
        let (doc, root_hex) = fixture(1, 2, Some(NOW + 1000));
        assert!(matches!(
            signers_from_key_set(&doc, &pins(&root_hex, None), CONTEXT, NOW + 5000),
            KeySetOutcome::Untrusted(_)
        ));
    }

    #[test]
    fn a_signer_authorised_for_another_tree_does_not_count_for_this_one() {
        let (doc, root_hex) = fixture(1, 2, None);
        assert!(matches!(
            signers_from_key_set(&doc, &pins(&root_hex, None), b"pollis-verifiable-log:sth:v2:binaries", NOW),
            KeySetOutcome::Untrusted(_)
        ));
    }

    #[test]
    fn an_unreadable_document_is_untrusted_not_a_panic() {
        let (_, root_hex) = fixture(1, 2, None);
        assert!(matches!(
            signers_from_key_set("{not json", &pins(&root_hex, None), CONTEXT, NOW),
            KeySetOutcome::Untrusted(_)
        ));
    }

    #[test]
    fn tampering_with_a_served_signer_key_is_untrusted() {
        let (doc, root_hex) = fixture(1, 2, None);
        let mut v: serde_json::Value = serde_json::from_str(&doc).expect("json");
        v["signers"][0]["public_key"] = serde_json::json!("00".repeat(1312));
        assert!(matches!(
            signers_from_key_set(&v.to_string(), &pins(&root_hex, None), CONTEXT, NOW),
            KeySetOutcome::Untrusted(_)
        ));
    }
}

#[cfg(test)]
mod pinned_root_tests {
    use super::*;

    /// The shipped pin must be a decodable ML-DSA-44 key; a typo looks like a hostile set.
    #[test]
    fn every_pinned_root_is_a_wellformed_key() {
        for r in PINNED_LOG_ROOT_KEYS {
            assert!(
                verifiable_log_serve::root_key_from_hex(r.public_key).is_ok(),
                "pinned root {} is not a valid ML-DSA-44 key",
                r.key_id
            );
            assert_eq!(r.public_key, r.public_key.to_ascii_lowercase());
        }
    }

    /// A wrong `key_id` label would misdirect whoever debugs a compromise.
    #[test]
    fn each_pinned_root_key_id_matches_its_key() {
        for r in PINNED_LOG_ROOT_KEYS {
            let vk = verifiable_log_serve::root_key_from_hex(r.public_key).expect("valid key");
            assert_eq!(r.key_id, verifiable_log_serve::key_id_for(&vk));
        }
    }

    /// The committed statement must verify under a pinned root, or every check degrades.
    #[test]
    fn the_committed_key_set_verifies_under_a_pinned_root() {
        let doc = include_str!("../../../key-set.json");
        match signers_from_key_set(doc, PINNED_LOG_ROOT_KEYS, b"pollis-verifiable-log:sth:v2", 1_786_400_000_000) {
            KeySetOutcome::Signers(keys) => assert!(!keys.is_empty()),
            other => panic!("committed key set is not usable by this build: {other:?}"),
        }
    }
}

/// Served key set on top of compiled pins (#1454); fetch: `verifiable-log-serve/tests/key_set.rs`.
#[cfg(test)]
mod key_set_runtime_tests {
    use super::*;

    const COMPILED: &str = "10900000000000000000000000000000000000000000000000000000000000ff";
    const ROTATED: &str = "20900000000000000000000000000000000000000000000000000000000000ff";
    const OUTSIDER: &str = "30900000000000000000000000000000000000000000000000000000000000ff";
    const KEY_A: &str = "aa00000000000000000000000000000000000000000000000000000000000000";
    const PINS: &[PinnedKey] = &[PinnedKey {
        key_id: "0000000000000000",
        public_key: COMPILED,
        not_after: None,
    }];

    fn trust_naming(keys: &[&str]) -> KeySetTrust {
        KeySetTrust {
            signers: keys.iter().map(|k| k.to_string()).collect(),
            alarm: None,
        }
    }

    fn forged() -> KeySetTrust {
        KeySetTrust {
            signers: Vec::new(),
            alarm: Some("the served key set is not signed by any root this build pins".into()),
        }
    }

    fn good_report() -> AccountReport {
        AccountReport {
            user_id: "u1".to_string(),
            found: true,
            sth_tree_size: 1,
            root_hex: "00".to_string(),
            keys: vec![AccountKeyVersion {
                identity_version: 1,
                seq: 0,
                account_id_pub: KEY_A.to_string(),
                included: true,
            }],
            chain_valid: true,
            violations: Vec::new(),
        }
    }

    /// The verifier and this build must anchor on the same offline root.
    #[test]
    fn the_verifier_pins_the_same_roots_as_this_build() {
        let mine: Vec<(&str, Option<u64>)> = PINNED_LOG_ROOT_KEYS
            .iter()
            .map(|r| (r.public_key, r.not_after))
            .collect();
        assert_eq!(mine, verifiable_log_serve::PINNED_LOG_ROOT_KEYS.to_vec());
    }

    #[test]
    fn rotate_in_a_root_authorised_signer_matches_without_a_compiled_pin() {
        assert_eq!(check_pin_trusting_at(ROTATED, PINS, &[], 1), PinCheck::Mismatch);
        assert_eq!(
            check_pin_trusting_at(&ROTATED.to_uppercase(), PINS, &[ROTATED.to_string()], 1),
            PinCheck::Match
        );
        // Even a build whose compiled pins have all expired trusts it.
        assert_eq!(check_pin_trusting_at(ROTATED, &[], &[ROTATED.to_string()], 1), PinCheck::Match);
        let out = derive_self_audit(&good_report(), ROTATED, PINS, &trust_naming(&[ROTATED]), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Ok, "{}", out.detail);
    }

    #[test]
    fn a_key_outside_both_the_pins_and_the_set_alarms() {
        let t = trust_naming(&[ROTATED]);
        assert_eq!(check_pin_trusting_at(OUTSIDER, PINS, &t.signers, 1), PinCheck::Mismatch);
        assert_eq!(check_pin_trusting_at(OUTSIDER, &[], &t.signers, 1), PinCheck::Mismatch);
        let out = derive_peer_audit(&good_report(), OUTSIDER, PINS, &t, "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Alarm);
    }

    #[test]
    fn rotate_out_a_signer_the_set_no_longer_names_is_refused() {
        // The set has moved on to ROTATED; OUTSIDER is not compiled in either.
        let out = derive_self_audit(&good_report(), OUTSIDER, PINS, &trust_naming(&[ROTATED]), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Alarm);
    }

    #[test]
    fn a_forged_key_set_alarms_even_when_the_served_key_is_compiled_in() {
        let out = derive_self_audit(&good_report(), COMPILED, PINS, &forged(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Alarm);
        assert!(out.detail.contains("key set"), "{}", out.detail);
        let out = derive_peer_audit(&good_report(), COMPILED, PINS, &forged(), "peer", Some((KEY_A, 1)));
        assert_eq!(out.status, AuditStatus::Alarm);
    }

    #[test]
    fn compiled_pins_keep_working_when_the_key_set_fetch_fails() {
        let out = derive_self_audit(&good_report(), COMPILED, PINS, &KeySetTrust::default(), KEY_A, 1);
        assert_eq!(out.status, AuditStatus::Ok, "{}", out.detail);
        let out = derive_peer_audit(
            &good_report(),
            COMPILED,
            PINS,
            &KeySetTrust::default(),
            "peer",
            Some((KEY_A, 1)),
        );
        assert_eq!(out.status, AuditStatus::Ok, "{}", out.detail);
    }

    /// Today's log verifies the same with the key set on: compiled signers are root-authorised.
    #[test]
    fn todays_log_verifies_the_same_with_the_key_set_on() {
        let doc = include_str!("../../../key-set.json");
        for ctx in [
            verifiable_log_serve::STH_CONTEXT_ACCOUNT_KEYS,
            verifiable_log_serve::STH_CONTEXT_BINARIES,
        ] {
            let t = KeySetTrust::from_document(
                Some(doc),
                verifiable_log_serve::PINNED_LOG_ROOT_KEYS.iter().copied(),
                ctx,
                1_786_400_000_000,
            );
            assert_eq!(t.alarm, None);
            let served = PINNED_LOG_PUBLIC_KEYS[0].public_key;
            assert_eq!(
                check_pin_trusting_at(served, PINNED_LOG_PUBLIC_KEYS, &t.signers, 1_786_400_000_000),
                PinCheck::Match
            );
        }
    }
}
