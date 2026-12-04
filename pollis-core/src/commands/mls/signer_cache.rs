//! This device's expanded ML-DSA-44 signing key, kept while its database is open (#2159).
//!
//! `SigningKey::from_seed` re-derives the whole expanded key (~105 µs on desktop) and ran before
//! every MLS sign and every device-signed DS request. The expanded key is kept here instead,
//! filled on first use from the seed in `mls_kv`, and dropped (zeroized: ml-dsa's `zeroize`
//! feature) as soon as any [`crate::db::local::LocalDb`] closes, which covers lock, sign-out,
//! account switch, suspension and a headless fetch finishing. Nothing is shared across
//! processes; an extension fills its own and drops it when it closes its database.
//!
//! Signing is hedged ([`crate::mldsa`]), as the MLS credential's own path is, so a cached key's
//! signatures verify exactly like the uncached ones without being byte-identical to them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use openmls_basic_credential::SignatureKeyPair;
use openmls_traits::signatures::{Signer, SignerError};
use openmls_traits::types::SignatureScheme;

type MlDsa44Key = ml_dsa::SigningKey<ml_dsa::MlDsa44>;

/// Entries beyond this clear the cache: one per signed-in account's device key in practice.
const CAP: usize = 8;

#[derive(Default)]
struct Cache {
    /// Expanded keys by their full encoded public key, which determines the key.
    by_pub: HashMap<Vec<u8>, Arc<MlDsa44Key>>,
    /// `(user_id, device_id)` → this device's ML-DSA-44 public key, for DS request signing.
    device_pub: HashMap<(String, String), Vec<u8>>,
}

/// The cache; one per process ([`CACHE`]), separate ones in tests.
struct SignerCache(Mutex<Option<Cache>>);

static CACHE: SignerCache = SignerCache::new();

impl SignerCache {
    const fn new() -> Self {
        SignerCache(Mutex::new(None))
    }

    fn with<T>(&self, f: impl FnOnce(&mut Cache) -> T) -> T {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f(guard.get_or_insert_with(Cache::default))
    }

    /// The expanded key for an ML-DSA-44 key pair, from the cache or expanded now and cached.
    fn expanded(&self, pair: &SignatureKeyPair) -> Option<Arc<MlDsa44Key>> {
        if pair.signature_scheme() != SignatureScheme::MLDSA44 {
            return None;
        }
        let pub_bytes = pair.public();
        if let Some(key) = self.with(|c| c.by_pub.get(pub_bytes).cloned()) {
            return Some(key);
        }
        let mut seed: [u8; 32] = pair.private().try_into().ok()?;
        let key = Arc::new(MlDsa44Key::from_seed(&seed.into()));
        zeroize::Zeroize::zeroize(&mut seed);
        self.with(|c| {
            if c.by_pub.len() >= CAP {
                c.by_pub.clear();
                c.device_pub.clear();
            }
            c.by_pub.insert(pub_bytes.to_vec(), Arc::clone(&key));
        });
        Some(key)
    }

    fn device_key(&self, user_id: &str, device_id: &str) -> Option<Arc<MlDsa44Key>> {
        self.with(|c| {
            let pub_bytes = c.device_pub.get(&(user_id.to_string(), device_id.to_string()))?;
            c.by_pub.get(pub_bytes).cloned()
        })
    }

    fn remember_device_key(
        &self,
        user_id: &str,
        device_id: &str,
        pair: &SignatureKeyPair,
    ) -> Option<Arc<MlDsa44Key>> {
        let key = self.expanded(pair)?;
        self.with(|c| {
            c.device_pub
                .insert((user_id.to_string(), device_id.to_string()), pair.public().to_vec());
        });
        Some(key)
    }

    fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, |c| c.by_pub.len())
    }
}

/// This device's key for signing a DS request as `(user_id, device_id)`, if it is cached; no
/// database access.
pub(crate) fn device_key(user_id: &str, device_id: &str) -> Option<Arc<MlDsa44Key>> {
    CACHE.device_key(user_id, device_id)
}

/// Expand and remember `(user_id, device_id)`'s ML-DSA-44 key pair; the caller just read it.
pub(crate) fn remember_device_key(
    user_id: &str,
    device_id: &str,
    pair: &SignatureKeyPair,
) -> Option<Arc<MlDsa44Key>> {
    CACHE.remember_device_key(user_id, device_id, pair)
}

/// Drop every cached key. On any local database closing, and when a device key is regenerated.
pub(crate) fn clear() {
    CACHE.clear();
}

/// A signer for this device's MLS leaf: the cached expanded key for ML-DSA-44, the stored key
/// pair itself for any other scheme.
pub(crate) enum DeviceSigner {
    MlDsa44(Arc<MlDsa44Key>),
    Pair(SignatureKeyPair),
}

impl DeviceSigner {
    pub(crate) fn new(pair: SignatureKeyPair) -> Self {
        match CACHE.expanded(&pair) {
            Some(key) => DeviceSigner::MlDsa44(key),
            None => DeviceSigner::Pair(pair),
        }
    }
}

impl Signer for DeviceSigner {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        match self {
            DeviceSigner::MlDsa44(key) => Ok(sign_with(key, payload)),
            DeviceSigner::Pair(pair) => pair.sign(payload),
        }
    }

    fn signature_scheme(&self) -> SignatureScheme {
        match self {
            DeviceSigner::MlDsa44(_) => SignatureScheme::MLDSA44,
            DeviceSigner::Pair(pair) => pair.signature_scheme(),
        }
    }
}

/// An ML-DSA-44 signature (hedged), encoded as `SignatureKeyPair::sign` encodes it.
pub(crate) fn sign_with(key: &MlDsa44Key, payload: &[u8]) -> Vec<u8> {
    crate::mldsa::sign(key, payload).encode().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(kp: &SignatureKeyPair) -> SignatureKeyPair {
        SignatureKeyPair::from_raw(kp.signature_scheme(), kp.private().to_vec(), kp.public().to_vec())
    }

    fn pair() -> SignatureKeyPair {
        SignatureKeyPair::new(SignatureScheme::MLDSA44).expect("key pair")
    }

    /// Whether `sig` over `payload` verifies under `kp`'s public key, as the MLS provider checks it.
    fn verifies(kp: &SignatureKeyPair, payload: &[u8], sig: &[u8]) -> bool {
        use openmls_traits::crypto::OpenMlsCrypto as _;
        openmls_rust_crypto::RustCrypto::default()
            .verify_signature(SignatureScheme::MLDSA44, payload, kp.public(), sig)
            .is_ok()
    }

    #[test]
    fn a_cached_key_signs_like_the_pair() {
        let kp = pair();
        let cache = SignerCache::new();
        for payload in [&b""[..], b"hello", &[7u8; 4096][..]] {
            let from_pair = kp.sign(payload).expect("pair signs");
            assert!(verifies(&kp, payload, &from_pair));
            let key = cache.remember_device_key("u", "d", &kp).expect("cached");
            let cached = sign_with(&key, payload);
            assert_eq!(cached.len(), from_pair.len());
            assert!(verifies(&kp, payload, &cached));
            assert!(!verifies(&kp, b"other", &cached));
            let signer = DeviceSigner::new(copy(&kp));
            assert!(matches!(signer, DeviceSigner::MlDsa44(_)));
            assert!(verifies(&kp, payload, &signer.sign(payload).expect("cached signs")));
        }
        assert_eq!(cache.len(), 1, "one key, one entry");
    }

    #[test]
    fn clearing_forgets_every_key() {
        let cache = SignerCache::new();
        cache.remember_device_key("u", "d", &pair()).expect("cached");
        assert!(cache.device_key("u", "d").is_some());
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert!(cache.device_key("u", "d").is_none(), "a cleared key must never sign");
    }

    #[test]
    fn a_device_never_gets_another_device_s_key() {
        let cache = SignerCache::new();
        let a = pair();
        let b = pair();
        cache.remember_device_key("u", "d1", &a).expect("a");
        cache.remember_device_key("u", "d2", &b).expect("b");
        let ka = cache.device_key("u", "d1").expect("a cached");
        let kb = cache.device_key("u", "d2").expect("b cached");
        assert!(verifies(&a, b"x", &sign_with(&ka, b"x")));
        assert!(!verifies(&b, b"x", &sign_with(&ka, b"x")));
        assert!(verifies(&b, b"x", &sign_with(&kb, b"x")));
        assert!(!verifies(&a, b"x", &sign_with(&kb, b"x")));
        assert!(cache.device_key("other", "d1").is_none());
    }

    #[test]
    fn the_cache_is_bounded() {
        let cache = SignerCache::new();
        for i in 0..(CAP * 2 + 1) {
            cache.remember_device_key("u", &format!("d{i}"), &pair()).expect("cached");
            assert!(cache.len() <= CAP);
        }
    }

    #[test]
    fn another_scheme_is_never_cached() {
        let cache = SignerCache::new();
        let ed = SignatureKeyPair::new(SignatureScheme::ED25519).expect("ed25519");
        assert!(cache.remember_device_key("u", "d", &ed).is_none());
        assert_eq!(cache.len(), 0);
        let signer = DeviceSigner::new(copy(&ed));
        assert!(matches!(signer, DeviceSigner::Pair(_)));
        assert_eq!(signer.sign(b"x").expect("sign"), ed.sign(b"x").expect("sign"));
    }

    /// The process cache is emptied whenever a local database closes (lock, sign-out, account
    /// switch, suspension, a headless fetch finishing all close it).
    #[test]
    fn closing_a_local_database_drops_the_cached_key() {
        let db = crate::db::local::LocalDb::open_in_memory().expect("db");
        let user = format!("u-{}", ulid::Ulid::new());
        remember_device_key(&user, "d", &pair()).expect("cached");
        drop(db);
        assert!(device_key(&user, "d").is_none(), "a key outlived its database");
    }

    /// A regenerated device key: the old cached key must never sign again.
    #[test]
    fn a_regenerated_device_key_drops_the_old_one() {
        use openmls_traits::OpenMlsProvider as _;
        let db = crate::db::local::LocalDb::open_in_memory().expect("db");
        let provider = crate::commands::mls::PollisProvider::new(db.conn());
        let user = format!("u-{}", ulid::Ulid::new());
        let (old, old_pub) = crate::commands::mls::load_or_create_device_signer(
            &provider, &user, "d", SignatureScheme::MLDSA44,
        )
        .expect("create");
        remember_device_key(&user, "d", &old).expect("cached");

        // The private half goes missing, so the next load regenerates.
        SignatureKeyPair::delete(provider.storage(), &old_pub, SignatureScheme::MLDSA44).expect("delete");
        let (new, new_pub) = crate::commands::mls::load_or_create_device_signer(
            &provider, &user, "d", SignatureScheme::MLDSA44,
        )
        .expect("regenerate");
        assert_ne!(new_pub, old_pub, "premise: a new key");
        assert!(device_key(&user, "d").is_none(), "the old key is still cached after a regenerate");

        let key = remember_device_key(&user, "d", &new).expect("cached");
        assert!(verifies(&new, b"m", &sign_with(&key, b"m")));
        assert!(!verifies(&old, b"m", &sign_with(&key, b"m")));
    }
}
