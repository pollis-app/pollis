//! The bulk crypto of attachments and the media cache, on ring (#2163).
//!
//! Every byte of every attachment passes through here: AES-256-GCM per chunk and SHA-256 of the
//! plaintext and the ciphertext. ring picks hardware AES, carry-less multiply and SHA-2
//! instructions at runtime on x86_64 and ARMv8, where RustCrypto as built here runs its portable
//! code on every aarch64 target. ring is already linked on every target (quinn, rustls), so this
//! adds no crate. The construction is unchanged, byte for byte: what the RustCrypto code sealed
//! opens here and the other way round (`tests` below), so stored objects, their names and the
//! cache files of older builds all still open.
//!
//! The small inputs (HKDF of keys, MLS) stay on RustCrypto.

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::digest::{Context, SHA256};

use crate::error::{Error, Result};

/// AES-256-GCM tag length.
pub(crate) const TAG_LEN: usize = 16;

/// SHA-256 of `data`.
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    digest_bytes(ring::digest::digest(&SHA256, data))
}

fn digest_bytes(d: ring::digest::Digest) -> [u8; 32] {
    d.as_ref().try_into().expect("a SHA-256 digest is 32 bytes")
}

/// SHA-256 fed in pieces.
pub(crate) struct Sha256Stream(Context);

impl Sha256Stream {
    pub(crate) fn new() -> Self {
        Self(Context::new(&SHA256))
    }

    pub(crate) fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// The digest of everything fed so far; starts over empty.
    pub(crate) fn finish(&mut self) -> [u8; 32] {
        digest_bytes(std::mem::replace(&mut self.0, Context::new(&SHA256)).finish())
    }
}

/// An AES-256-GCM key, sealing and opening with an empty AAD and the tag after the ciphertext.
pub(crate) struct Aes256Gcm(LessSafeKey);

impl Aes256Gcm {
    pub(crate) fn new(key: &[u8; 32]) -> Self {
        let key = UnboundKey::new(&AES_256_GCM, key).expect("a 32-byte key is a valid AES-256 key");
        Self(LessSafeKey::new(key))
    }

    /// Encrypt `buf[from..]` in place and append its tag. Each key/nonce pair seals one message:
    /// the callers derive nonces per chunk (attachments) or draw them at random (the cache).
    pub(crate) fn seal_tail(&self, nonce: [u8; 12], buf: &mut Vec<u8>, from: usize) -> Result<()> {
        let tag = self
            .0
            .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf[from..])
            .map_err(|_| Error::Other(anyhow::anyhow!("AES-GCM encrypt failed")))?;
        buf.extend_from_slice(tag.as_ref());
        Ok(())
    }

    /// Check the tag of `ciphertext ‖ tag` in place and decrypt it; returns the plaintext's
    /// length, the prefix of `buf` it now fills. On a bad tag nothing is decrypted.
    pub(crate) fn open_in_place(&self, nonce: [u8; 12], buf: &mut [u8]) -> std::result::Result<usize, ()> {
        self.0
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::empty(), buf)
            .map(|pt| pt.len())
            .map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    //! The ring path against the RustCrypto code it replaced. The `rustcrypto` functions are
    //! that code as it stood on main before #2163, kept here so the two are compared on every
    //! run; the hex vectors were captured from it.

    use super::super::{cache_decrypt, cache_encrypt, decrypt_chunked, encrypt_chunked, CHUNK_SIZE};
    use super::*;

    mod rustcrypto {
        use aes_gcm::aead::{Aead, AeadInPlace, KeyInit};
        use aes_gcm::{Aes256Gcm, Key, Nonce};
        use sha2::{Digest, Sha256};

        use super::CHUNK_SIZE;

        pub(super) fn sha256(data: &[u8]) -> [u8; 32] {
            Sha256::digest(data).into()
        }

        fn chunk_nonce(base: &[u8; 12], i: usize) -> [u8; 12] {
            let mut nonce = *base;
            let idx = (i as u32).to_le_bytes();
            for (n, b) in nonce.iter_mut().zip(idx) {
                *n ^= b;
            }
            nonce
        }

        pub(super) fn encrypt_chunked(data: &[u8], key: &[u8; 32], base: &[u8; 12]) -> Vec<u8> {
            let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
            let mut out = Vec::new();
            for (i, chunk) in data.chunks(CHUNK_SIZE).enumerate() {
                out.extend(cipher.encrypt(Nonce::from_slice(&chunk_nonce(base, i)), chunk).unwrap());
            }
            out
        }

        pub(super) fn decrypt_chunked(ct: &[u8], key: &[u8; 32], base: &[u8; 12]) -> Option<Vec<u8>> {
            let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
            let mut out = Vec::new();
            for (i, chunk) in ct.chunks(CHUNK_SIZE + 16).enumerate() {
                out.extend(cipher.decrypt(Nonce::from_slice(&chunk_nonce(base, i)), chunk).ok()?);
            }
            Some(out)
        }

        /// `[nonce][ciphertext][tag]` under `key` (the HKDF output `cache_encrypt` derives).
        pub(super) fn cache_seal(mut pt: Vec<u8>, key: &[u8; 32], nonce: [u8; 12]) -> Vec<u8> {
            let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
            cipher.encrypt_in_place(Nonce::from_slice(&nonce), &[], &mut pt).unwrap();
            [nonce.to_vec(), pt].concat()
        }

        pub(super) fn cache_open(file: &[u8], key: &[u8; 32]) -> Option<Vec<u8>> {
            let (nonce, ct) = file.split_at(12);
            let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
            cipher.decrypt(Nonce::from_slice(nonce), ct).ok()
        }
    }

    const KEY: [u8; 32] = [0x42; 32];
    const NONCE: [u8; 12] = [0x24; 12];

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8 ^ (i >> 16) as u8).collect()
    }

    fn sizes() -> [usize; 7] {
        [0, 1, CHUNK_SIZE - 1, CHUNK_SIZE, CHUNK_SIZE + 1, 3 * CHUNK_SIZE + 77, 2 * CHUNK_SIZE]
    }

    /// Known answers, captured from the RustCrypto code: SHA-256 of `encrypt_chunked`'s output
    /// for `data(n)` under `KEY`/`NONCE`, and the shared object id `seal` gives `data(n)`.
    /// A ciphertext of several MiB is pinned by its digest; the length pins the chunk tags.
    const VECTORS: &[(usize, usize, &str, &str)] = &[
        // (plaintext len, ciphertext len, SHA-256(ciphertext), shared object id)
        (0, 0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "v2-e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (1, 17, "06dad263ea93bf6a65f59bda83aea21682306bd08d6567e7732f10190cb40b25", "v2-001d84d458443a1716af01cc00331cac309b4c210fa8108e54a9c3f01edf5904"),
        (31, 47, "0a6839603a1c118926f35505cfef71ec89038cbfe4223a94bbf1730c9843b6d5", "v2-d8955a01ca23614550f40d648125b773e280f2af43e3a6d6566ad569122034b9"),
        (CHUNK_SIZE - 1, CHUNK_SIZE + 15, "b41acb5f235e2cc4f6de37d6bc6ea8f7d22ce36bf46c558629b54289ea11285f", "v2-bc88d817668542bf7ca6b6eeb43662162e2ff8d240b891092923836a055c73bd"),
        (CHUNK_SIZE, CHUNK_SIZE + 16, "fd69a504b133972166e5e534c09bed78526f1e442945c345abdc049b3ea6f689", "v2-fba37b541d14eec19f8a1472c5ce66879a65ce3495a4546f6fb4b81062415e44"),
        (CHUNK_SIZE + 1, CHUNK_SIZE + 33, "2a1aec68ffde81662563c37ee14e0fcecffcb9fbac509ff437bd8487e2968f77", "v2-f3a0575dd93384f44b69b53e845477317630ae0d7ea53b853f9eeca37d1d4dbe"),
        (2 * CHUNK_SIZE, 2 * CHUNK_SIZE + 32, "e3fb64b97a9a4f905f89d3e53b3e49588c4be50b3a58681d1f86f626fdd1a428", "v2-97cfe14fbbd12fef54a61ebb532e44a968585a27e09a883dac2d217d9c73a71c"),
        (3 * CHUNK_SIZE + 77, 3 * CHUNK_SIZE + 77 + 64, "e201cc6ac7a4476cf18d5365e05c49ea0d08144142fb066b12ecb85c8354b1cc", "v2-fa56e0ccda087e7a1bac3ef7542a8ecbc833c54175dcd84faf7046c3e79c3f52"),
    ];

    /// The small vectors, whole: (plaintext len, `encrypt_chunked` output in hex).
    const SMALL: &[(usize, &str)] = &[
        (0, ""),
        (1, "1589bc6c4a9593728c3e5cd951d99b6ea1"),
        (31, "1590c642edc3c0392ee128a1b13f9da97cea2163a2be467aa8bdd6414ad8f93ff900daee9516bd1bb787cc6f815877"),
    ];

    /// A cache file the RustCrypto code wrote: `data(31)` under `[9; 32]` for "some-content-hash",
    /// nonce `[5; 12]`.
    const CACHE_FILE: &str = "05050505050505050505050501581aa7f8ce296f45140d89fdcb0caf597e9f8138cce90354772c7ad234dafb315b925298ed986bb96309efaff417";

    #[test]
    fn known_answers_match_the_rustcrypto_code() {
        for &(n, ct_len, ct_sha, id) in VECTORS {
            let pt = data(n);
            let ct = encrypt_chunked(&pt, &KEY, &NONCE);
            assert_eq!(ct.len(), ct_len, "ciphertext length at {n} bytes");
            assert_eq!(hex::encode(sha256(&ct)), ct_sha, "ciphertext at {n} bytes");
            let (got_id, _) = crate::commands::shared_files::seal(&pt, &sha256(&pt));
            assert_eq!(got_id, id, "shared object id at {n} bytes");
        }
        for &(n, ct_hex) in SMALL {
            assert_eq!(hex::encode(encrypt_chunked(&data(n), &KEY, &NONCE)), ct_hex, "ciphertext at {n} bytes");
        }
        let file = hex::decode(CACHE_FILE).unwrap();
        assert_eq!(cache_decrypt(&file, &[9u8; 32], b"some-content-hash").unwrap(), data(31));
    }

    #[test]
    fn digests_match_the_rustcrypto_code() {
        for n in sizes() {
            let d = data(n);
            assert_eq!(sha256(&d), rustcrypto::sha256(&d), "{n} bytes");
            let mut s = Sha256Stream::new();
            for piece in d.chunks(65_537) {
                s.update(piece);
            }
            assert_eq!(s.finish(), rustcrypto::sha256(&d), "{n} bytes, streamed");
        }
    }

    #[test]
    fn chunked_bytes_cross_open_both_ways() {
        for n in sizes() {
            let pt = data(n);
            let old = rustcrypto::encrypt_chunked(&pt, &KEY, &NONCE);
            let new = encrypt_chunked(&pt, &KEY, &NONCE);
            assert_eq!(new, old, "identical ciphertext at {n} bytes");
            assert_eq!(decrypt_chunked(&old, &KEY, &NONCE).unwrap(), pt, "old sealed, new opens at {n}");
            assert_eq!(rustcrypto::decrypt_chunked(&new, &KEY, &NONCE).unwrap(), pt, "new sealed, old opens at {n}");
        }
    }

    #[test]
    fn shared_objects_cross_open_both_ways() {
        use crate::commands::shared_files::{content_key, object_id, open, seal};
        for n in sizes() {
            let pt = data(n);
            let h = rustcrypto::sha256(&pt);
            let (key, nonce) = content_key(&h);
            let old = rustcrypto::encrypt_chunked(&pt, &key, &nonce);
            let old_id = format!("v2-{}", hex::encode(rustcrypto::sha256(&old)));
            let (new_id, new) = seal(&pt, &h);
            assert_eq!((&new_id, &new), (&old_id, &old), "same object at {n} bytes");
            assert_eq!(object_id(&old), old_id);
            assert_eq!(open(&old_id, &old, &h).unwrap(), pt);
            assert_eq!(rustcrypto::decrypt_chunked(&new, &key, &nonce).unwrap(), pt);
        }
    }

    #[test]
    fn cache_files_cross_open_both_ways() {
        let db_key = [9u8; 32];
        let info = b"some-content-hash";
        let key = super::super::derive_cache_key(&db_key, info);
        for n in [0, 1, 4096, CHUNK_SIZE + 1] {
            let pt = data(n);
            // A cache file an older build wrote opens.
            let old = rustcrypto::cache_seal(pt.clone(), &key, [5u8; 12]);
            assert_eq!(cache_decrypt(&old, &db_key, info).unwrap(), pt, "old file at {n}");
            // One written now opens with the old code, and has the same layout.
            let new = cache_encrypt(pt.clone(), &db_key, info).unwrap();
            assert_eq!(new.len(), n + 12 + TAG_LEN);
            assert_eq!(rustcrypto::cache_open(&new, &key).unwrap(), pt, "new file at {n}");
            // Same nonce, same bytes.
            let nonce: [u8; 12] = new[..12].try_into().unwrap();
            assert_eq!(rustcrypto::cache_seal(pt.clone(), &key, nonce), new);
        }
    }

    #[test]
    fn tampered_or_misdirected_bytes_are_refused() {
        let pt = data(3 * CHUNK_SIZE + 77);
        let ct = encrypt_chunked(&pt, &KEY, &NONCE);
        let stride = CHUNK_SIZE + TAG_LEN;

        // A flipped bit in each chunk, ciphertext and tag alike.
        for at in [0, stride - 1, stride + 5, 2 * stride + CHUNK_SIZE, ct.len() - 1] {
            let mut bad = ct.clone();
            bad[at] ^= 1;
            assert!(decrypt_chunked(&bad, &KEY, &NONCE).is_err(), "bit flipped at {at}");
        }
        // Two chunks swapped.
        let mut swapped = ct.clone();
        let (a, b) = swapped.split_at_mut(stride);
        a.swap_with_slice(&mut b[..stride]);
        assert!(decrypt_chunked(&swapped, &KEY, &NONCE).is_err(), "chunks swapped");
        // The last chunk truncated, and a whole chunk dropped.
        assert!(decrypt_chunked(&ct[..ct.len() - 1], &KEY, &NONCE).is_err(), "last chunk truncated");
        assert!(decrypt_chunked(&ct[..ct.len() - 3], &KEY, &NONCE).is_err(), "tag cut short");
        assert!(decrypt_chunked(&ct[..ct.len() - (77 + TAG_LEN)], &KEY, &NONCE).is_ok(),
            "dropping the whole last chunk is the caller's digest check to catch, as before");
        // A wrong key or base nonce.
        assert!(decrypt_chunked(&ct, &[0x43; 32], &NONCE).is_err(), "wrong key");
        assert!(decrypt_chunked(&ct, &KEY, &[0x25; 12]).is_err(), "wrong nonce");

        // A shared object: wrong digest, wrong name, any flipped bit; never any bytes back.
        use crate::commands::shared_files::{open, seal};
        let h = sha256(&pt);
        let (id, obj) = seal(&pt, &h);
        let mut wrong_h = h;
        wrong_h[0] ^= 1;
        assert!(open(&id, &obj, &wrong_h).is_err(), "wrong plaintext digest");
        let mut flipped = obj.clone();
        flipped[stride + 1] ^= 1;
        assert!(open(&id, &flipped, &h).is_err(), "bytes not the object named");
        let renamed = format!("v2-{}", hex::encode(sha256(&flipped)));
        assert!(open(&renamed, &flipped, &h).is_err(), "renamed to match, the tag still fails");

        // The cache: any flipped bit, a short file, the wrong file's key.
        let db_key = [9u8; 32];
        let file = cache_encrypt(data(5000), &db_key, b"a").unwrap();
        for at in [0, 11, 12, 2000, file.len() - 1] {
            let mut bad = file.clone();
            bad[at] ^= 1;
            assert!(cache_decrypt(&bad, &db_key, b"a").is_err(), "cache bit flipped at {at}");
        }
        assert!(cache_decrypt(&file[..27], &db_key, b"a").is_err(), "too short");
        assert!(cache_decrypt(&file, &db_key, b"b").is_err(), "another file's key");
    }
}

