<!-- Pollis copy (#1846) of the upstream crate at openmls rev 34222ef632c87df58baaa7614c8a72ac235c5f07, the workspace pin. Its changes are the dependency ports listed at the top of Cargo.toml and a cache of decoded ML-DSA verifying keys (#2159, `src/provider.rs`); scripts/openmls-upstream-check.mjs compares it with upstream every month (#2307). -->

# Rust Crypto Backend

This crate implements the [OpenMLS traits](../traits/README.md) using the following rust crates: [hkdf], [hpke-rs], [sha2], [p256], [p384], [x25519-dalek], [ed25519-dalek] [chacha20poly1305], [aes-gcm].

[hkdf]: https://docs.rs/hkdf
[hpke-rs]: https://docs.rs/hpke-rs
[sha2]: https://docs.rs/sha2
[p256]: https://docs.rs/p256
[p384]: https://docs.rs/p384
[x25519-dalek]: https://docs.rs/x25519-dalek
[ed25519-dalek]: https://docs.rs/ed25519-dalek
[chacha20poly1305]: https://docs.rs/chacha20poly1305
[aes-gcm]: https://docs.rs/aes-gcm
