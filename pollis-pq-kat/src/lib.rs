//! Shared helpers for the post-quantum known-answer tests in `tests/`.
//!
//! The vectors live in `vectors/` (`vectors/sources.json` records each file's source,
//! pinned commit, subset and license; `vectors/refresh.mjs` rebuilds them).
//! Each test file loads one JSON document with
//! [`load`] and walks its `testGroups`, which ACVP and Wycheproof share.

use std::convert::Infallible;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::Deserialize;

/// The vendored vector directory.
pub fn vectors_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors")
}

/// Parse a vendored vector file, by its path under `vectors/`.
pub fn load<T: DeserializeOwned>(rel: &str) -> T {
    let path = vectors_dir().join(rel);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// An ACVP or Wycheproof document: only the groups matter here.
#[derive(Deserialize)]
pub struct Doc<G> {
    #[serde(rename = "testGroups")]
    pub groups: Vec<G>,
}

/// Hex decoding for serde, tolerating upper case (ACVP) and lower (Wycheproof).
pub mod hexstr {
    use serde::{Deserialize, Deserializer};

    pub fn de<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(&s).map_err(serde::de::Error::custom)
    }

    pub fn de_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        s.map(|s| hex::decode(&s).map_err(serde::de::Error::custom)).transpose()
    }
}

/// Wycheproof's verdict for a test case.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Valid,
    Invalid,
    Acceptable,
}

/// A `rand_core` 0.10 RNG that hands out fixed bytes, then panics. Lets a
/// vector's `rnd` (hedged ML-DSA) or randomness reach the very API Pollis
/// calls with a real RNG, instead of a lower-level entry point.
pub struct FixedRng {
    bytes: Vec<u8>,
}

impl FixedRng {
    pub fn new(bytes: &[u8]) -> Self {
        FixedRng { bytes: bytes.to_vec() }
    }

    /// True once every byte has been drawn (so the API used all of it).
    pub fn is_spent(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl rand_core::TryRng for FixedRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        rand_core::utils::next_word_via_fill(self)
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        rand_core::utils::next_word_via_fill(self)
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        assert!(dst.len() <= self.bytes.len(), "FixedRng: asked for more randomness than the vector has");
        dst.copy_from_slice(&self.bytes[..dst.len()]);
        self.bytes.drain(..dst.len());
        Ok(())
    }
}

impl rand_core::TryCryptoRng for FixedRng {}
