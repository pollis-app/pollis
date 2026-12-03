//! Fuzz target for the account-seed handover (#2314): untrusted ids, served
//! ML-KEM keys and wrapped blobs into `seed_handover`.
//!
//! Properties:
//!   * **No panic**, whatever the id, keys or bytes.
//!   * **No silent downgrade:** an id advertising a requester's keys resolves
//!     only with exactly that ML-KEM key served, never with none or another.
//!   * **No forged acceptance:** a mutated genuine wrap either fails to open or
//!     opens to the genuine seed.
//!
//! Teeth: `--cfg fuzz_mutant` trusts whatever ML-KEM key the DS served.
#![no_main]

use std::sync::OnceLock;

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use pollis_core::commands::seed_handover::test_surface as sh;

const SEED: [u8; 32] = [0x42; 32];
const CONTEXT: &str = "01J0000000000000000000REQ1";

struct World {
    req: sh::Requester,
    v2: Vec<u8>,
    v1: Vec<u8>,
}

fn world() -> &'static World {
    static W: OnceLock<World> = OnceLock::new();
    W.get_or_init(|| {
        let req = sh::requester();
        let v2 = sh::wrap(&req.id, &req.x25519_pub, Some(&req.mlkem_pub), CONTEXT, &SEED).expect("hybrid wrap");
        let v1 = sh::wrap_v1(&req.x25519_pub, &SEED).expect("classical wrap");
        World { req, v2, v1 }
    })
}

#[derive(Arbitrary, Debug)]
struct Input {
    id: String,
    key_flips: Vec<(u16, u8)>,
    drop_key: bool,
    blob_flips: Vec<(u16, u8)>,
    cut: Option<u16>,
    use_v1: bool,
    raw: Vec<u8>,
}

/// The approver's decision; `--cfg fuzz_mutant` believes any served key.
fn resolve(id: &str, x: &[u8], kem: Option<&[u8]>) -> Option<bool> {
    #[cfg(not(fuzz_mutant))]
    {
        sh::resolve(id, x, kem)
    }
    #[cfg(fuzz_mutant)]
    {
        match kem {
            Some(_) if id.contains("-PQ1-") => Some(true),
            _ => sh::resolve(id, x, kem),
        }
    }
}

fn flip(bytes: &[u8], flips: &[(u16, u8)]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for (pos, x) in flips {
        if !out.is_empty() {
            let i = *pos as usize % out.len();
            out[i] ^= x;
        }
    }
    out
}

fuzz_target!(|input: Input| {
    let w = world();

    // 1. Arbitrary ids and keys never panic.
    let _ = sh::resolve(&input.id, &w.req.x25519_pub, Some(&input.raw));
    let _ = sh::resolve(&input.id, &input.raw, None);

    // 2. The genuine id with a stripped or altered key never resolves.
    let served = flip(&w.req.mlkem_pub, &input.key_flips);
    let served = if input.drop_key { None } else { Some(served.as_slice()) };
    if resolve(&w.req.id, &w.req.x25519_pub, served).is_some() {
        assert_eq!(served, Some(w.req.mlkem_pub.as_slice()), "a tagged id resolved without its own ML-KEM key");
    }

    // 3. Mutated genuine wraps open to the genuine seed or not at all.
    let genuine = if input.use_v1 { &w.v1 } else { &w.v2 };
    let mut blob = flip(genuine, &input.blob_flips);
    if let Some(cut) = input.cut {
        blob.truncate(cut as usize % (blob.len() + 1));
    }
    if let Some(seed) = sh::unwrap(&blob, &w.req.secret, CONTEXT) {
        assert_eq!(seed, SEED, "a tampered wrap opened to another seed");
    }

    // 4. Arbitrary bytes as a wrap never panic.
    let _ = sh::unwrap(&input.raw, &w.req.secret, CONTEXT);
});
