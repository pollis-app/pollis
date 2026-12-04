//! RUSTSEC-2026-0620 guard (#2242). curve25519-dalek 4.x (4.1.3 here, through ed25519-dalek 2
//! and x25519-dalek 2) can pick its AVX-512 backend at run time, which miscomputes scalar
//! multiplication on attacker-chosen points. No 4.x release fixes it. The 4.x build script
//! enables that backend only when the compiler is nightly, and every Pollis release builds on
//! the pinned stable toolchain (`rust-toolchain.toml`). This script fails any nightly x86_64
//! build that would otherwise link it, so the exemption in `deny.toml` stays true.
//!
//! It lives in this crate because pollis-core, pollis-delivery and pollis-relay, the three
//! that link curve25519-dalek 4, all depend on it. The fuzz and Kani harnesses (`--cfg
//! fuzzing`, `--cfg kani`) build on nightly, ship nothing, and pass. A nightly build can also
//! pin the backend explicitly with `--cfg curve25519_dalek_backend="serial"`.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    println!("cargo:rerun-if-env-changed=RUSTC");

    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        return;
    }
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let flags: Vec<&str> = flags.split('\x1f').collect();
    let has_cfg = |want: &str| {
        flags.windows(2).any(|w| w[0] == "--cfg" && w[1] == want)
            || flags.iter().any(|f| f.strip_prefix("--cfg=") == Some(want))
    };
    if has_cfg("fuzzing")
        || has_cfg("kani")
        || has_cfg("curve25519_dalek_backend=\"serial\"")
        || has_cfg("curve25519_dalek_backend=\"fiat\"")
    {
        return;
    }

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let version = Command::new(&rustc)
        .arg("-vV")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let release = version
        .lines()
        .find_map(|l| l.strip_prefix("release: "))
        .unwrap_or_default();
    if release.contains("-nightly") || release.contains("-dev") {
        panic!(
            "RUSTSEC-2026-0620 (#2242): a nightly rustc ({release}) on x86_64 lets \
             curve25519-dalek 4 select its AVX-512 backend, which miscomputes scalar \
             multiplication. Build with the pinned stable toolchain (rust-toolchain.toml), or \
             pass RUSTFLAGS='--cfg curve25519_dalek_backend=\"serial\"'."
        );
    }
}
