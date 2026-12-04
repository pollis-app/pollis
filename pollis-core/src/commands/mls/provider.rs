//! MLS provider and credential helpers.
//!
//! Houses `PollisProvider` (the OpenMls provider wiring crypto + storage), the
//! ciphersuite constant, and the credential format used in MLS leaves.

use openmls::prelude::*;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::OpenMlsProvider;
use tls_codec::Serialize as TlsSerialize;

use crate::signal::mls_storage::MlsStore;

/// How far behind the newest generation it has opened for a sender a device
/// may still open one of that sender's messages (openmls'
/// `out_of_order_tolerance`; its default is 5).
///
/// Decryption follows DS arrival order (#1526); this is the backstop for residual reorders.
///
/// Cost: up to this many skipped keys per sender, wiped at the next commit.
pub(crate) const OUT_OF_ORDER_TOLERANCE: u32 = 100;

/// openmls' default, kept: how far AHEAD of the newest opened generation a
/// message may be (a sender who sent that many this device never saw).
pub(crate) const MAXIMUM_FORWARD_DISTANCE: u32 = 1000;

/// The one sender-ratchet configuration, so create, Welcome and external join cannot drift.
pub(crate) fn sender_ratchet_configuration() -> SenderRatchetConfiguration {
    SenderRatchetConfiguration::new(OUT_OF_ORDER_TOLERANCE, MAXIMUM_FORWARD_DISTANCE)
}

/// The join configuration for a Welcome or an external join.
pub(crate) fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .use_ratchet_tree_extension(true)
        .sender_ratchet_configuration(sender_ratchet_configuration())
        .build()
}

/// Bring a stored group's sender-ratchet window up to
/// [`sender_ratchet_configuration`], writing only when it differs. Groups
/// created before #1526 carry openmls' default window of 5.
pub(crate) fn upgrade_sender_ratchet<S: openmls_traits::storage::StorageProvider<1>>(
    group: &mut MlsGroup,
    storage: &S,
) {
    if group.configuration().sender_ratchet_configuration() == &sender_ratchet_configuration() {
        return;
    }
    let Ok(mut value) = serde_json::to_value(group.configuration()) else {
        return;
    };
    let Ok(wanted) = serde_json::to_value(sender_ratchet_configuration()) else {
        return;
    };
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    fields.insert("sender_ratchet_configuration".to_string(), wanted);
    let Ok(upgraded) = serde_json::from_value::<MlsGroupJoinConfig>(value) else {
        return;
    };
    if let Err(e) = group.set_configuration(storage, &upgraded) {
        crate::diag!("[mls] could not widen the sender-ratchet window: {e:?}");
    }
}

/// An OpenMLS provider: some crypto backend `C` composed with our SQLite-backed
/// `MlsStore`. Storage is ciphersuite- and backend-agnostic (it stores opaque
/// blobs in `mls_kv`), so only the crypto half varies.
///
/// Composes our own store, not openmls' bundled `Provider`, whose in-memory storage would lose group state on restart.
pub struct MlsProvider<'a, C> {
    crypto: C,
    store: MlsStore<'a>,
}

impl<'a, C> MlsProvider<'a, C> {
    /// Borrow the raw sqlite connection backing `mls_kv`, for Pollis's own rows.
    pub fn raw_conn(&self) -> &rusqlite::Connection {
        self.store.raw_conn()
    }
}

impl<'a, C> OpenMlsProvider for MlsProvider<'a, C>
where
    C: openmls_traits::crypto::OpenMlsCrypto + openmls_traits::random::OpenMlsRand,
{
    // The backend serves as crypto AND rand provider (it holds its own CSPRNG),
    // so both associated types point at the same value.
    type CryptoProvider = C;
    type RandProvider = C;
    type StorageProvider = MlsStore<'a>;

    fn storage(&self) -> &Self::StorageProvider {
        &self.store
    }

    fn crypto(&self) -> &Self::CryptoProvider {
        &self.crypto
    }

    fn rand(&self) -> &Self::RandProvider {
        &self.crypto
    }
}

/// **The provider every path uses.** Backed by
/// `openmls_rust_crypto::RustCrypto`.
///
/// Adding a backend back is a security decision: check every primitive's advisory status.
pub type PollisProvider<'a> = MlsProvider<'a, RustCrypto>;

impl<'a> PollisProvider<'a> {
    pub fn new(conn: &'a rusqlite::Connection) -> Self {
        Self {
            crypto: RustCrypto::default(),
            store: MlsStore::new(conn),
        }
    }
}

/// **The** Pollis ciphersuite: MLS code point `0x0052` — X-Wing (X25519 +
/// ML-KEM-768) + ChaCha20-Poly1305 + SHA-384 + **ML-DSA-44**. Served by
/// [`PollisProvider`]. Post-quantum in both confidentiality and authentication.
///
/// The KEM is a hybrid, so the suite is no weaker than X25519 even if ML-KEM falls.
///
/// The code point is provisional (`draft-ietf-mls-pq-ciphersuites`); changing it is a wire break, handled by `super::migrate`.
pub(crate) const CS_PQ: Ciphersuite =
    Ciphersuite::MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44;

/// The suite this build births groups on and publishes KeyPackages in.
///
/// [`CS_PQ`] in every shipped build; a function so the `test-harness` build can move it and exercise migration.
#[cfg(not(feature = "test-harness"))]
#[inline]
pub(crate) fn current_suite() -> Ciphersuite {
    CS_PQ
}

/// `0` means "no override" — the current suite is [`CS_PQ`]. Any other value is
/// an MLS code point the harness has pinned.
#[cfg(feature = "test-harness")]
static CURRENT_SUITE_OVERRIDE: std::sync::atomic::AtomicU16 =
    std::sync::atomic::AtomicU16::new(0);

#[cfg(feature = "test-harness")]
pub(crate) fn current_suite() -> Ciphersuite {
    match CURRENT_SUITE_OVERRIDE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => CS_PQ,
        code => Ciphersuite::try_from(code).expect("test-harness: unknown ciphersuite override"),
    }
}

/// Pin the suite this process treats as current, or `None` to restore [`CS_PQ`].
///
/// Test-harness only: models a code-point change across a running fleet.
#[cfg(feature = "test-harness")]
pub fn set_current_suite_override(code_point: Option<u16>) {
    CURRENT_SUITE_OVERRIDE.store(
        code_point.unwrap_or(0),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// The signature scheme a suite's leaves sign with.
///
/// A function of the suite: a stored group stays on its old suite until migrated.
pub(crate) fn signature_scheme(suite: Ciphersuite) -> SignatureScheme {
    suite.signature_algorithm()
}

/// What local storage holds for one lineage of a conversation (#2158).
///
/// The one way to read a stored group: every production load goes through
/// [`StoredGroup::read`], so no caller can fold a group it cannot decode into
/// "no group" and rebuild over it.
// Built once per load and matched at once; boxing would add an allocation to every load.
#[allow(clippy::large_enum_variant)]
pub(crate) enum StoredGroup {
    /// No group: never joined, deleted, or a delete that stopped part way (openmls
    /// reads a group with any row missing as no group). Recovery may rebuild it.
    Absent,
    /// The group, decoded.
    Loaded(MlsGroup),
    /// Rows are stored and cannot be read: a decode error (JSON or binary) or a
    /// failed read. Everything holds: no replay, no hook, no watermark advance, no
    /// external join, no Welcome over it, no delete, no generation hop. The rows
    /// stay as they are, for a build that can read them.
    Unreadable(UnreadableGroup),
}

/// Why a stored group could not be read; see [`StoredGroup::Unreadable`].
#[derive(Debug)]
pub(crate) struct UnreadableGroup(String);

impl std::fmt::Display for UnreadableGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl StoredGroup {
    /// Read the group stored under `group_id`, as openmls stores it, unchanged.
    pub(crate) fn read<S>(storage: &S, group_id: &GroupId) -> Self
    where
        S: openmls_traits::storage::StorageProvider<1>,
        S::Error: std::fmt::Display,
    {
        match MlsGroup::load(storage, group_id) {
            Ok(Some(group)) => Self::Loaded(group),
            Ok(None) => Self::Absent,
            Err(e) => {
                let raw = String::from_utf8_lossy(group_id.as_slice()).into_owned();
                crate::diag!("[mls] stored group {raw} is unreadable ({e}) — holding it as is");
                Self::Unreadable(UnreadableGroup(e.to_string()))
            }
        }
    }
}

impl StoredGroup {
    /// The first lineage of `conversation_id` from this device's current generation through
    /// `to` whose rows cannot be read, if any (#2158).
    ///
    /// An external join into lineage `to` moves the device onto it, so it must not happen
    /// while any lineage it would leave behind is held as unreadable: those envelopes would
    /// never be read, and the new lineage's cursor would pass them.
    pub(crate) fn first_unreadable(
        conn: &rusqlite::Connection,
        conversation_id: &str,
        to: i64,
    ) -> Option<(i64, UnreadableGroup)> {
        let local = crate::commands::mls::generation::local_generation(conn, conversation_id);
        (local.min(to)..=local.max(to)).find_map(|generation| {
            match load_stored_group_at(conn, conversation_id, generation) {
                StoredGroup::Unreadable(why) => Some((generation, why)),
                StoredGroup::Absent | StoredGroup::Loaded(_) => None,
            }
        })
    }
}

/// Load a group from local storage **without** constructing a provider.
///
/// `MlsGroup::load` needs only storage, not crypto.
///
/// Resolves the conversation's suite generation (#454 P4); use [`load_stored_group_at`] to name a lineage.
pub(crate) fn load_stored_group(conn: &rusqlite::Connection, conversation_id: &str) -> StoredGroup {
    let generation = crate::commands::mls::generation::local_generation(conn, conversation_id);
    load_stored_group_at(conn, conversation_id, generation)
}

/// [`load_stored_group`] pinned to a generation, for migration and adoption.
pub(crate) fn load_stored_group_at(
    conn: &rusqlite::Connection,
    conversation_id: &str,
    generation: i64,
) -> StoredGroup {
    let store = MlsStore::new(conn);
    let group_id = crate::commands::mls::generation::mls_group_id(conversation_id, generation);
    match StoredGroup::read(&store, &group_id) {
        StoredGroup::Loaded(mut group) => {
            upgrade_sender_ratchet(&mut group, &store);
            StoredGroup::Loaded(group)
        }
        other => other,
    }
}

/// Where a stored group stands, read off its `GroupContext` and `GroupState` rows
/// alone, without decoding the tree (#2158).
///
/// It answers only "what epoch" and "is a commit pending". It does NOT say a group
/// exists or can be loaded: rows can be present while the tree is missing or cannot
/// be decoded. So it is used only where a mismatch is harmless because the full
/// load that follows decides: the GroupInfo backstop, the dangling-commit clear and
/// the pin/file re-wrap comparison; and the history-request join position, only after a
/// full load found the lineage held but unreadable (#2224). Existence, recovery and replay use
/// [`load_stored_group_at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GroupHead {
    generation: i64,
    epoch: u64,
    pending_commit: bool,
}

impl GroupHead {
    /// Read the head of `conversation_id`'s lineage `generation`; `None` when
    /// either row is missing or unreadable.
    pub(crate) fn read(
        conn: &rusqlite::Connection,
        conversation_id: &str,
        generation: i64,
    ) -> Option<Self> {
        use openmls_traits::storage::StorageProvider as _;
        let store = MlsStore::new(conn);
        let group_id = crate::commands::mls::generation::mls_group_id(conversation_id, generation);
        let context: GroupContext = store.group_context(&group_id).ok().flatten()?;
        let group_state: MlsGroupState = store.group_state(&group_id).ok().flatten()?;
        Some(Self {
            generation,
            epoch: context.epoch().as_u64(),
            pending_commit: matches!(group_state, MlsGroupState::PendingCommit(_)),
        })
    }

    /// [`GroupHead::read`] at the conversation's current lineage.
    pub(crate) fn read_local(conn: &rusqlite::Connection, conversation_id: &str) -> Option<Self> {
        let generation = crate::commands::mls::generation::local_generation(conn, conversation_id);
        Self::read(conn, conversation_id, generation)
    }

    /// Whether this head is past `(generation, epoch)`, e.g. the position a cached key wrap
    /// was made at. Lexicographic, so a successor lineage at epoch 0 is past its predecessor.
    pub(crate) fn is_past(self, (generation, epoch): (i64, i64)) -> bool {
        (self.generation, self.epoch as i64) > (generation, epoch)
    }

    /// A key derived from the group when it is past `wrapped` (#2158), for the pin and file
    /// re-wraps: the head is compared first, so a current wrap costs no load or export; only
    /// then does `derive` load the group (in the caller's `local_db` guard), and its result
    /// counts only if the LOADED group's position, `position(&key)`, is past `wrapped` too.
    pub(crate) fn derive_if_past<K>(
        conn: &rusqlite::Connection,
        conversation_id: &str,
        wrapped: (i64, i64),
        derive: impl FnOnce() -> Option<K>,
        position: impl FnOnce(&K) -> (i64, i64),
    ) -> Option<K> {
        if !Self::read_local(conn, conversation_id)?.is_past(wrapped) {
            return None;
        }
        derive().filter(|key| position(key) > wrapped)
    }

    /// `(generation, epoch)`, lexicographically ordered across a migration (#454 P4).
    pub(crate) fn position(self) -> (i64, u64) {
        (self.generation, self.epoch)
    }

    /// Whether a commit is staged and not yet merged or cleared.
    pub(crate) fn pending_commit(self) -> bool {
        self.pending_commit
    }
}

/// The storage half on its own, for the storage-only mutations
/// ([`MlsGroup::delete`], `clear_pending_commit`) that pair with
/// [`load_stored_group`].
pub(crate) fn store_only(conn: &rusqlite::Connection) -> MlsStore<'_> {
    MlsStore::new(conn)
}

/// Read the ciphersuite of an inbound `Welcome` **before** any crypto touches it.
///
/// `Welcome::ciphersuite()` is `pub(crate)` in openmls, so read it off the wire.
///
/// Safe: this is the RFC 9420 §12.4.3.1 layout:
///
/// ```text
/// struct {
///     CipherSuite cipher_suite;          // first field, 2 bytes, big-endian
///     EncryptedGroupSecrets secrets<V>;
///     opaque encrypted_group_info<V>;
/// } Welcome;
/// ```
///
/// Returns `None` if unreadable or unimplemented, meaning "cannot join".
pub(crate) fn welcome_ciphersuite(welcome: &Welcome) -> Option<Ciphersuite> {
    let bytes = welcome.tls_serialize_detached().ok()?;
    let code = u16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]);
    Ciphersuite::try_from(code).ok()
}

/// Read a locally-stored group's ciphersuite. `None` when no group is loadable for
/// `conversation_id` (not yet joined, forgotten, or unreadable) — callers decide the default.
pub(crate) fn stored_group_ciphersuite(
    conn: &rusqlite::Connection,
    conversation_id: &str,
) -> Option<Ciphersuite> {
    match load_stored_group(conn, conversation_id) {
        StoredGroup::Loaded(group) => Some(group.ciphersuite()),
        StoredGroup::Absent | StoredGroup::Unreadable(_) => None,
    }
}

/// Build an MLS `Credential` encoding both user and device identity.
///
/// Format: `"user_id:device_id"` as UTF-8 bytes inside a `BasicCredential`.
pub fn make_credential(user_id: &str, device_id: &str) -> Credential {
    BasicCredential::new(format!("{user_id}:{device_id}").into_bytes()).into()
}

/// Extract the `user_id` from a credential produced by `make_credential`.
///
/// Handles legacy credentials that contain only `user_id` (no colon).
pub fn parse_credential_user_id(cred: &Credential) -> String {
    let s = String::from_utf8_lossy(cred.serialized_content());
    s.split_once(':').map(|(u, _)| u).unwrap_or(&s).to_string()
}

/// Extract the `device_id` from a credential produced by `make_credential`.
///
/// Returns `None` for legacy credentials that contain only `user_id`.
pub fn parse_credential_device_id(cred: &Credential) -> Option<String> {
    let s = String::from_utf8_lossy(cred.serialized_content());
    s.split_once(':').map(|(_, d)| d.to_string())
}

/// #2159: the provider's cache of decoded ML-DSA verifying keys (in the patched
/// `openmls_rust_crypto`) never changes what a verify answers.
#[cfg(test)]
mod verifying_key_cache_tests {
    use openmls_basic_credential::SignatureKeyPair;
    use openmls_rust_crypto::RustCrypto;
    use openmls_traits::crypto::OpenMlsCrypto;
    use openmls_traits::signatures::Signer;
    use openmls_traits::types::SignatureScheme;

    fn verify(pk: &[u8], data: &[u8], sig: &[u8]) -> bool {
        RustCrypto::default()
            .verify_signature(SignatureScheme::MLDSA44, data, pk, sig)
            .is_ok()
    }

    #[test]
    fn a_hit_and_a_miss_answer_the_same() {
        let kp = SignatureKeyPair::new(SignatureScheme::MLDSA44).expect("key");
        let pk = kp.public();
        let sig = kp.sign(b"payload").expect("sign");
        // First call decodes (miss), the rest are hits; every answer must match.
        for _ in 0..3 {
            assert!(verify(pk, b"payload", &sig), "a good signature must verify");
            assert!(!verify(pk, b"payload!", &sig), "a different payload must not");
            let mut bad = sig.clone();
            bad[10] ^= 1;
            assert!(!verify(pk, b"payload", &bad), "a tampered signature must not");
        }
    }

    /// The full encoding is the cache key: a key differing in its last byte is its own entry and
    /// never verifies the other's signature.
    #[test]
    fn keys_that_differ_in_one_byte_never_share_an_entry() {
        let kp = SignatureKeyPair::new(SignatureScheme::MLDSA44).expect("key");
        let pk = kp.public().to_vec();
        let sig = kp.sign(b"m").expect("sign");
        assert!(verify(&pk, b"m", &sig));
        let mut other = pk.clone();
        let last = other.len() - 1;
        other[last] ^= 0x01;
        assert!(!verify(&other, b"m", &sig), "a neighbouring key verified a signature it never made");
        assert!(verify(&pk, b"m", &sig), "and the real key still does");
    }

    #[test]
    fn the_cache_is_bounded() {
        let cap = openmls_rust_crypto::ML_DSA_VERIFYING_KEY_CACHE_CAP;
        for _ in 0..(cap + 5) {
            let kp = SignatureKeyPair::new(SignatureScheme::MLDSA44).expect("key");
            let sig = kp.sign(b"x").expect("sign");
            assert!(verify(kp.public(), b"x", &sig));
            assert!(openmls_rust_crypto::ml_dsa_44_verifying_key_cache_len() <= cap);
        }
    }

    /// Different keys verify in parallel: the lock covers the lookup, never the verify.
    #[test]
    fn concurrent_verifies_of_different_keys_all_succeed() {
        let keys: Vec<_> = (0..8)
            .map(|_| {
                let kp = SignatureKeyPair::new(SignatureScheme::MLDSA44).expect("key");
                let sig = kp.sign(b"c").expect("sign");
                (kp.public().to_vec(), sig)
            })
            .collect();
        std::thread::scope(|s| {
            for (pk, sig) in &keys {
                s.spawn(move || {
                    for _ in 0..50 {
                        assert!(verify(pk, b"c", sig));
                    }
                });
            }
        });
    }
}
