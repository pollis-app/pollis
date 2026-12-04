# Signatures by algorithm, and the plan if classical signatures must go (#2308)

Pollis authenticates with ML-DSA-44 (FIPS 204, post-quantum) wherever it controls both ends.
This page lists every place where a signature Pollis relies on is still classical (RSA or a
256-bit elliptic curve), who owns it, and what happens if those signatures have to be
retired at short notice: a practical quantum computer, or a classical result that weakens
the curves. Signatures are not exposed to "record now, decrypt later": a forgery needs the
break at the time of the attack, so this is a plan to have ready, not a harvest risk.

Keep this table current: a new signing key, a new verifier or a moved algorithm updates it in
the same PR.

## Already post-quantum

| What | Algorithm | Where |
|---|---|---|
| MLS leaves, KeyPackages, commits, Welcomes (suite `0x0052`) | ML-DSA-44 | `patches/openmls-rust-crypto/src/provider.rs`; no live suite accepts any other leaf (#669) |
| Account identity key, device certificates | ML-DSA-44 | `pollis-core/src/commands/account_identity.rs`, `pollis-device-cert` |
| Delivery Service request auth | ML-DSA-44 | `pollis-delivery/src/auth.rs` |
| Transparency log heads and key sets | ML-DSA-44 | `verifiable-log/src/sth.rs`, `keyset.rs` |
| Relay handshake and relay descriptors | ML-DSA-44 | `pollis-relay/src/proto.rs` |
| History-transfer requests and acceptances | ML-DSA-44 | `pollis-core/src/commands/history_transfer/crypto.rs` |
| Relay directory and relay revocation list | Ed25519 **and** ML-DSA-44 (both must verify once a client pins the ML-DSA key; #2308) | `pollis-relay/src/envelope.rs`, signed by `infra/relay-hydra/reconciler` |

`pq_signatures_only` tests (see "Tests" below) pin that none of these accepts an Ed25519 key
or signature in place of ML-DSA-44.

## Still classical

| What | Algorithm | Owner | If classical signatures must go |
|---|---|---|---|
| Desktop auto-update | minisign (Ed25519) | Pollis (`src-tauri/tauri.conf.json`, release workflow) | Check each downloaded update against the ML-DSA-signed binaries tree before installing it (the app already verifies itself against that tree after the fact), then retire the minisign gate when the updater can take a post-quantum signature. |
| Mobile OTA updates | RSA (`rsa-v1_5-sha256`); moving to RSA-4096 (#2306) | Pollis (`mobile/store/ota-signing-keys.json`) | expo-updates verifies RSA only. Stop publishing OTAs (store builds still ship JS), or ship a store build with a native verifier for an ML-DSA signature. Rollback-to-embedded keeps working under the existing key. |
| Relay overlay TLS (per-hop handshake) | ECDSA P-256 certificates, pinned by exact DER or SHA-256 | Pollis (`pollis-relay/src/tls.rs`) | The relay's identity is also bound by its ML-DSA-44 descriptor in the signed directory. Move the hop's handshake authentication to a hybrid or ML-DSA certificate once rustls can verify one, or bind the TLS exporter to the descriptor key. |
| Legacy Ed25519 MLS device key | Ed25519 | Pollis (`pollis-core/src/commands/mls/device.rs`) | Signs nothing live: still minted and certified only so groups persisted under the retired suite stay readable, and nothing verifies a live leaf under it. Stop minting it when no such group can remain. |
| Release provenance | cosign keyless (Fulcio, ECDSA P-256), GitHub SLSA attestations | Sigstore, GitHub | Releases are also in the ML-DSA-signed binaries tree, which `pollis-verify` checks. Follow Sigstore's post-quantum plans. |
| Platform code signing | Apple (Developer ID, App Store), Microsoft Authenticode, Android APK (Play App Signing; the sideload key is RSA-4096) | Apple, Microsoft, Google, Pollis for the sideload key | Outside Pollis's control; the operating systems enforce them. Follow their transitions. |
| Web PKI for api / cdn / verify / pollis.com | ECDSA or RSA certificates | Cloudflare and the issuing CAs | The apps never trust a server with message content or keys (the DS signs nothing a client must believe; content is MLS end to end). Follow the Web PKI's move to ML-DSA. |

## Contingency order

If classical signatures had to be dropped quickly, in this order:

1. **Relay directory and revocation list.** Clients that pin the ML-DSA key already refuse an
   envelope whose ML-DSA signature is missing or wrong, so a forged Ed25519 signature alone
   gets nowhere with them. Rotate or drop the Ed25519 key with the next client release.
2. **Desktop updates.** Gate installs on the binaries tree (above) in a desktop release.
3. **Mobile OTA.** Pause OTA publishing; ship JS through store builds until a post-quantum
   verifier exists.
4. **Relay hop TLS.** Bind the hop to its ML-DSA descriptor key.
5. **Everything owned by outside parties** follows their own transitions.

## Tests

- `pollis-relay/src/envelope.rs` (unit) and `infra/relay-hydra/test/envelope.test.mjs`: once
  the ML-DSA-44 key is pinned, an envelope without the ML-DSA signature, with a wrong one, with
  one over different bytes, or with the Ed25519 signature copied into the ML-DSA field is
  refused, and so is an Ed25519-sized key where the ML-DSA-44 key belongs. A valid ML-DSA
  signature never excuses a bad Ed25519 one. A verifier pinning only Ed25519 (every shipped
  build) accepts both old and dual-signed envelopes.
- `pollis-relay/tests/envelope_interop.rs`: an envelope signed by the reconciler's Node code
  verifies under RustCrypto's ML-DSA-44, through the relay's next-hop verifier.
- `pq_signatures_only` tests: an Ed25519-signed KeyPackage never joins a `0x0052` group
  (`pollis-core/src/commands/mls/tests.rs`), an Ed25519-sized account key or certificate
  never certifies a device (`pollis-device-cert`), and an Ed25519-sized signature never
  authenticates a DS request (`pollis-delivery/src/auth.rs`). The transparency log's
  `ed25519_sized_key_and_signature_are_rejected` (`verifiable-log/src/sth.rs`) and the relay
  handshake's `swapped_classic_leaf_key_rejected` (`pollis-relay/src/proto.rs`) already pinned
  the same for those paths.

## Rolling out the relay directory's ML-DSA-44 signature

1. Mint: `infra/relay-hydra/scripts/mint-mldsa-signing-key.sh` (owner; SSM SecureString
   `<prefix>/signing-key-mldsa44`; prints the public key). From its next run the reconciler
   signs both artifacts with both keys (`infra/relay-hydra/reconciler/envelope.mjs`).
2. Check the live artifacts carry both signatures:
   `node infra/relay-hydra/scripts/verify-directory.mjs <url> <ed25519 key> <ml-dsa key>`.
3. Set terraform `relay_directory_mldsa_key_b64` (relays then require both), and the GitHub
   secret and variable `POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY` (the next desktop release requires
   both; `rebuild-verify.yml` reads the variable). Builds without it keep checking Ed25519 only.
