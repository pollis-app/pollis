//! A hash of the non-secret config this process started with, reported on `GET /version`
//! (#2253).
//!
//! A deploy can roll the image while the running container keeps an older environment
//! (#1611, #2253), so "/version shows the new SHA" does not prove the deployed `vars` arrived.
//! The deploy workflows compute the same hash from the wrangler config
//! (`scripts/check-ds-config-chain.py --config-hash`) and the Worker from the env it passes
//! (`worker/container-env.ts`), and both compare it with this one.
//!
//! Only the keys `ds-config-manifest.json` declares as container vars are hashed, so no secret
//! ever enters it. Canonical form, shared by all three: SHA-256 (hex) of the compact JSON array
//! `[[key, value], …]` sorted by key, over the keys that are set (an empty value counts as set).

use sha2::{Digest, Sha256};

/// The manifest, compiled in, so the hashed keys are the declared ones and nothing else.
const MANIFEST: &str = include_str!("../ds-config-manifest.json");

/// Every non-secret var the Worker may forward: `container_vars` and `optional_container_vars`.
pub fn hashed_keys() -> Vec<String> {
    let manifest: serde_json::Value =
        serde_json::from_str(MANIFEST).expect("ds-config-manifest.json is valid JSON");
    let mut keys: Vec<String> = ["container_vars", "optional_container_vars"]
        .iter()
        .flat_map(|section| {
            manifest[section]["keys"]
                .as_array()
                .expect("manifest section lists its keys")
                .iter()
                .map(|k| k.as_str().expect("a key is a string").to_owned())
        })
        .collect();
    keys.sort();
    keys
}

/// The canonical hash of `vars` (already restricted to the hashed keys).
pub fn hash_of(vars: &[(String, String)]) -> String {
    let mut sorted = vars.to_vec();
    sorted.sort();
    let canonical = serde_json::to_string(&sorted).expect("strings serialize");
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

/// The hash of this process's environment, computed once at first use.
pub fn running() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| {
        let vars: Vec<(String, String)> = hashed_keys()
            .into_iter()
            .filter_map(|k| std::env::var(&k).ok().map(|v| (k, v)))
            .collect();
        hash_of(&vars)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same vector is pinned in worker-tests/container-env.test.ts and in
    /// scripts/check-ds-config-chain.py, so the three implementations agree.
    #[test]
    fn the_hash_matches_the_shared_vector() {
        let vars = [
            ("PORT", "8788"),
            ("POLLIS_DS_REQUIRE_AUTH", "true"),
            ("POLLIS_CLIENT_POLICY_URL", "https://cdn.pollis.com/dev/client-policy.json"),
            ("RL_GET_MAX", "é\"x"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(hash_of(&vars), "58cacad786dc39af1bc2f8fc82807858af9dbb1ad041baaf61970662f19e0813");
    }

    #[test]
    fn only_declared_container_vars_are_hashed() {
        let keys = hashed_keys();
        assert!(keys.contains(&"PORT".to_owned()));
        assert!(keys.contains(&"POLLIS_DS_SHARED_ATTACHMENTS".to_owned()));
        for secret in ["TURSO_TOKEN", "R2_SECRET_KEY", "POLLIS_DS_METRICS_TOKEN", "DEV_OTP"] {
            assert!(!keys.contains(&secret.to_owned()), "{secret} must never be hashed");
        }
    }
}
