# Pollis Security Whitepaper

**Audience:** independent security auditors evaluating the protocol design and the flows around it.
**Scope:** the desktop and mobile clients built from this repository (`pollis-core` behind a Tauri or React Native shell), the Delivery Service (`pollis-delivery`), the remote services (Turso, Cloudflare R2, LiveKit, Resend, Expo push, and the Discord relay a group admin can use to move a server in, §6.12), and the trust boundaries between them. Covers cryptographic protocol design, key custody, identity, group membership, and every path that moves plaintext or key material across a trust boundary. Web-app concerns (XSS, CSP, SOP) are out of scope.
**Status:** authoritative for cryptographic claims. `ARCHITECTURE.md` and `.codesight/wiki/` are authoritative for implementation detail; where they disagree with this document on a cryptographic claim, this document wins.

---

## 1. Trust Model

### 1.1 Boundaries

| Trusted | Untrusted |
|---|---|
| The user's device | The network, on every path |
| The device keystore: the OS keychain (Keychain / Secret Service / Credential Manager) where one exists, otherwise a weaker machine-bound encrypted file (§3.5) | Turso (libSQL), the remote relational database |
| The signed application binary at the version the user installed | Cloudflare R2, object storage for attachments |
| The local SQLCipher database, encrypted at rest on every platform; the crypto provider differs per platform (§7.0) | LiveKit, the SFU and realtime-event channel |
| The user-held Secret Key (shown once, stored offline) | Resend, which carries OTP email |
| The user-held PIN | Expo / APNs / FCM, which carry mobile push |
| `accounts.json`, the local index of accounts signed in on this device (§1.1.1) | The Delivery Service (`pollis-delivery`): the only party holding the database credential, and the broker for the Resend, R2, LiveKit and Expo credentials (§4, §8, §9.3, §10.1) |
| — | Anyone holding a copy of `accounts.json` or the keystore but not the PIN |

The operators of the Pollis services also build and ship the app. As with Signal Desktop or WhatsApp Desktop, the binary is trusted at install time, and from then on the protocol defends against the server side of the same operator. Two mechanisms back binary integrity.

**Platform code-signing.** Apple Developer ID plus notarization on macOS; Azure Trusted Signing on Windows (`.codesight/wiki/windows-signing.md`). The updater checks the OS-native signature on every downloaded installer before launch (Gatekeeper, Authenticode), so an installer tampered with in transit does not install.

**Binary transparency.** Code-signing proves only that the holder of Pollis's key produced some bytes. The binaries log makes the set of bytes Pollis has published for each release public and append-only, so a targeted per-user build is either logged permanently or visibly absent. Design: `docs/verifiable-builds-design.md`.

- Each release's pre-signature payload hash and signed-artifact hash, plus the pinned build recipe, are appended to a third ML-DSA-44-signed Merkle tree at `https://verify.pollis.com/v1/binaries`, beside the commit-log and account-key trees (§6.9). It has its own STH context (`pollis-verifiable-log:sth:v2:binaries`), so its heads cannot be replayed as either other tree's.
- `pollis-verify release https://verify.pollis.com <tag>` checks that every artifact for a tag is included, trusting only the pinned log key. The Security page has an in-app "Verify this build" check that does the same for the running binary.
- **Linux AppImage payload: reproducible, and checked.** The toolchain is pinned, absolute build paths are remapped, and `SOURCE_DATE_EPOCH` comes from the tag commit. `.github/workflows/rebuild-verify.yml` rebuilds the payload from public source after every desktop release and asserts the hash matches the logged leaf, trusting only the pinned key. At `v1.8.4` the rebuild matched the logged payload `1a4213a1…` exactly.
  - Bound: reproduction needs the same build path, because `--remap-path-prefix` is a rustc flag and does not reach C/C++ built through `cc-rs`.
  - Every compile-time input (`option_env!` in `pollis-core/src/config.rs`) is a public endpoint URL or public verification key. The client bakes no credential, so a party with no secrets can reproduce the payload from the published recipe. `scripts/check-build-recipe.py` fails CI if the release job, the rebuilder and `config.rs` disagree on that recipe.
- **macOS and Windows: recomputable.** The logged payload digest is the shipped `.dmg` / `.exe` with per-signing material removed: on macOS the stapled notarization ticket, each Mach-O code signature and the `_CodeSignature` manifests; on Windows the Authenticode certificate table and the PE checksum, stripped from every executable in the installer (#750). Anyone with the public artifact can apply the same normalization and compare with the log. This is the usual reproducible-builds treatment of signatures (cf. F-Droid). The signing/notarization wrapper is non-reproducible by construction; it is logged and bound to the payload.
- **Independent anchor.** Every installer and updater bundle also carries a keyless SLSA v1 build-provenance attestation (`actions/attest-build-provenance`) and a cosign signature, both recorded in the public Rekor log and bound to Pollis's GitHub Actions OIDC identity. They are published on `cdn.pollis.com`, the attestation at the `provenance_uri` each binaries-log leaf records. `cosign verify-blob` or a SLSA verifier confirms the bytes came from the pinned release workflow with no Pollis-held key on the path. This proves provenance, not reproducibility.

#### 1.1.1 `accounts.json`

The one client-side store that is neither encrypted nor machine-bound.

**Contents, per account:** the opaque `user_id` (a 128-bit ULID), the `username` and `avatar_url` (which every peer already sees), and `last_seen`; plus one top-level `last_active_user`. Nothing else.

**Protection:** file permissions only. Since #1000 it is created through `pollis-core/src/private_fs.rs` (0600, in a 0700 directory) on unix; on Windows it inherits the profile directory's ACL. A same-UID attacker or a full-disk image reads it regardless, but both already have the keystore, which is worth far more.

**Why that is acceptable:** it holds no secret and no PII, an argument that does not depend on the mode. A reader learns that the machine has accounts and their opaque ids, not who owns them. The file exists for bootstrap: it is the only store readable before unlock (local DB closed, no signer, no session), and `get_session` / `get_unlock_state` need a `user_id` before any credential exists.

**The login email is not in it (#997).** It lives in the per-user keystore slot `login_email_{user_id}`, under the keystore's own protection (the OS keychain or the sealed file). Unlike the account identity key and the DB key it is not also wrapped under the PIN, because it has to be readable before unlock. Pre-unlock email → `user_id` resolution still works because the keystore is readable then (`device_id_{user_id}` is already read at that point). Masking and hashing were rejected: the resolution is a case-insensitive equality test, so masked addresses at a shared domain collide, and email is low-entropy enough that a hash adds confirmation-resistance, not secrecy.

An install older than #997 still has the address in its file. The first launch on a newer build writes it to the keystore and only then rewrites the file without it, and erases nothing unless every address was moved. An interrupted migration retries next launch. Nothing ever sets the field again.

Corrupt-index snapshots (`accounts.bad-<unix-ms>.json`) have the same contents and permissions and are pruned to the newest three on the next good write. A snapshot of a pre-migration file still carries the old address; the prune bounds how many such copies survive.

### 1.2 What the server can and cannot see

**The Delivery Service** is the only client-facing server for data (§8). It sees everything Turso stores, plus live request metadata: the authenticated user and device on every signed request (`X-Pollis-User` / `X-Pollis-Device`, `pollis-delivery/src/auth.rs`). It does **not** see the client IP: the Cloudflare edge does, and the DS Worker's Durable Object strips every IP-bearing header and forwards only a keyed hash of it, which the DS hashes again under a per-process key for rate limiting (`docs/metadata-retention-policy.md` §3). The edge provider, and its account administrators through its security dashboards, can still see client IPs unless the client connects through the relay overlay (below).

**Turso** holds metadata in plaintext:
- user records (id, email, username, avatar URL);
- the social graph: group membership, secret-channel membership, DM membership, blocks;
- group roles: their names and who holds them;
- reactions: who reacted to which message with which emoji. So that the author can be notified, the reactor's app also names the author to the DS, which keeps that with the notification handle (7 days, below);
- conversation metadata: timestamps, MLS commit and Welcome timing, key-package availability;
- device registration (cert blobs, `mls_signature_pub`, `mls_signature_pub_pq`), push tokens, and `security_event` rows.

Turso sees only the Delivery Service's connections. Since #987 no client connects to it (§8).

Turso cannot recover message plaintext, any private key, MLS group state or secrets, or attachment plaintext. The account identity key exists server-side only inside the `account_recovery` blob, wrapped under the user's Secret Key, which is never sent (§5.2). Attachments are encrypted on the device before upload, and any of their key material Turso holds is sealed under keys it never has (§9.1).

**Metadata minimization** (design and threat model: `docs/metadata-minimization-design.md`):

- **Sealed sender.** Every `message_envelope` row, of every kind (message, edit, deletion, receipt), stores a non-identifying sentinel with `sealed = 1` instead of the sender; the schema rewrites any other value (migration `000065`). Recipients attribute each message from the MLS-authenticated `{user_id}:{device_id}` credential inside the ciphertext (§2.3, §6.6). Stored rows carry no sender, so a breach, subpoena or dump of `message_envelope` does not show who sent what.
- **Size padding.** Text plaintext is padded to PADMÉ buckets (≈12% worst-case overhead, 256 B floor) inside the MLS ciphertext (`pollis-core/src/commands/messages/framing.rs`).
- **Signalling minimization.** See LiveKit below.

Visible to any store-and-forward server: which conversations exist, roughly how many members each has, and when they are active. Membership rows are keyed by `user_id`.

**Network address.** An opt-in relay overlay (`docs/relay-overlay-design.md` §13; #455, #813) routes the client through relays listed in a signed directory; when it connects through a relay, the first-party services do not see its IP. It is off by default; the user turns it on in Settings. Pollis claims no anonymity.

**Post-quantum.** Group traffic uses a hybrid X25519 + ML-KEM-768 KEM (#454; §6.1, §6.10), so a recording made today is not decryptable by a future quantum computer. Handing the account identity key to a new device or bot host is hybrid the same way (#2314, §5.1). Account identity keys, device certs, DS request auth, transparency-log tree heads and every MLS leaf sign with ML-DSA-44 (#668, #669). Groups created before the PQ suite ran classic until they migrated, and traffic sealed before that boundary stays classically sealed.

**LiveKit** sees realtime data-channel events (`new_message`, `membership_changed`, `enrollment_requested`, `typing`, voice presence, and the pings to a user's own inbox room for a mention, a reaction, an invite, a DM request or a call). These are JSON signalling, not message content, and are not encrypted at the application layer. An inbox ping names the person it comes from, because the recipient's app shows it; a reaction's also carries the emoji.
- `new_message` is a bare conversation-routing ping with no sender; the recipient attributes the message from the decrypted MLS credential (§6.6).
- `typing` and `voice_joined` / `voice_left` carry no `user_id` / `username` / `display_name`; recipients attribute them from the publishing participant (#836).
- Room names are opaque per-conversation pseudonyms derived server-side (#828, `pollis-delivery/src/room_id.rs`), and participant identities are per-room encrypted handles with no username in the JWT (#836, `participant_id.rs`). The SFU cannot map a participant to an account or link one account across rooms. It can count participants in a room and recognise a returning participant within one room. 1:1 call rooms (`call-<ulid>`) are per-call.
- Voice audio is frame-encrypted with AES-128-GCM before it leaves the device (§10.2). LiveKit sees RTP routing metadata, not audio.
- Each join reports the LiveKit SDK name and version, protocol and capability numbers, and the OS name and version. It does not report the device's hardware model: the Rust SDK collects one with no option to stop it, so the workspace replaces the crate it reads it from with a stand-in that reports nothing (#1320, `patches/device-info`; held by `pollis-core/tests/livekit_join_sends_no_device_model.rs`). The mobile JS SDK sends the SDK, protocol and OS name only.

For attachments, **R2** sees opaque AEAD ciphertext under names that carry no key material (§9.2). It never sees their plaintext or any key that opens them.

**Resend** sees an email address and a 6-digit OTP in plaintext while delivering the message.

**Push (mobile only).** The DS sends push notifications through Expo, which hands them to APNs/FCM (`pollis-delivery/src/push.rs`). Desktop registers no push token. Each push carries at most a fixed title and body, and a `data` blob containing only an opaque handle `h`: 128 random bits, minted fresh per recipient per notification (#1122, #1157). The app trades `h` for what the notification is about (the conversation, the kind of notification and, for a reaction, the message, the emoji and who reacted) over its own signed channel (`POST /v1/push/resolve`, or `POST /v1/push/fetch`, which in the same request returns that conversation's waiting envelopes to the signing device, #1804), which answers only the user it was minted for. The DS keeps the handle mapping for `PUSH_HANDLE_TTL_DAYS` (7). Expo, Apple and Google therefore see the device token, the notification time, and an unlinkable handle, but not the conversation, sender or content. When the user reads a conversation on any client, the DS sends their devices a silent push whose `data` is only the list of those same handles, so the phones can clear them from the tray (#1508); the providers learn that those notifications were read, and the DS records that the conversation was read (as the read-receipt envelope already tells it).

---

## 2. Identity Layers

Pollis has three nested identities. The rest of the document depends on keeping them apart.

### 2.1 Account identity (per user)

A long-lived **ML-DSA-44** keypair (FIPS 204), generated on the device that completes signup (`pollis-core/src/commands/account_identity.rs::generate_account_identity_material`); it was Ed25519 until #668. The public half is published to `users.account_id_pub` (BLOB, 1312 bytes). The private half is stored as its 32-byte seed, the same size as the old Ed25519 private key, so every slot that holds, wraps or transports it (§3.2, §5.1, §5.2) kept its size. It exists in exactly two places:

1. On the user's enrolled devices, only as ciphertext in the keystore slot `account_id_key_wrapped_{user_id}` (§3).
2. On the server, only as ciphertext in `account_recovery`, wrapped under a key derived from the user's Secret Key, which the server never sees.

When `users.account_id_pub` rotates (`reset_identity`), `users.identity_version` increments. A device whose local private key no longer derives the published key is marked superseded on its next sign-in and must re-enrol (`auth.rs::reconcile_account_identity`, `account_identity.rs::mark_account_identity_superseded`). It is not wiped: the server's claim is unauthenticated and a wipe is irreversible. The old key is deleted only when an approval or Secret Key recovery installs a seed that matches the published key (`adopt_recovered_account_identity`).

### 2.2 Device identity (per device per user)

Each device gets a stable ULID `device_id` on first sign-in (`auth.rs::register_device`), stored in the keystore at `device_id_{user_id}`. It also generates one stable MLS signing keypair **per signature scheme** (`pollis-core/src/commands/mls/device.rs`): ML-DSA-44 for the current suite's leaves and Ed25519 for the classic suite's. #669 retired the classic suite, so nothing mints an Ed25519 leaf any more. The Ed25519 key is still generated, published and certified, because the scheme decides which stored key verifies a leaf and a group persisted under an older code point must stay readable. A device that only ever ran a pre-#668 build has just the Ed25519 key, in the legacy unsuffixed `mls_kv` row, which is still read.

Public halves are stored locally in `mls_kv` and remotely in `user_device.mls_signature_pub` (Ed25519) and `user_device.mls_signature_pub_pq` (ML-DSA-44, nullable, migration `000011_device_pq_signature_pub.sql`).

The ML-DSA-44 key is also the device's DS request-auth key. Every DS request is signed with it and verified against `user_device.mls_signature_pub_pq` (`pollis-core/src/commands/mls/ds_client.rs`, `pollis-delivery/src/auth.rs`). The `X-Pollis-Signature` header is base64 of a 2420-byte signature, about 3228 characters.

Both device public keys are cross-signed by the account identity key in **one** signature, the `device_cert`: ML-DSA-44 over a domain-separated, length-prefixed payload binding `device_id`, both device public keys, the `identity_version` at issuance, and the issuance time (`pollis-device-cert/src/lib.rs::device_cert_signed_payload`, domain `pollis-device-cert-v2\0`; format in §5.3). Certifying both keys at once means no leaf key is ever in use uncertified. Other clients use the cert to decide whether to admit a leaf into an MLS group.

### 2.3 MLS leaf identity (per device per group)

Each device's signing key populates a `BasicCredential` (RFC 9420 §5.3) whose content is the UTF-8 string `{user_id}:{device_id}` (`pollis-core/src/commands/mls/provider.rs::make_credential`). One credential covers every KeyPackage and leaf node the device produces in any group, so one `device_cert` covers the device's whole MLS surface.

---

## 3. PIN-Wrapped Key Storage

The PIN is a device-local unlock factor, not a server credential. It never leaves the device and the server has no record of it.

### 3.1 KDF and AEAD choices

Source: `pollis-core/src/commands/pin.rs`.

- **PIN format:** 4 ASCII digits (`validate_pin`), about 13 bits.
- **KDF:** Argon2id (RFC 9106), `argon2` 0.5, version 0x13, `m_cost = 64 MiB`, `t_cost = 3`, `p_cost = 1`, 32-byte output. About 250 ms on a mid-range Apple-silicon or Ryzen 5 machine, above the OWASP 2024 minimum (m=19 MiB, t=2). Parameters are stored in the `pin_meta_{user_id}` blob, so they can change on any re-wrap without a migration.
- **Salt:** 16 bytes from `OsRng`, fresh per user per re-wrap.
- **AEAD:** XChaCha20-Poly1305 (`chacha20poly1305` 0.10) with 24-byte random nonces, chosen over AES-256-GCM because random 24-byte nonces remove nonce-reuse risk.

### 3.2 Wrapped material

Three slots sit under the PIN-derived KEK:

- `pin_meta_{user_id}`: the fixed plaintext `b"pollis-pin-ok\0\0\0"` under the KEK. A wrong PIN fails on this 16-byte blob, so rejecting it costs one Argon2 evaluation, not three.
- `db_key_wrapped_{user_id}`: 32 random bytes, the SQLCipher key for `pollis_{user_id}.db`.
- `account_id_key_wrapped_{user_id}`: the 32-byte ML-DSA-44 seed (§2.1).

`pin_meta` also stores `failed_attempts` (u32 BE) and `last_attempt_unix` (u64 BE) outside the AEAD. They are not secret: the relevant attacker already has keystore read access and can count attempts themselves.

### 3.3 Lockout

`MAX_FAILED_ATTEMPTS = 10`. The 10th wrong PIN deletes all three slots (`pin.rs::nuke_wrapped`), and with them the biometric-unlock slots (§3.9) and the notification escrow (§3.8). The SQLCipher file and its WAL/SHM are left on disk but are unreadable, because their key is gone. The server-side account is untouched. The device is now equivalent to a new one and must re-enrol by Secret Key (§5.2) or by another device's approval (§5.1).

There is no time-based backoff. Against offline brute force the defence is ~250 ms of Argon2id per guess plus the 10-attempt ceiling; for attempts through the UI, the ceiling is the rate limit.

### 3.4 Key custody at rest

After PIN setup, `db_key` and `account_id_key` exist on disk only inside AEAD ciphertext, with one mobile exception: the notification key escrow (§3.8). In process they live in `Zeroizing<Vec<u8>>` (`AppState.unlock`) and are scrubbed on drop. `lock()` drops the unlock state and closes the SQLCipher handle, returning to "needs PIN" without signing out.

### 3.5 Where the wrapped blobs physically sit (#882)

The keystore backend is chosen at runtime, once per process, and fixed for that process (a store split across two backends is worse than either):

1. **OS keychain** (macOS Keychain, Windows Credential Manager, Linux Secret Service) wherever one answers a read probe. Preferred, except that an install whose keys already live in the encrypted file stays there (#950), so it is not treated as a new device.
2. **Machine-bound encrypted file** (`keystore.pks`) where none answers, typically a headless server reached over SSH.

The file is AES-256-GCM under `HKDF-SHA256(ikm = machine ID, salt = fresh 16 bytes per write)`. The machine ID is `/etc/machine-id` or `/var/lib/dbus/machine-id` (Linux), IOPlatformUUID (macOS) or MachineGuid (Windows): a 128-bit host-unique value that does not travel with a copy of the data directory. HKDF rather than Argon2id because the input is already high-entropy; the memory-hard cost is on the PIN (§3.1). With no machine ID available the keystore errors and names `POLLIS_KEYSTORE_MACHINE_ID` instead of falling back to a constant.

**Defends against** the file leaving the machine: a home-directory backup, an `scp` of the data dir, a synced folder, a container image built over a live data dir, a resold disk read on other hardware.

**Does not defend against:**
- A local attacker with the **same UID**, who can derive whatever the process derives. Only the OS keychain raises that bar, which is why it stays preferred.
- A **full-disk image or VM snapshot**, which includes the world-readable `/etc/machine-id`.
- **Forensic recovery** of pre-migration plaintext blocks. The migration replaces the file atomically but cannot securely erase the old inode on a modern SSD or CoW filesystem.

The PIN layer and the machine layer cover each other's gaps. The PIN alone is weak against an exfiltrated file (10⁴ candidates, about 40 minutes single-core at ~250 ms each). The machine binding alone is weak against a same-UID attacker. Together the attacker needs both the host identity and the PIN.

The PIN is not mixed into the file KEK. It cannot be: the keystore is read before any PIN exists (boot reads `pin_meta_{uid}` to choose between "enter PIN" and "set PIN", and `device_id_{uid}`). It also need not be, because the secrets inside are already PIN-wrapped.

Mobile uses the same file format, sealed under a key held by the Android Keystore or iOS Keychain.

**Bot hosts (#1182)** start with nobody present, so they have no PIN layer. A host keeps one keystore slot per bot (`bot_installation_<bot id>`, `pollis-core/src/commands/bots/unattended.rs`) holding the bot's account seed and its local-DB key, sealed by the backend above and by nothing else. Such a host resists a copied disk or volume (and, with the OS keychain, more), but not a same-UID local attacker or a full-disk image. Only the pairing path writes that slot, after the server confirms the account is a bot, and the unattended start refuses any account with a PIN, without a slot, or not reported as a bot, so a person's account never runs this way.

### 3.6 Migrating an existing plaintext keystore

Installs older than #882 have a plaintext keystore. It stays readable (locking a user out of their identity key is unrecoverable), and the first read or write re-encrypts it in place via tempfile + fsync + rename. Encoding completes before the old file is touched, so an interruption leaves either the whole old file or the whole new one.

A file that fails to decrypt, or decrypts but fails to parse, is never rewritten, moved aside, or treated as empty: those bytes are someone's identity key. The keystore reports a stable error and the only way to start over is the user's explicit "wipe this computer".

#950 also renamed `dev-keystore.json` to `keystore.pks`. The rename runs as write-new, read-back, unlink-old, so an interruption leaves both files, never neither, and the next start finishes it.

### 3.7 Comparable systems

- **Signal Desktop** encrypts its SQLCipher store with a random key held in the OS keystore, with no user factor. Pollis adds the PIN: cloning the keystore without the PIN does not decrypt local data. This is closer to iOS message-cache protection. On mobile with rich notifications on (§3.8), Pollis has Signal's model instead.
- **1Password / Bitwarden** use Argon2id with similar parameters, but over a high-entropy master password. Pollis has a 4-digit PIN; the 10-attempt wipe is what closes that gap.
- **WhatsApp Desktop** keeps its database key on disk with no user factor, like Pollis before PIN. Legacy unwrapped slots are now read only to wrap them at `set_pin`.

### 3.8 The notification key escrow (mobile only, #1599)

Source: `pollis-core/src/notify/escrow.rs`.

A rich notification ("Alice: are we shipping today?") is built on the phone. A Notification Service Extension (iOS) or an FCM data-push handler (Android) wakes up, fetches the envelope, decrypts it and stores it, all without the user present. That process has no PIN, and §3.2 puts the database key only under the PIN. So while the user's **Notification content** setting is *Name and message* (the default) or *Name only*, the app also keeps an **unwrapped copy of `db_key`** in the device keystore, slot `notify_db_key_{user_id}`. On iOS that keystore is the `keystore.pks` file sealed by the Keychain KEK (`AfterFirstUnlockThisDeviceOnly`, shared with the extension through the `com.pollis.shared` access group). On Android it is the same file sealed by the Android Keystore.

**What changes.** With the escrow present, the PIN no longer stands between the local database and anyone who can run code as the app on the device after its first unlock, or who holds a copy of both the keystore file and the OS-held KEK. That is Signal's and WhatsApp's model: the OS sandbox and device encryption protect the data, and the in-app lock is a UI lock. A stolen phone that has been powered off, or never unlocked since boot, still yields nothing, because the KEK is unavailable before first unlock. The escrow never leaves the device (`ThisDeviceOnly`, excluded from backup). The account identity key (`account_id_key`) is never escrowed, so the extension cannot sign as the account, cross-sign a device, or recover anything. It can read, decrypt and acknowledge envelopes, which needs only the device key inside the database. On Android a background job uses the escrow the same way to send messages the user had already sent when the app was closed or locked (#2590); with *Nothing* set they go out at the next unlock.

**What does not change.** Desktop never escrows (`escrow_supported()` is false off iOS and Android; pinned by `desktop_never_escrows`). Setting **Nothing** deletes the escrow and restores the §3.4 property exactly. Notifications then show today's generic text.

**Lifecycle.** The escrow is written at unlock and set-PIN when the setting allows it, and by the setting itself. It is deleted by the setting *Nothing*, every logout, account deletion, "wipe this device", and the PIN-lockout nuke (§3.3). Each trigger is tested (`src-tauri/tests/flows/rich_push.rs`, `notify::escrow` unit tests). An install upgraded to this build gets no escrow until its first unlock, so until then its notifications stay generic.

**The extension cannot hurt the database.** It opens the existing file read-write but never creates or wipes it, and the only schema it ever adds is tables, indexes and triggers of the current schema that are not there yet; it never alters or drops an existing table (`LocalDb::open_existing_for_user_in`). A stale escrow is reported as `decrypt` and the file is left alone. The extension also never mints a keystore KEK, and no process mints one while a sealed keystore exists. The KEK is copied into the shared access group, and the app-only item is kept so a build without the entitlement still opens the keystore. Every MLS-mutating step in either process holds an exclusive `flock` on `<data_dir>/state.lock` (§6.6), so the app and the extension cannot roll each other's group state back.

### 3.9 Biometric unlock (mobile only, #1685)

Source: `pollis-core/src/commands/device_unlock.rs`, `mobile/lib/deviceUnlock.ts`.

An opt-in convenience, off by default: Face ID, Touch ID or a Class 3 fingerprint stands in for *typing the PIN at unlock*. Every user still has a PIN, and it stays the only factor for linking a device, approving a history copy and changing the PIN. Unlocking the phone never unlocks Pollis; the phone passcode is not accepted anywhere.

**Construction.** Turning it on needs the PIN (typed for it, or typed to unlock within the last five minutes, once). Core then draws a random 32-byte device unlock key and writes the same `db_key` and `account_id_key` wrapped under it (XChaCha20-Poly1305, as §3.2), next to a verifier. The PIN slots are untouched and a PIN change re-wraps nothing. The app stores the device key behind biometrics: on iOS a Keychain item with `.biometryCurrentSet` and `WhenPasscodeSetThisDeviceOnly`, in an app-only access group the Notification Service Extension is not entitled to (never the shared group of §3.8); on Android an Android Keystore key that needs a strong (Class 3) biometric for every use, through a `CryptoObject`. Both are invalidated when biometrics are re-enrolled, so someone who knows only the phone passcode cannot enrol their own face and get in; the user types the PIN once and it re-arms.

**What it does not change.** A biometric read that fails or is cancelled costs no PIN attempt and is not counted; a successful one forgives none. The 10th wrong PIN deletes these slots with the PIN's (§3.3). A biometric unlock ends in the same unlock path as the PIN, so it refreshes the notification escrow (§3.8) exactly as a PIN unlock would, no more. The slots are deleted with the PIN slots by "delete data" sign-out, account deletion, "wipe this device" and recovery. Desktop does not offer it: the OS keychain backend it uses cannot attach biometric access control to an item, and Linux and Windows have no equivalent.

### 3.10 Sharing into Pollis (mobile only, #2100)

Other apps' share sheets list Pollis as an app only. Pollis gives the operating system no contacts, groups or conversations to suggest there: the iOS share extension declares no messaging intent, and the Android app publishes no share targets or shortcuts.

**iOS.** The share extension is its own process, so it unlocks its own session. With the PIN it uses the same attempt counter as the app (§3.3): a wrong PIN there counts toward the same ten, and the tenth deletes the same slots. With biometrics it reads the device unlock key (§3.9), which needs a biometric match for every read. To read that key, the share extension's entitlements include the app-only keychain group, because a user is present when it runs. The Notification Service Extension still does not get that group. The share extension never reads the notification escrow (§3.8). It opens the database exactly as that extension does (§3.8), and it holds the cross-process lock for each MLS step (§6.6). It closes the database and releases the lock when the sharing app leaves the screen, and again when it finishes. A shared file is copied into the extension's own temporary directory, not the App Group container. It is stored in the encrypted local database before anything is sent, and the copy is deleted then, or when the share is cancelled.

**Android.** The app copies what was shared into its private cache while Android grants read access. It accepts only content URIs from other apps' providers, never a file path or one of its own providers. The copies are deleted once the share is stored, cancelled or a day old, and at sign-out. The share target is turned off while nobody is signed in.

**Sending.** Each chosen chat gets an ordinary message, sealed under that chat's keys, and a Vault copy is sealed under the Vault's keys. Their files are encrypted and stored exactly as any attachment is (§9.1). Nothing on the wire tells a shared message from a typed one.

---

## 4. Authentication Flow (OTP)

Source: `pollis-delivery/src/otp.rs` (the OTP machinery) and `pollis-core/src/commands/auth.rs::request_otp`, `verify_otp` (thin clients).

The OTP proves control of an email address and nothing else. It is not the unlock factor (the PIN) or the recovery factor (the Secret Key).

- Generated, stored, verified and emailed by the **DS**. The client calls `POST /v1/auth/request-otp` and `POST /v1/auth/verify-otp` and only ever handles a code the user typed.
- 6 digits from `OsRng` (`gen_range(0..1_000_000u32)`), zero-padded.
- Stored in DS memory as `SHA-256(salt ‖ code)` with a fresh 16-byte salt. TTL 10 minutes; deleted on first successful verification. Compared in constant time (`otp.rs::constant_time_eq`).
- Sent by the DS to `api.resend.com` using `RESEND_API_KEY` from the DS environment. The client holds no Resend key.
- **Throttling** (`OtpConfig`), per mailbox. The limits are held in the DS database (`otp_mailbox`) under an HMAC-SHA256 of the address keyed by a DS-held secret, never the address itself, so neither a fresh `request-otp` nor a DS restart resets them. Each decision is one SQL statement:
  - 30 s between sends to one address;
  - at most 3 codes per TTL window;
  - after 5 wrong codes the mailbox gets one more guess: a 6th wrong code means the mailbox, not just the code, is locked for 15 minutes, and every outstanding code is dropped.
  - Codes accumulate rather than replace, so requesting a new code does not invalidate one the user is about to type.
  - A per-client-IP window (`pollis-delivery/src/ratelimit.rs`) covers the many-addresses case. See §11.1.

OTP is used in two places:
1. **Signup** (no `users` row yet). `verify_otp` creates the row, generates the ML-DSA-44 account identity and a Secret Key, and seeds `AppState.unlock`. The PIN-create screen that follows is what persists that material, as ciphertext under the PIN KEK.
2. **Soft recovery** (`reset_identity_and_recover`, §11.5), which requires the OTP plus a constant-time match of the typed email against `users.email`.

Returning users on an enrolled device skip OTP and enter their PIN against `pin_meta_{user_id}`. Rationale: `.codesight/wiki/pin-design.md`.

---

## 5. Multi-Device Enrollment

A user with an existing `account_id_pub` adds a device in one of two ways (the approval path also has a QR variant, §5.1a). Both end with the new device holding the account identity private key, having published a `device_cert` and `KeyPackage`s, and having joined every existing MLS group by external commit. Both tiers (desktop and mobile) can be either side.

### 5.1 Approval path (in-band, sibling-device-mediated)

Source: `pollis-core/src/commands/device_enrollment.rs`.

1. The new device generates an **ephemeral X25519 keypair** (`x25519-dalek` 2.x) and an **ephemeral ML-KEM-768 keypair** (FIPS 203, the `ml-kem` crate history transfer uses; #2314). The private halves live only in memory (`AppState.enrollment_ephemeral_keys`); restarting the app forfeits the request. Its `request_id` is `<ULID>-PQ1-<c>`, where `c` is 120 bits of `SHA-256("pollis-enrollment-pq-commit-v1" ‖ len‖x25519_pub ‖ len‖mlkem_pub)` in Crockford base32: the id advertises, and commits to, the ML-KEM key.
2. It **derives** an 8-character verification code (SAS) from its ephemeral public key: `HKDF-SHA256(salt = "pollis-enrollment-sas-salt-v1" ‖ len‖request_id ‖ len‖user_id ‖ len‖created_at, ikm = ephemeral_pub, info = "pollis-enrollment-sas-v1")`, 5 bits per character onto the Crockford base32 alphabet, 40 bits. Lengths are 4-byte big-endian, so the encoding is injective. The code is not secret; the server can compute it. It is displayed on the new device.
3. It writes a `device_enrollment_request` row (ephemeral public keys, code, `pending`, 10-minute TTL) through a session-gated DS endpoint (`/v1/auth/enrollment-request`), since it has no signing key yet. The **DS** then sends `enrollment_requested` to the user's inbox room so online siblings see it at once; an offline sibling picks it up on its next login.
4. The sibling shows an **empty input**. The user reads the code off the new device and types it. The sibling re-derives the code from the ephemeral public key it fetched itself and compares in constant time (#1096). It never shows or trusts the DS's stored copy.
5. Because the code binds `request_id`, the sibling knows whether the request advertised an ML-KEM key. If it did, the served ML-KEM key must match the commitment, or the sibling refuses (a stripped or substituted key is an altered request, not a reason to fall back). It then encapsulates to the ML-KEM key and does an ephemeral X25519 exchange, refusing a non-contributory (low-order) result (`pollis-core/src/commands/seed_handover.rs`). The wrap key is `HKDF-SHA256(ikm = ss_mlkem ‖ ss_x25519, info = "pollis-enrollment-wrap-v2-hybrid" ‖ SHA-256(transcript))`, where the length-prefixed transcript is the domain, `request_id`, both requester public keys, the approver's X25519 key and the ML-KEM ciphertext. AES-256-GCM (12-byte random nonce, the version byte as AAD) wraps the 32-byte ML-DSA-44 seed. The blob is `0x02 ‖ approver_pub ‖ mlkem_ct ‖ nonce ‖ ciphertext+tag`, 1181 bytes; it stays sealed unless both X25519 and ML-KEM-768 are broken. A request from an app that predates #2314 carries a plain ULID and no ML-KEM key; it gets the format such an app opens, X25519 alone: `HKDF-SHA256(ikm = ECDH, info = "pollis-enrollment-wrap-v1" ‖ requester_pub ‖ approver_pub)`, blob `approver_pub ‖ nonce ‖ ciphertext+tag`, 92 bytes. Likewise an approver that predates it wraps every request that way, and a current requester opens it. It is written through `POST /v1/enrollment/approve`, which flips the status to `approved` and is bound server-side to the signer's own account. A `security_event` of kind `device_enrolled` (`via=approval,approver={device_id}`) is recorded.
6. The new device's `poll_enrollment_status` sees `approved`, unwraps with its in-memory private keys, and checks that the seed's public half equals the published `account_id_pub` (a successful AEAD open only says the blob was sealed to this device). The seed and a fresh `db_key` populate `AppState.unlock`; PIN-create follows.
7. `finalize_device_enrollment` publishes the new device's `device_cert`, 5 one-time `KeyPackage`s and one last-resort `KeyPackage` (#1571), then external-joins every group, secret channel and DM the user belongs to (§6.4).

This is one-shot ECDH-then-AEAD, not an authenticated key exchange: nothing signs the approver's ephemeral key with the long-term account key. Authentication rests on the human comparison:

- Because the code is a function of the ephemeral public key (#793), an attacker who can write Turso and swaps in their own key changes the code the approver derives, and the two screens disagree.
- Because the approver shows an empty input and compares against its own derivation (#1096), the comparison is actually performed.
- The ML-KEM key is bound the same way: it is committed to in `request_id`, which the code covers, so substituting or stripping it needs a different `request_id` and therefore a different code.
- Finding a substitute keypair that yields the same code costs ~2^40 keygens. The per-request salt makes that work per request, inside the 10-minute TTL, so no precomputed table carries across requests. The 8-character width matters: 6 digits would be ~2^20.

### 5.1a QR device link (approval path without the email OTP)

Source: `pollis-core/src/commands/device_link.rs`, `pollis-delivery/src/links.rs`; full design in `docs/qr-device-link-design.md` (#1207).

An enrolled device shows a QR carrying a fresh 32-byte link token `t`. Creating it requires that device's **PIN** (verified with the unlock attempt counter). The DS stores only `SHA-256(HKDF(t, "pollis-link-claim-v1"))` and sets a 60-second, single-use lifetime; it never sees `t`. The scanning device presents `HKDF(t, "pollis-link-claim-v1")` to claim the link, which mints a **`DeviceLink`-scoped session** that the OTP-only gates refuse (the soft reset, reset-and-recover, establish-identity): it can register this device and file its enrollment request, nothing else. That request carries `HMAC-SHA256(HKDF(t, "pollis-link-mac-v1"), link_id ‖ request_id ‖ new_device_id ‖ ephemeral_pub)` (length-prefixed). The creating device verifies this tag in place of the typed SAS — the DS cannot forge it, so it cannot substitute the ephemeral key, nor the ML-KEM key the tagged `request_id` commits to — and wraps the account key only after an explicit Approve naming the device (security event `via=qr_link`). The trade-off: an unlocked enrolled device plus its PIN suffices to add a device, without the mailbox. Email sign-in remains.

**The other direction (#1361).** The NEW device can instead show the QR: `pollis-link:v2:<link_id>:<ephemeral X25519 public key>`, which carries no secret. A signed-in device scans it and must enter its **PIN** before it sends the device-signed accept, which binds the offer to that account once. The new device collects a **`DeviceOffer`-scoped session** (enrollment-only, refused by the same OTP gates) with a 32-byte poll secret that the QR does not carry and of which the DS holds only the hash. Its enrollment request carries the key from the QR and no tag. The scanner wraps the account key only if that request's key is byte for byte the one it scanned (security event `via=qr_scan`). The QR's `link_id` carries the same ML-KEM commitment as an enrollment `request_id` (#2314), so the scan authenticates the post-quantum key too; the wrap is the hybrid one of §5.1 step 5. The DS therefore cannot substitute the key. Neither can the DS working with someone who photographed the QR, which v1's MAC cannot rule out. The added risk is a user being persuaded to scan an attacker's QR, the known weakness of scan-to-log-in schemes. It is mitigated by the PIN, the scanner's warning, the 120-second, single-accept code, and the device list. Full design and the comparison table are in `docs/qr-device-link-design.md` § v2.

### 5.2 Secret Key recovery path (out-of-band)

Source: `device_enrollment.rs::recover_with_secret_key`, `account_identity.rs::unwrap_recovery_blob`.

The Secret Key is 30 Crockford base32 characters (no I/L/O/U), prefixed `A3-`, dashed every 5 characters: 150 bits.

- **KDF:** HKDF-SHA256, `info = b"pollis-account-key-wrap-v1"`, a per-user 32-byte `OsRng` salt chosen at signup. IKM is the normalized key body (case-folded, dashes and whitespace removed).
- **AEAD:** AES-256-GCM, 12-byte random nonce.
- **Stored row** (`account_recovery`): `salt` (32 B), `nonce` (12 B), `wrapped_key` (48 B: 32 B seed + 16 B tag).

There is no Argon2 here: a 150-bit random secret needs no stretching, which is why it is generated rather than chosen. HKDF derives a uniform 256-bit key from it with a domain-separating `info`.

The key is shown once at signup and once more on `reset_identity`. The app neither stores nor retransmits it. The shape matches 1Password's Secret Key and Apple's iCloud Recovery Key: the operator stores an encrypted backup it cannot open.

### 5.3 Device cross-signing

Cross-signing stops the server from inserting a rogue device into a user's MLS groups by writing a fake `user_device` row.

Source: `account_identity.rs::sign_device_cert`, over the canonical format in the dependency-free `pollis-device-cert` crate, which `pollis-delivery` also uses to re-verify at `POST /v1/auth/publish-device-cert`, so client and server cannot drift. Signed payload:

```
DEVICE_CERT_DOMAIN ("pollis-device-cert-v2\x00", 22 bytes)
|| u8(device_id_len)   || device_id (UTF-8)
|| u16(ed25519_pub_len, BE) || ed25519 device pub (32 bytes)
|| u16(mldsa_pub_len, BE)   || ML-DSA-44 device pub (1312 bytes)
|| u32(identity_version, BE)
|| u64(issued_at, BE)
```

Length prefixes rule out concatenation ambiguity. The NUL-terminated domain separator stops the account key's signature being reinterpreted under another format, and the `v2` bump stops a v1 cert (one device key) being read under the two-key layout. Key lengths take `u16` prefixes because an ML-DSA-44 public key is 1312 bytes; `device_id` keeps `u8` (ULIDs are 26 bytes). Signatures are ML-DSA-44, 2420 bytes.

One function enforces the cert on both sides of every add: `mls/device.rs::IdentityDirectory::leaf_verdict(user, device, leaf_signature_key, scheme)`. Its inputs (`account_id_pub`, and the device row's `device_cert`, `cert_issued_at`, `cert_identity_version`, `mls_signature_pub`, `mls_signature_pub_pq`, `revoked_at`) come from the DS, but the verdict that admits a leaf is computed on the client, because the DS is outside the trust boundary. The DS applies the same rule to what it stores and serves (item 2). A leaf is `Certified` only if the device row is live, the cert verifies under the account key, **and the leaf's signature key is byte-equal to the certified key for the group's scheme**. The last clause stops a genuine cert for a real device vouching for an attacker's leaf that claims the same `user:device` credential.

1. **Committer.** `reconcile_group_mls_impl` (and suite migration, which reuses its staging) reads the roster's cert material in one `POST /v1/read/roster-identities` and pins it. The actor's own account key comes from the local keystore; a peer whose reported key differs from the local TOFU pin (§5.4) has its key dropped. A claimed KeyPackage becomes an Add only if its leaf is `Certified`. `KeyPackageIn::validate` alone only proves someone holds the leaf key, which a DS substituting a package at claim time can satisfy. A refused package is burnt and reported (`ReconcileOutcome::refused_uncertified`); nothing is committed. The same pass evicts any existing leaf that is positively uncertified (revoked, bad cert, or not the certified key) with a normal remove commit.
2. **Delivery Service.** The DS refuses anything that would add a leaf the claimed account did not certify, by the same rule over its own rows (`pollis-delivery/src/leaf_cert.rs`, #1851). Holding the rows, it also refuses a leaf whose device has no cert yet.
   - A KeyPackage is stored only if it validates, is filed under its own KeyPackageRef and suite by the device its credential names, and that device is certified (`/v1/key-packages`, `/v1/key-packages/replenish`).
   - A KeyPackage is served only while its device is certified, checked when it is claimed (`/v1/key-packages/claim`). One that fails is skipped, not spent, so it is served again once its device's cert verifies.
   - A commit is refused, with nothing written, if one of its Welcomes admits a KeyPackage that is not a stored package of a certified device or does not admit its recipient, or if its resulting GroupInfo holds a leaf that is absent from the stored GroupInfo and not certified (`/v1/commits`). `/v1/welcomes/resubmit` and `/v1/group-info` apply the same checks.

   A member commit is a `PrivateMessage`, which the DS cannot open, so the DS judges an add by the Welcome and GroupInfo that travel with it. Members judge it by the commit itself (item 3).
3. **Replaying members.** `process_pending_commits_inner` takes the added leaves from the merged tree itself, every leaf present after the commit that was absent before it, so a leaf grafted by an external join is checked too (`apply_one_commit` → `grafted_leaves` → `AddedLeaf`, #1161), never from the committer-written `added_user_id` / `added_device_ids` columns, which are only a hint the DS uses to prefetch cert rows. An uncertified leaf is logged as an `uncertified_mls_leaf` `security_event` (shown on the Security page) and triggers an immediate eviction reconcile. The commit is merged rather than declined: once the DS accepts it, it is the canonical epoch, the DS takes envelopes only at the head epoch, and the eviction commit can only be built from the head.
4. **Joining devices.** A device does not enter a tree that holds a leaf its claimed account never certified (a bad cert chain, or a key the cert does not cover). A revoked device's leaf does not count, since members are already removing it. `poll_mls_welcomes_inner` reads the tree of each Welcome before applying it (`welcomes.rs::welcome_admits_never_certified_leaf`), and an external join checks every leaf of the GroupInfo's verified tree (`group_state.rs::check_lineage_provenance`). A refused Welcome is acknowledged and recorded as an `uncertified_mls_leaf` `security_event`, and the device joins by external join once members have evicted the leaf.

For the audit: a KeyPackage whose leaf the claimed account did not certify is neither stored nor served by the DS, and is never added by a conforming committer; a commit bundle that adds one is refused by the DS. A leaf that a non-conforming committer gets into a tree anyway is detected by every honest member from the commit itself and, if it is positively uncertified (revoked device, bad cert, or not the certified key), recorded and evicted by the next honest reconcile. A leaf that is only unverifiable (its cert not yet published, or an unknown device) is neither recorded nor evicted, and is judged again on every later reconcile. A joining device does not enter a tree holding a leaf its account never certified. The DS checks are tested in `pollis-delivery/tests/leaf_certification.rs`. The client checks are tested in `src-tauri/tests/flows/cross_signing.rs`, where the in-process DS's checks are switched off and it hands the committer a forged KeyPackage for a real device.

### 5.4 Safety numbers and key pinning

Cross-signing protects the tree against rogue devices under an unchanged account key. It does not help if the server swaps the account key itself. Two mechanisms cover that:

- **TOFU pinning.** `batch_check_and_pin_account_keys` (`pollis-core/src/commands/safety.rs`) runs on every inbound DM message and every group reconcile, before roster devices are added. It pins first-seen `account_id_pub` values and on mismatch clears their verified shield and records a durable notice in the local DB (#1605), shown as a "safety number changed" line in every DM with that peer, whichever path (app or headless notification fetch) saw the change. The committer's leaf check (§5.3) uses the pin as its root.
- **Safety numbers.** A 60-digit number (twelve 5-digit blocks, SHA-512-derived from both parties' account keys, plus a QR payload) for out-of-band comparison. Verification is per user and applies everywhere that user appears.
- The account-key transparency log (§6.9) makes the full key history of every user publicly checkable, not just the keys this device has seen.

---

## 6. End-to-End Encryption (MLS)

### 6.1 Standard and library

- **Specification:** RFC 9420, Messaging Layer Security.
- **Implementation:** `openmls` 0.8, pinned through a workspace `[patch.crates-io]` to an exact upstream `main` revision (with upstream's later security fixes applied on top), because the `draft-ietf-mls-pq-ciphersuites` feature with the ML-DSA suite is not in a release. The patch covers every `openmls_*` crate so the graph cannot split. Bumping it is protocol-visible: the draft renumbers provisional code points.
- **Storage:** `MlsStore` (`pollis-core/src/signal/mls_storage.rs`) implements `openmls_traits::storage::StorageProvider` over the local SQLCipher `mls_kv` table.
- **Crypto provider:** one, `openmls_rust_crypto` over RustCrypto AEAD/HKDF/HPKE (`pollis-core/src/commands/mls/provider.rs`). The live suite's AEAD is ChaCha20-Poly1305 (`chacha20poly1305` 0.10), whose tag check is constant-time (`subtle`); the AES-GCM AEADs of the classic suites check tags the same way. `mls_backend_is_rustcrypto` (`pollis-core/src/commands/mls/tests.rs`) pins the single backend. The provider and the credential crate are built from in-tree copies of the pinned openmls rev that differ in dependency versions (p256/p384 0.14, hpke-rs 0.8; #1846) and, in the provider, a cache of decoded ML-DSA verifying keys (#2159); a monthly check compares them, the pin and its advisories with upstream (#2307). Two tests compare the copy with hpke-rs 0.7: `hpke_derive_keypair_matches_hpke_rs_0_7` pins `DeriveKeyPair` for `0x0052` and `0x0001`, and `hpke_golden_group_from_hpke_rs_0_7_replays` replays a `0x0052` group that 0.7 recorded (a Welcome, an external commit, two path commits and an application message; `pollis-core/tests/fixtures/hpke_golden/`), which covers HPKE seal/open and export and checks the exporter secret and epoch authenticator at each epoch.
- **Cipher suite.** One, and every group is on it. A group's suite is part of its `GroupContext`; there is no global switch and no negotiation.

  | | `CS_PQ` |
  |---|---|
  | Name | `MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44` |
  | Code point | `0x0052` (provisional) |
  | KEM | **X-Wing**: X25519 + ML-KEM-768 (FIPS 203) |
  | AEAD | ChaCha20-Poly1305 |
  | Hash / KDF | SHA-384 / HKDF-SHA384 |
  | Signature | **ML-DSA-44** (FIPS 204), scheme `0x0904` |

  X-Wing derives the shared secret from both encapsulations, so it is at least as strong classically as the DHKEM it replaced and also resists a quantum adversary. An attacker must break both.

- **Suite as a parameter.** Groups created on the classic RFC 9420 suite `0x0001` move to `0x0052` by the lineage migration in §6.10; traffic sealed under the classic suite stays sealed under it. Because `0x0052` is provisional, the suite remains a parameter of the functions that mint suite-bound material, and a renumber would be handled as the same lineage migration.

- **Why signatures are post-quantum too.** The #454 argument for leaving signatures classical holds for messages: a harvest-now adversary attacks confidentiality, and a future quantum computer cannot forge a signature that was already verified. It does not hold for material whose verifiability must outlast the moment:
  - an account identity key is checked by every device that admits a leaf for that user, for the life of the account;
  - a device cert is a standing claim, re-checked by every client that admits the device and by the DS at publish time, and its verification is pure (no clock), so it stays checkable as long as it is on file;
  - the transparency log (§6.9) exists so its signed history stays re-checkable indefinitely. An auditor in 2040 replaying it is checking signatures made today; a forgeable scheme would let a future operator rewrite the past.

  ML-DSA-44 now signs account identity keys, device certs, DS request auth, transparency-log tree heads and MLS leaves. Devices sign with the hedged variant FIPS 204 recommends, which adds fresh randomness to every signature; verification is the same for either variant (`pollis-core/src/mldsa.rs`).

- **Known-answer and differential testing.** The ML-DSA, ML-KEM and X-Wing implementations (RustCrypto `ml-dsa`, `ml-kem`, `x-wing`) are checked in CI against NIST ACVP vectors, Project Wycheproof vectors (including malformed signatures, invalid encapsulation keys and X25519 edge cases) and the X-Wing draft's vectors, through the same MLS provider, credential and HPKE backend the apps use (`pollis-pq-kat`). Two fuzz targets compare them byte for byte against an independent implementation, libcrux (`fuzz/fuzz_targets/pq_*_diff.rs`).

- **The cost is size.** An ML-DSA-44 public key is 1312 bytes (Ed25519: 32) and a signature 2420 bytes (Ed25519: 64). They sit on every leaf node, every KeyPackage, every device cert and every DS request: roughly 8× more authentication material, on top of the PQ encapsulations (§6.7). The `X-Pollis-Signature` header grows from 88 to ~3228 characters, within default limits on the path (hyper 16 KiB per header, Cloudflare 16 KiB total); no proxy in front of the DS may be configured below an 8 KiB header budget.

### 6.2 Group lifecycle

- **One MLS group per Pollis group.** All public channels in a group share its MLS group; the channel ID is metadata on the application message.
- **One MLS group per secret channel** (#2555). Its roster is the channel's own member list, a subset of the group's members; group admins are not added implicitly. An admin who is in the channel can also give it to roles of the group (the built-in Admin role included): whoever holds one of them is on the roster, and someone there only through a role leaves it when they lose the role (#2581). A channel is public or secret from creation. Leaving or being removed from the group removes a member from every secret channel in it. A member who leaves is removed from the channel's MLS group by the next commit, which rekeys it. Messages sent before someone was added stay sealed from them, as in any MLS group. The DS serves a secret channel's envelopes, GroupInfo, commits, call tokens and push only to its members, and lists it only to them; by default, admins who are not members see only how many secret channels the group has, and can delete one. Only devices whose build can show a secret channel are given its keys. Like other membership, the channel's existence and member list are metadata the server holds (§1.2).
- **One MLS group per DM.**
- **Group ID:** the Pollis conversation ID (a ULID). A successor group created by a suite migration (§6.10) is `<conversation ID>#g<generation>`.
- **Creation:** `init_mls_group` (`mls/group_state.rs`) seeds epoch 0 with `use_ratchet_tree_extension(true)`, so every Welcome carries the full ratchet tree.
- **Membership changes** go through one function, `mls/reconcile.rs::reconcile_group_mls_impl`. It builds the desired roster from `group_member` ∪ `group_invite` (groups), `secret_channel_member` (secret channels) or `dm_channel_member` (DMs), compares it with the actual tree, claims KeyPackages for missing devices, and emits one commit with all `Add` and `Remove` proposals. Pending invitees are added at invite time, so the Welcome already exists when they accept.

### 6.3 Commit/Welcome ordering

The remote commit log is the source of truth for MLS state. Every member commit (reconcile, self-update and suite migration alike) is published through `reconcile.rs::publish_staged_commit`. An external join (§6.4) submits to the same endpoint with the same canonical-log check, but holds its new group as an unconfirmed branch until the DS accepts it and discards it on a loss (#1220).

1. Build the commit and **stage** it locally as a pending commit; the local epoch does not advance.
2. Submit the commit, the resulting-epoch GroupInfo and the Welcomes for added members to the DS in one request (`POST /v1/commits`). The DS accepts it only if this `(conversation, generation, epoch)` is unclaimed, and writes all three atomically, so no Welcome can point at a losing branch.
3. **Won:** `merge_pending_commit` advances the local epoch.
4. **Lost race or transport error:** ambiguous, because the commit may have landed with the response lost. The client checks the canonical log (`our_commit_is_canonical`, Kani-proved decision core; #411). If its exact bytes are at this epoch it adopts the win. Otherwise it calls `clear_pending_commit`, stays at the prior epoch and converges on the winner.

The invariant is that the local group is never ahead of the log. Merging before the remote write succeeds would leave this device at an epoch no other member can reach: permanent split-brain.

### 6.4 External commit / new-device join

Source: `mls/group_state.rs::external_join_group`. A new device (§5) cannot wait for a Welcome from a sibling that may be offline, so it uses MLS external commit (RFC 9420 §11.2.1):

1. Fetch the conversation's latest GroupInfo (with its epoch) from the DS.
2. Build `MlsGroup::external_commit_builder` with that GroupInfo and the device's `BasicCredential`; the embedded ratchet tree is enough to issue a commit.
3. Publish through the same DS commit path at the GroupInfo's epoch. Existing members merge it on their next `process_pending_commits` pass.

The commit row carries `added_user_id` / `added_device_ids` for the joining device as the prefetch hint. Members verify the joining leaf exactly as for any add (§5.3): from the merged tree (an external commit carries the joiner's leaf in its UpdatePath, not an Add proposal, so replay diffs the tree; #1161), against the joiner's `device_cert`, with the same flag-and-evict response. The DS checks the joiner's leaf in the GroupInfo published with the commit, and the joiner refuses a GroupInfo whose tree holds a leaf its account never certified (§5.3).

### 6.5 KeyPackage lifecycle

Each device keeps 5 KeyPackages published (`mls/key_packages.rs::ensure_mls_key_package`, `TARGET = 5`). They are single-use: the DS claims one atomically by setting `claimed = 1` in a single statement (`pollis-delivery/src/devices.rs`). Beside the pool, each device publishes one last-resort KeyPackage (RFC 9420 §16.8, #1571), handed out only when the pool is empty and never consumed, so a device whose pool is drained can still be added. The Welcome drain (`poll_mls_welcomes_inner`) tops the pool up (`replenish_key_packages`) whenever the DS reports fewer than five unclaimed packages or no last-resort package.

The consumer validates each claimed package (`KeyPackageIn::validate(crypto, ProtocolVersion::Mls10)`): leaf-node signature against the credential key, cipher suite, protocol version. Tampering can make a package fail validation and waste a slot, not pass. Validation does not prove the account certified the leaf; §5.3 does that. The DS runs the same validation when a package is published and refuses one whose device's cert does not cover it (§5.3).

### 6.6 Application message encryption

Every message is first stored in the local outbox (`pollis-core/src/commands/messages/send.rs::send_message`, or the share path, §3.10) and then sealed and posted by one function, `send.rs::deliver_queued`:

1. Resolve the conversation (`/v1/conversations/catch-up`) and catch the group up before sealing (`send.rs::catch_up_before_seal`). Apply pending Welcomes (`poll_mls_welcomes_inner`) and commits (`process_pending_commits_inner`); with no local group, external-join.
2. For a DM with a block in either direction, store the message locally and stop (§11.4).
3. Pad the plaintext (§1.2) and encrypt it as an MLS `application_data` message (`try_mls_encrypt`). The stored form is `mls:` + hex of the TLS-serialised `MlsMessageOut`.
4. `POST /v1/messages/send` with the sealed-sender sentinel, `sealed = 1`, and the `(generation, epoch)` the envelope was sealed at. If a commit has landed since, the DS refuses (#1041) and the client catches up, re-seals at the new epoch and posts again (`messages/seal.rs::post_resealing`).
5. The DS fans out content-free push to the `push_to` audience (§1.2).
6. The client publishes a LiveKit `new_message` ping to wake online recipients. Non-fatal: offline recipients fetch on their next read.

The `mls:` prefix is a format marker kept from the MLS rollout. Decryption happens at ingest (`messages/ingest.rs::open_and_persist` → `MlsDecryptor::decrypt`), which strips it, hex-decodes, calls `MlsGroup::process_message` and stores the result in the encrypted local DB in the same savepoint; `messages/read.rs::list_messages` only reads those stored rows.

**Two processes, one group state (#1599).** On mobile a Notification Service Extension (iOS) or FCM handler (Android) decrypts envelopes while the app may be running. Decrypting consumes secret-tree keys and encrypting advances this device's own ratchet, both read-modify-writes of `mls_kv`. So every MLS-mutating step in either process (commit replay and its decrypt hook, every seal, welcome processing, KeyPackage generation) also holds an exclusive `flock` on `<data_dir>/state.lock` (`pollis-core/src/notify/lock.rs`). Without it, one process could write back a state the other had already advanced past: a rollback, and on the send side a reused generation. The lock is per open file description, so a killed holder releases it, and an in-process headless fetch (Android) is excluded the same way. While the Android app is unlocked, its FCM handler instead fetches on the app's own state and shares the app's hold (#1610), so the app's in-process MLS locks serialize the two. The extension holds it for its ingest, waits at most 40% of its budget for it, and otherwise falls back to the generic notification. On iOS the app stops taking it, drains it and closes its database before it is suspended, since iOS kills a suspended app that holds a file lock in the shared container (`0xdead10cc`). The app shares one hold among its concurrent sections. `src-tauri/tests/flows/rich_push.rs` races the two and checks that nothing is lost or rolled back, and that the extension cannot enter while the app holds a staged commit.

### 6.7 Forward secrecy and post-compromise security

Both come from MLS (RFC 9420 §15.4–§15.6).

- **Forward secrecy.** TreeKEM advances on every commit and rotates path secrets, so a leaf private key stolen at epoch N decrypts only epoch N. Every membership change commits; there is no heartbeat ratchet, but ordinary activity keeps epochs moving.
- **Post-compromise security.** A thief holding a leaf key at epoch N keeps access until the **victim's own** self-update commit. Someone else's commit re-keys its issuer's path and encrypts to the copath, which still contains the victim's leaf, so the thief rides through it. Pollis issues self-updates from two places (#666):
  - immediately after a device joins a group;
  - from a sweep each app runs as it comes up (the desktop app on cold launch and reconnect, the mobile app on open and on each return to the foreground), for any group in which the device has not committed for 7 days plus a deterministic per-conversation jitter of up to 2 days, at most 3 groups per sweep (`mls/self_update.rs`).

  Healing is event-driven, not on a timer, because Pollis does no periodic polling. `a_stolen_leaf_is_locked_out_once_the_victim_rotates` (`src-tauri/tests/flows/adversarial.rs`) exfiltrates a real device's MLS state, shows it reading live traffic, shows a third party's commit failing to evict it, and asserts the victim's own rotation does.
- **Post-join rotation also keeps commits logarithmic.** A member added by someone else knows no secrets above its leaf, so its direct path is blank and it appears alone in a copath resolution: one HPKE ciphertext for that member in every commit, until it commits itself. On the PQ suite each such ciphertext is ~35× an X25519 one. `self_update_turns_linear_commit_growth_into_logarithmic` (`mls/tests.rs`) measures doubling a group from 8 to 16 members: +10.6 KB per commit with unmerged leaves, +2.4 KB with all leaves merged.

### 6.8 Bounded history (deliberate)

Messages sent before a member joined are not visible to that member. That is a property of MLS. History a group brings from Discord (§6.12) is different: it is sealed to a key ring the members share, so someone who joins later can read it. It includes, after a removal and re-add, mail sealed to the member before the removal that they never fetched: removed members stop pinning envelope retention (#1778), so that mail may be collected, and rejoining does not bring it back. One further loss is policy, not cryptography (#720): a device that has not reported for 12 months stops pinning envelope retention, so mail waiting only on it may be collected; the clock is the device's last report, never message age, and it resets the moment the device reports again. New devices start empty unless the user copies history from another of their own enrolled devices (§6.11); there is no Megolm-style key backup. `account_recovery` restores account identity only, never message history. Anyone expecting a backup blob that also seals historical message keys should note that none exists, by design.

Attachments differ: a file opens with the reference inside the message that carries it (§9.1; for files stored before #2109, with the conversation's file key ring, which every current member can unwrap), so a member who joins later (or a new device) can open a file posted earlier, but only if they can read a message that references it, which the rule above usually prevents for pre-join messages.

### 6.9 Verifiable transparency logs (commit history + account keys)

Pollis publishes append-only, ML-DSA-44-signed Merkle trees (RFC 6962 / RFC 9162) at `https://verify.pollis.com` so anyone can check that the server has not rewritten history. Each tree has its own STH context (`pollis-verifiable-log:sth:v2:commit-log-2` for commits, `…:sth:v2:account-keys`, `…:sth:v2:binaries` for §1.1), so a head for one cannot be replayed as another.

`commit-log-2` superseded the first commit-log tree on 2026-10-29; `/v1/commit-log-reset.json` lists the retired heads.

- **MLS commit log.** Every membership/key-change commit. Replay proves no fork (no two commits share `(conversation_id, generation, epoch)`), no epoch regression (`(generation, epoch)` increases lexicographically), and that a new generation opens only at epoch 0. This removes the server's ability to fork a conversation, roll an epoch back, or show different histories to different auditors. Detail: `docs/transparency.md`.
- **Account-key directory.** One leaf per identity-key version, `(user_id, identity_version, account_id_pub)`, written to the append-only `account_key_log` table in step with every `users.account_id_pub` change (signup, `reset_identity`). Replay proves each user's key history is append-only with strictly increasing `identity_version`. This backs the TOFU layer (§5.4): TOFU catches a swap only on the next message and only for keys this device has seen; the log exposes every user's whole history.

A verifier trusts only the log's ML-DSA-44 public key, the signed tree head and the Merkle proofs. `pollis-verify` checks the whole log (`remote`), one conversation (`group`), one user's key history (`account <user_id>`), or one release (`release <tag>`). Before publishing, the commit-log tree must reproduce the served head from its persisted leaves, or it is withheld. After every publish, CI re-verifies the served trees and compares the new heads with the previous ones.

The client audits itself too. `self_audit_account_key` runs the same `verify_account` the CLI runs over this user's history and compares the latest version with the device's key; `audit_peer_account_key` does the same for a pinned peer. The log key is pinned in the client (`PINNED_LOG_PUBLIC_KEYS`, `pollis-core/src/commands/transparency.rs`), and `scripts/check-pinned-log-key.py` keeps the other copies in the repo and on the website in agreement (#945). A served key that matches no pin is a hard alarm, since any key can sign a self-consistent forged tree. An empty pin set can only withhold trust (status `unavailable`, never `ok` or `alarm`).

Clients pin a key *set* whose entries carry an optional `not_after`, so a rotation overlaps (#740). An offline root key (#754) is pinned as `PINNED_LOG_ROOT_KEYS` to vouch for signer keys via a root-signed key-set statement (`key-set.json`). Signing-key custody: `docs/sth-signing-key-custody.md`.

**Properties of the checks.**
1. **Client checks are advisory.** They alert; they never block a send.
2. **No private lookups.** `user_id`s and account keys are enumerable. The keys are public by design, and the tree shows the user set and rotation cadence.

### 6.10 Which suite a group runs, and how a group changes suite

A group's suite is fixed at creation and changes only by explicit migration. It is never negotiated at runtime.

**Birth.** Always `CS_PQ` (`init_mls_group`, `mls/group_state.rs`).

**Migration (`mls/migrate.rs`).** MLS cannot change a group's suite in place, so a group moves by creating a **successor group** and moving the roster across by Welcome. `migrate_to_current_suite_if_due` fires for any conversation whose stored suite is not `CS_PQ`. A future suite change is this same migration with a different constant.
- `(conversation_id, generation)` names a lineage; generation 0 is the original group. The DS and the transparency log both order by `(conversation_id, generation, epoch)`.
- The DS accepts generation *N+1* at epoch 0 only if the submitter names the head of generation *N* in `closes_epoch` (`pollis_delivery::commit::accepts()`, Kani-proved), so a lineage is succeeded exactly once and never forked.
- **No member is stranded.** Before creating anything, the migration claims a target-suite KeyPackage for every roster device and aborts on the first miss: everyone moves or nobody does.
- The successor starts at epoch 0 with key material not derivable from the predecessor's, so a leaf stolen before the boundary is evicted at it. Members keep history they already decrypted. A member offline across the boundary drains the old lineage to its head before adopting the successor (`max_past_epochs = 0` makes that order necessary). A member whose successor Welcome is lost external-joins the successor. Each case is a `flows` scenario (`src-tauri/tests/flows/pq_migration.rs`), and the model-based fuzzer crosses the boundary under generated churn, offline periods and DS faults.

**Scope.** Traffic sealed before a group migrated stays under X25519. Migration is forward-only and cannot retract a recording an adversary already holds.

---

### 6.11 History transfer between a user's own devices (#1735)

Source: `pollis-core/src/commands/history_transfer/`, `pollis-delivery/src/history_transfer.rs`; full design and invariant table in `docs/history-transfer-design.md`.

A device (the receiver) may ask a sibling device of the same account (the source) for its decrypted message history. Nothing moves until the source's user approves on the source with the **PIN** (same attempt counter and lockout as unlock). The one exception is the link-time shortcut: if the source itself approved the receiver's QR link with the PIN in this unlocked session less than ten minutes ago, the approval is a single explicit tap; the typed-code enrollment never earns it, and a lock clears it.

- **Authentication.** The receiver's request and the source's acceptance are signed with each device's ML-DSA-44 device key under distinct domain strings. Each side checks the other's signature against the key the peer's **device cert** certifies, and the cert against this account's own `account_id_pub` taken from the local key, never the DS's copy. Revoked devices are refused. The request names both devices, the account, a fresh time (at most 25 min old and 10 min ahead) and the receiver's conversation list with its join position per MLS group; the acceptance names the request by hash and both devices, so neither can be reflected, redirected or replayed into another transfer. The "added" date shown on the approval comes from the verified cert's `issued_at`; revocation status itself is DS-reported, which is why the PIN is the real gate.
- **Key agreement.** Hybrid ML-KEM-768 + X25519: the receiver generates both key pairs, the source encapsulates and does an ephemeral DH, and the transfer key is HKDF-SHA256 over both shared secrets, salted with the transfer id, with both transcript hashes (which carry both public keys and both ciphertexts) in `info`. A low-order X25519 share is refused. Secrets live only inside the encrypted local database and are cleared when the transfer ends.
- **Chunks.** XChaCha20-Poly1305 with a random 192-bit nonce per seal; the AAD binds the domain, transfer id, chunk index and final flag; each plaintext carries the hash of the previous one, and the final chunk the totals. The receiver accepts only the next index, on the chain, and completes only on a final chunk whose totals match. A chunk that fails any of that ends the transfer with nothing from it written. The source stores each sealed chunk before uploading it and re-uploads the stored bytes verbatim after a crash, so an index is never sealed twice.
- **What moves.** Message rows (text and `_att` references, edits and deletions in their current state) and DM receipts, for conversations the receiver still belongs to and holds a group for, within the receiver's retention window. Never MLS state, keys, the outbox or ingest bookkeeping. A copied row never overwrites a row the receiver already holds (it only fills a loss placeholder); a deletion copied in deletes; an edit or delete that reached the receiver before the row it targets is applied on arrival, so nothing deleted comes back. Copied rows are never previewed in notifications.
- **What the DS learns.** That two of an account's devices are transferring, when, and roughly how much history (chunk count and sizes, up to 1 MiB each). It holds at most eight unacknowledged sealed chunks per transfer, keeps an accepted transfer 24 h after its last activity, and purges everything on cancel, completion (after an hour), expiry, revocation or logout of either device, identity reset and account deletion. Every endpoint is bound to the signing device and its role; any other caller, including a sibling device, gets the same 404 as for an unknown transfer.

### 6.12 Moving a group from Discord (#1180)

An admin may move a Discord server into a group. Pollis's relay (`pollis-discord-relay`) reads the server's messages from Discord, as any bot an admin adds does, seals each one to the group's ingest key (X25519 + ML-KEM-768, then AES-256-GCM), signs it, and posts it through the DS. The relay stores no message content and holds no key that opens what it wrote; the DS stores only sealed records. The private halves are held by the group's members in a key ring wrapped under keys from the group's MLS epochs, and an admin's device rotates it when a member is removed. A secret channel's records are sealed to that channel's own key. Imported messages are labelled as coming from Discord. Forwarding stops when an admin finishes or undoes the move. Full design: `docs/discord-move.md`.

---

## 7. Local Encrypted Storage (SQLCipher)

Source: `pollis-core/src/db/local.rs`.

- **Library:** `rusqlite` 0.43 linking SQLCipher 4.20.0 on SQLite 3.54.1, the same amalgamation on every platform (via `bundled-sqlcipher` on Linux, macOS and iOS; via the `pollis-sqlcipher` crate on Windows and Android, §7.0). Page-level AES-256-CBC with per-page HMAC-SHA512.
- **Key:** `PRAGMA key = "x'{hex}'"` with the 32-byte raw key, which bypasses SQLCipher's PBKDF2. Appropriate because the key is 32 CSPRNG bytes, not a passphrase.
- **Path:** `pollis_{user_id}.db` under the platform data dir (Linux `~/.local/share/pollis`, macOS `~/Library/Application Support/com.pollis.app`, Windows `%APPDATA%\pollis`; iOS `Library/Application Support/pollis` in the app container, excluded from backup; Android passes `POLLIS_DATA_DIR`). `journal_mode=WAL`, `foreign_keys=ON`.
- **Schema version:** on a `LOCAL_SCHEMA_VERSION` mismatch the DB and its sidecars are destroyed and recreated. This triggers only on a missing version row, a version mismatch, or `NotADatabase` (wrong key); any other error surfaces rather than deleting the database.

### 7.0 Where SQLCipher's crypto comes from, per platform (#992, #2305)

The on-disk format is identical everywhere; the library supplying AES and HMAC is not.

| Platform | rusqlite feature | SQLCipher crypto provider |
|---|---|---|
| Linux | `bundled-sqlcipher` | System OpenSSL, linked as a **shared** object |
| macOS, iOS | `bundled-sqlcipher` | CommonCrypto (`-DSQLCIPHER_CRYPTO_CC`) |
| Windows, Android | `sqlcipher` (linked) + the `pollis-sqlcipher` crate | `-DSQLCIPHER_CRYPTO_LIBTOMCRYPT`, backed by RustCrypto (`aes`, `sha1`, `sha2`, `hmac`, `pbkdf2`) |

All three produce the same SQLCipher 4 ciphertext; the provider supplies primitives, not format. The mobile apps link no OpenSSL (#2305; they vendored a static one before). `aes` 0.9 uses the ARMv8 AES instructions or AES-NI where the CPU has them, detected at run time, and on 64-bit Android `sha2` uses the ARMv8 SHA-512 instructions the same way.

**Why Windows differs.** Windows has no shared system libcrypto, so `bundled-sqlcipher` links static OpenSSL, and MSVC pulls whole object files from a static archive. SQLCipher built against OpenSSL 3 headers drags in OpenSSL's provider core and with it much of X.509/PEM/RSA/EC, most of which the BoringSSL that `libwebrtc-sys` links also defines; MSVC treats the duplicate symbols as fatal. Pointing SQLCipher at BoringSSL is also wrong: BoringSSL changed `PKCS5_PBKDF2_HMAC` and related lengths from `int` to `size_t`. `pollis-sqlcipher` compiles the stock SQLCipher amalgamation against a small header implemented by RustCrypto crates already in the graph, so no second libcrypto enters the image.

**Wiping the database resists path games (#1000).** The shredder resolves the path once and does every later step on the handle. The open is `O_NOFOLLOW` (`FILE_FLAG_OPEN_REPARSE_POINT` on Windows) and must yield a regular file, so a symlink at `pollis_{user_id}.db` is declined, not followed. On unix the unlink is guarded by a device+inode comparison so it cannot remove a file swapped in afterwards. SQLite's Windows VFS opens without `FILE_SHARE_DELETE`, so another process's connection can make the unlink fail after the overwrite; the file is truncated to zero through the handle first, so that case leaves an empty file (which opens as a fresh encrypted DB) rather than aborting sign-in. The schema-mismatch wipe uses it, sidecars included.

**Tests.**
- `sqlcipher_is_the_sqlite_we_actually_linked`: `PRAGMA cipher_version` must answer on every platform, no `cfg` exception.
- `the_local_database_file_is_encrypted_at_rest`: writes a message via `LocalDb::open_for_user`, reads the file's raw bytes, and requires that the body is absent, the plaintext SQLite header is absent, and neither an unkeyed nor a wrong-keyed connection can read it.
- `the_crypto_provider_is_the_one_this_platform_documents` (#998): `PRAGMA cipher_provider` must match the table above. The table records a build outcome: `libsqlite3-sys` picks CommonCrypto on Apple only when it finds no OpenSSL, so an `OPENSSL_DIR` (or `OPENSSL_LIB_DIR` + `OPENSSL_INCLUDE_DIR`) on a build machine silently moves macOS to OpenSSL.
- The `pollis-sqlcipher` provider (Windows, Android) has known-answer tests against RFC 6070, RFC 4231 and NIST SP 800-38A vectors.

**Where they run (#998).** Linux on `ubuntu-24.04` in `.github/workflows/mls-tests.yml`; Windows on `windows-latest` in `.github/workflows/windows-link.yml`; macOS on `macos-latest` (Apple Silicon, matching the shipped `aarch64-apple-darwin`) in `mls-tests.yml`'s `macos-at-rest` job. All are path-filtered to Rust changes and report through each workflow's always-reporting gate. The macOS job builds `pollis-core` with `--no-default-features`, dropping the media stack; `cargo tree -i libsqlite3-sys` is identical with and without `media`, so the linked sqlite3 is the same.

### 7.1 What's local-only

- Decrypted message text (`message.content`).
- MLS group state (`mls_kv`: epoch state, ratchet tree, leaf private keys, signature keypairs, KeyPackage private halves).
- Per-device MLS signing public keys (`mls_kv` scope `PollisDeviceSigPub`, one row per signature scheme).
- UI and preference caches.

### 7.2 Files outside the database (#1000)

SQLCipher covers the message store. Around it, the desktop and terminal clients handle files as follows:

1. **Pasted and dropped files never touch disk outside the encrypted database.** They arrive in the WebView as `File` objects with no path. Their bytes cross IPC into an in-memory registry (`pollis-core/src/commands/staging.rs`); the renderer holds an opaque id, a send stores the bytes in the outbox inside the encrypted local DB (`messages/outbox.rs`) and then releases them, and `lock` / `logout` / `wipe_local_data` release everything. Clipboard images come back as PNG bytes, not a file.
2. **The loopback media server forbids caching.** Every response from `serve_media`, including 206 range responses, carries `Cache-Control: no-store, no-cache, must-revalidate, max-age=0` and `Pragma: no-cache`, so WebKitGTK, WKWebView and WebView2 do not store decrypted media on disk (RFC 9111 §3).
3. **The media cache is encrypted and wiped per user.** The cache is AES-256-GCM under a per-file key derived from the session `db_key`, sealed in 256 KiB chunks that each carry their own tag, so a read checks every chunk it uses before any of its bytes leave the reader. Desktop and mobile keep the same cache: on mobile it sits in the app's data directory (excluded from backup on iOS), and a view decrypts from it into the same transient sandbox file as before. `logout`, `set_pin` and `unlock` wipe it through an explicit `CacheScope` naming the user. `wipe_local_data` also clears the shell's `app_data_dir()/media-cache`, which differs from `db::local::dirs_path()` on Linux and Windows.
4. **Everything the app creates is owner-only on unix.** One helper (`pollis-core/src/private_fs.rs`) creates files 0600 and directories 0700, passing the mode to `open(2)`/`mkdir(2)` so a file is never briefly world-readable, and re-applies it through the handle. That covers `accounts.json`, `keystore.pks`, `overlay-guards.json`, the media cache and `pollis-tui.log`. SQLite opens the database and sidecars itself, so `open_at` tightens all three afterwards. "Save attachment as…" (`downloads.rs`) writes through the helper, and a source-scan guard bans `std::fs::write` in the export module, `downloads.rs` and `commands/r2.rs`. **Windows is a deliberate no-op:** files under `%APPDATA%` inherit the profile ACL (owner, SYSTEM, Administrators), and a hand-rolled DACL could only be worse.
5. **The terminal client's log masks the account email.** `pollis-tui` redirects stderr into `pollis-tui.log`, in the data directory, never the shared temp dir (#1337). The log is 0600, and the `request_otp` / `verify_otp` lines in `commands/auth.rs` mask the local part (`pollis_core::util::mask_email`, same shape as `pollis-delivery/src/redact.rs`).

None of this changes §1: a same-UID attacker is still out of scope. It protects against other local users on a shared machine, and against copies of temp directories or WebView caches that outlive the session.

### 7.3 What's deliberately not local

User profiles, group/channel metadata, membership and blocks live on Turso and are fetched through the DS at read time. A stolen device with the SQLCipher key therefore cannot enumerate the social graph beyond its own account: it holds no database credential (§8), and the DS answers only for the authenticated signer. It does hold that account's own slice: the MLS ratchet trees name the members of each of its conversations, and small display caches (`user_cache`, `group_alias_cache`, `conversation_cache`, `dm_conversation`) keep the usernames and display names, per-group aliases, channel and group names and DM peers it has shown.

---

## 8. Remote Database Access (there is none from the client)

Source: `pollis-core/src/commands/ds_reads.rs`, `pollis-core/src/commands/mls/ds_reads.rs`, `pollis-delivery/src/{reads,directory,account_reads}.rs`.

**Since #987 the client cannot reach the database.** Neither `pollis-core` nor `pollis` (the installed binary's crate) links a database driver, and no database URL or token is compiled in. `pollis` has an optional `libsql` reachable only through its `test-harness` feature, which the flows harness uses for a process-local "remote" and no release build enables; `pollis-core/tests/no_client_side_remote_reads.rs` fails if a driver appears in either graph. Every remote read is a typed POST to the DS (`/v1/read/…`, `/v1/directory/…`, `/v1/mls/…` and a few others) on the same ML-DSA-44 device-signed transport as writes (`ds_client.rs`), and only the DS holds the database credential.

### 8.1 Properties of the read path

- **POST, never GET.** The signed message is `{METHOD}\n{PATH}\n{TIMESTAMP}\n{hex sha256(body)}`, and PATH excludes the query string, so query parameters on a GET would be unauthenticated. Read parameters go in the signed JSON body.
- **The server decides what a caller may read,** using the same predicate as for writes (`pollis_schema::authz::GROUP_ROLE_SQL`, evaluated only in the DS). With auth on, `user_id` and `device_id` come from the verified signature; body-supplied values are used only when auth is off.
- **The MLS control plane is one snapshot.** `POST /v1/mls/conversation-state` returns GroupInfo, the pending-Welcome flag, lineage heads and the commit batch from one log-database read transaction (the two membership gates are read from the main database beside it), and refuses to serve a non-contiguous commit batch. Both are correctness requirements: a torn GroupInfo/Welcome pair strands a device permanently, and a gap in a batch makes the client delete its MLS state. Tests: `pollis-delivery/tests/conversation_snapshot.rs`.
- **Four reads can run without a device signature, because no device credential exists yet:**
  - `POST /v1/auth/account-probe` runs before unlock and answers `{ exists, has_identity, identity_version }` for a ULID the caller read from its own `accounts.json`. This rests on the id being unguessable and the file being non-sensitive (§1.1.1). It has its own per-IP `probe` rate-limit tier.
  - `POST /v1/read/enrollment` is gated on knowing the enrollment `request_id`. A session cannot gate it: the DS session TTL and enrollment TTL are both 600 s and the session is minted first, so a session-gated poll would always 401 before the request expired. The payload is sealed to ephemeral keys (X25519 + ML-KEM-768, §5.1) that the id does not confer.
  - `POST /v1/read/recovery-blob` requires an OTP or device-link session (#1207) and records a security event per fetch.
  - `POST /v1/read/account-status` also accepts the OTP session, so a fresh device can run the soft reset before it can sign. It returns only the session's own account row, whose email the session has already proved; a request with a signature header is judged on the signature alone.

### 8.2 What an attacker gets from a built binary

Nothing that reads the database; there is no token to extract. The strongest position left is a device signing key stolen from a compromised machine's keystore, which authenticates as that device: the DS answers only for that device's account, and MLS still protects plaintext.

Signal Desktop holds a per-account auth token issued at registration. Pollis holds a per-device signing key and no database credential.

---

## 9. Object Storage (Cloudflare R2)

Source: `pollis-core/src/commands/r2.rs`.

### 9.1 Attachment encryption (one stored object per file, #2109)

Source: `pollis-core/src/commands/shared_files.rs`, `r2.rs`; DS side `pollis-delivery/src/messages.rs` (claim, registration, reclaim) and `broker.rs` (presign).

Each distinct file is stored once, across every account. Every message and Vault entry that carries it holds a reference to that one object, and the object is deleted when the last reference goes. The file is encrypted with convergent encryption, with the key and the object name kept on separate derivations:

- **Digest.** `h = SHA-256(plaintext)`. For a message or Vault file it travels only inside the end-to-end encrypted reference (the `_att` `sha` field, sealed by MLS, or by the Vault key for a Vault entry; for a message moved from Discord, inside the record sealed to the group's ingest key).
- **File key.** Key and base nonce = HKDF-SHA256(salt = `"pollis-shared-file-v2"`, ikm = `h`), `info = b"pollis-file-key-v2"` (32-byte AES-256-GCM key) and `b"pollis-file-nonce-v2"` (12-byte base nonce). Identical files give identical ciphertext, which is what lets them be stored once. A key is a function of the whole plaintext, so one key never seals two different files.
- **AEAD:** AES-256-GCM over 4 MiB chunks. Chunk nonce = base nonce XOR the little-endian u32 chunk index in the first 4 bytes.
- **Object name:** `media/v2-{hex SHA-256(ciphertext)}.enc`. The name is a hash of the ciphertext, so it yields nothing about `h` or the key. The presigned upload signs that digest as `x-amz-checksum-sha256` and `If-None-Match: *`, so R2 stores only bytes that match their name, and only once.
- **Upload.** The client asks the DS to claim the object (`POST /v1/attachments/claim`). If it is stored, the client uploads nothing and registers its reference. If not, it uploads, and the DS writes its record only after R2 confirms the object exists. Two senders racing store one object: the second write fails the create-only condition and both reference the first. A claim holds the object for its sender until their reference lands (or for 30 days if it never does), so another account's delete cannot remove a file someone is sending.
- **Reference.** The `_att` entry carries `hash` (the object name), `v: 2` and `sha`, plus display metadata: a `bh` blurhash and `w`/`h` for images and videos, and for a video `pv`, a small poster JPEG the sender makes (at most 320 px on the long edge and 12 KiB, #1837), so a low-resolution frame of the video travels inside the message itself. The receiver checks that the stored bytes are the object named, decrypts under the key `sha` yields, and verifies `sha` after decrypt, so nobody can substitute different bytes.
- **Files stored before #2109** were sealed under a per-conversation file key ring (a random 32-byte key per upload, salted by a random file id, the ring wrapped under the MLS exporter `export_secret("pollis-file-kek")` in `file_keystate`), or under the account's Vault file root for Vault files. Their references carry `kv` instead of `v`. They keep opening exactly as before, and every current member can still unwrap the ring; new uploads no longer use it. Duplicate copies stored under that scheme stay separate: the server cannot tell that two of them hold the same file.
- **Local cache.** Each device keeps unwrapped rings for older files in `file_key_cache` in its SQLCipher DB.

### 9.2 Visibility on R2 and the DS

R2 sees ciphertext, its name, the size and the upload time. The DS additionally holds the `(object name, message_id)` registrations it uses to reference-count objects (`attachment_object`, `attachment_ref`, `vault_attachment_ref`), short-lived claims (`attachment_lease`: object name and the account sending it, until the reference lands), and for older files the wrapped ring (`file_keystate`). None of that is key material: the name is a hash of the ciphertext, and for a file in a message or the Vault, `h`, from which the key comes, is only ever inside end-to-end encrypted data. Neither R2 nor the DS can decrypt a message's or the Vault's files.

What storing each file once gives up: anyone who already holds a file can compute its name and so learn whether that exact file is stored, and the server can see that the same stored file is referenced from more than one conversation. It cannot learn what the file is unless it already has a copy.

An object is deleted once every message and Vault entry that refers to it has been deleted, whoever sent them; one account's delete never removes a file another account's message still holds. Removing an envelope from the DS (after delivery, on account deletion, or with a deleted conversation) does not count, because members keep those messages and fetch their files when they open them. The files of history moved from Discord belong to the group instead: their references go when the group is deleted or the move is undone. When the last reference goes, the DS deletes the object from R2 and keeps its record of the object until R2 confirms the delete (`pollis-delivery/src/messages.rs`, `reclaim_released_attachments`).

**Operator removal of a stored file.** The operator can remove one stored object, and every message and Vault reference to it, in one action (`scripts/remove-stored-file.sh`, run with the Delivery Service's own configuration; there is no route for it, so no client can reach it). The DS records the removal against the object's name and refuses that name from then on, and current apps show the attachment as removed.

### 9.3 R2 transport

**The client holds no R2 credentials.** It requests a short-lived presigned URL from the DS (`POST /v1/r2/presign`, `r2.rs::presign_r2`) and then does a plain HTTPS `PUT`/`GET`/`DELETE`. SigV4 signing happens in the DS, which holds `R2_ACCESS_KEY_ID` / `R2_SECRET_ACCESS_KEY` (`pollis-delivery/src/broker.rs`). Only `R2_S3_ENDPOINT` and `R2_PUBLIC_URL`, both public, are compiled into the client.

A presigned URL authorises one operation on one key for a short window, so a binary yields no ability to list, overwrite or delete the bucket. For every upload the DS signs `content-length` into the URL, so R2 itself rejects a body of any other size (#848).

The message outbox and the Vault's save queue read an attachment from disk by path inside `pollis-core` (`messages/outbox.rs`), so large attachments do not cross the IPC boundary. Bytes with no path (paste, drop) are staged in memory and passed by id (§7.2 item 1).

### 9.4 Avatars and group icons

These use `upload_public_file` (group icons) and `upload_avatar` / `upload_avatar_image` (profile photos, and the per-group alias photos a member can set) and are **not** encrypted. Nor are custom emoji images, which members of other groups must be able to draw (#848). Anyone with the R2 URL can fetch them. This is intentional: anyone who can see the user or group already sees the avatar. Worth flagging: whoever obtains a `users.avatar_url`, `group_alias.avatar_url` or `groups.icon_url` can fetch the image without authentication. 
---

## 10. Real-Time Media (LiveKit)

Source: `pollis-core/src/commands/livekit/`, `voice/`, `voice_e2ee.rs`, `voice_key_ring.rs`.

### 10.1 Authentication

LiveKit uses room-scoped HS256 JWTs **minted by the DS** (`pollis-delivery/src/broker.rs`): 15-minute participant tokens (`LIVEKIT_TOKEN_TTL_SECS`) and 5-minute admin tokens for `RoomService`.

- The client holds no LiveKit credential. `LIVEKIT_API_KEY` / `LIVEKIT_API_SECRET` are DS environment; only `LIVEKIT_URL` is compiled in. The client calls `POST /v1/livekit/token` (`mls/ds_client.rs::ds_livekit_token`).
- The token's identity is derived server-side from the verified request signature, so a client cannot mint a token as another user or device, and a reverse-engineered binary cannot mint one at all. The DS decides which room a caller may join and maps it to the room pseudonym (§1.2).
- Server-side sends (inbox nudges, notifications to rooms the caller has not joined) go through `POST /v1/livekit/send-data`; the DS restricts which event kinds a client may ask it to publish (`broker.rs`).

### 10.2 Voice frame-level E2EE

LiveKit is an SFU. DTLS-SRTP (RFC 5763/5764) protects each peer-to-SFU hop but terminates at the SFU, so in a stock deployment the SFU hears plaintext audio, as with Slack Huddles, Teams and Meet.

Pollis adds per-frame encryption after Opus and before SRTP: **AES-128-GCM** via libwebrtc's native `FrameCryptor` (the machinery behind `livekit-client`'s `setupE2EE`). `voice_e2ee::build_unarmed_e2ee_options` builds `E2eeOptions { encryption_type: EncryptionType::Gcm, key_provider }` with every ring slot holding random bytes, which `voice/lifecycle.rs::join_voice_channel` passes into `Room::connect`; `arm_key_provider` installs the MLS-derived key before anything is published, so an early frame fails to decrypt rather than passing through. RTP headers stay readable for routing; payloads are ciphertext.

**Key derivation** (`voice_e2ee.rs::derive_voice_key`):

```text
voice_key = MlsGroup::export_secret(
    label = "pollis/voice/v1",
    context = epoch.to_be_bytes(),
    length = 32,
)
```

The group is the one protecting the channel's text (public group channels share their group's MLS group; a secret channel and a DM each use their own). Every current member holds the exporter secret and derives the same key without the server; non-members and the SFU cannot. LiveKit's key provider then PBKDF2-derives the 128-bit frame key from it.

**Key ring.** `FrameCryptor` keeps a 16-slot ring per participant. A sender encrypts with the slot its `key_index` names and writes that index into the frame trailer; a receiver decrypts with the slot the trailer names. In the SDK, `KeyProvider::set_shared_key(key, idx)` only stores a key (and rejects `idx >= 16`), and every cryptor starts on slot 0 and never advances on its own. Storing a new key therefore does not change what senders use.

**Rotation.** When the MLS epoch advances (commit processing in `mls/group_state.rs`, a reconcile, a self-update or a suite migration), the client calls `voice_e2ee::on_mls_epoch_changed`, which:
1. re-derives the key for the new epoch;
2. installs it in slot `voice_key_index(epoch) = epoch mod 16` (`voice_key_ring.rs`) and reads the slot back to confirm;
3. calls `FrameCryptor::set_key_index(slot)` on every local sender cryptor in the room.

Receivers need nothing: the trailer carries the slot. Later local publications (screen share, camera) are re-pointed on `RoomEvent::LocalTrackPublished`, and the join path installs the join-epoch key in its own slot. No reconnect is needed. The previous slot keeps its key for a 10-second grace period (`VOICE_KEY_SLOT_GRACE_SECS`) for in-flight frames and lagging peers, then is overwritten with random bytes so a member removed at that epoch cannot keep injecting frames under it. Removed members lose decryption because they lack the new exporter secret; added members gain it from the new epoch.

**Slot reuse.** Epochs exactly 16 apart share a slot. The slot arithmetic is unit-tested, and `src-tauri/tests/flows/voice.rs` asserts that a rotation installs the key in the slot senders point at and keeps the previous slot populated through the grace window.

**Defaults.** `KeyProviderOptions::default()` with `key_ring_size = VOICE_KEY_RING_SIZE = 16`: PBKDF2, `LKFrameEncryptionKey` salt, ratchet window 16. These match `livekit-client` JS so a future web peer deriving from the same MLS group can interoperate.

**No opt-out.** Voice E2EE is unconditional. Its cost is microseconds per frame, and an optional mode invites users to misjudge their threat model.

Mobile is LiveKit data-only by product decision; voice, video and screenshare are desktop features.

### 10.3 Audio pipeline (defensive context)

`cpal` capture in 10 ms i16 mono frames → optional RNNoise (`nnnoiseless`) → WebRTC AudioProcessing (AGC2, NS, HPF, AEC; `webrtc-audio-processing`) → LiveKit `NativeAudioSource.capture_frame` → SRTP. The whole pipeline runs in the Rust core; audio never enters the renderer.

### 10.4 Signalling channel

LiveKit data packets carry application events: `new_message` (a wake-up; the ciphertext comes from the DS), `membership_changed`, typing and voice presence, and `enrollment_requested`. The last is published by the DS and carries the verification code in cleartext. That is acceptable because the code is not secret and authenticates nothing on its own; it is the human comparison channel for §5.1. LiveKit operators see all of these events. They do not see message ciphertext, MLS state or private keys.

---

## 11. Rate Limiting, Block Enforcement, Abuse Surfaces

### 11.1 OTP request rate limiting

The DS throttles at two scopes:

- **Per mailbox** (`pollis-delivery/src/otp.rs`): 30 s resend throttle, 3 codes per window, and a 15-minute mailbox lockout on the next wrong code once 5 have failed, held in the DS database (§4).
- **Per client IP** (`pollis-delivery/src/ratelimit.rs`): fixed windows over the unauthenticated OTP endpoints, keyed on a hash of the client IP: the edge Worker strips every IP header and forwards only `X-Pollis-Client-Bucket` (an HMAC of the IP), which the DS hashes again under a per-process key. No plain IP reaches the DS (`docs/metadata-retention-policy.md`). This covers a client spraying requests across many addresses to email-bomb mailboxes or burn Resend quota, which the per-mailbox limit cannot.
- Resend's own reputation and per-key limits sit underneath both.

### 11.2 PIN attempt rate limiting

Local, per user: 10 attempts, then the wrapped keys are deleted. No backoff. See §3.3.

### 11.3 Enrollment verification code

8 Crockford base32 characters (40 bits), single-use within the request's 10-minute TTL, compared in constant time. It is derived from the new device's ephemeral public key (#793), salted with a length-prefixed `request_id ‖ user_id ‖ created_at` transcript, and the approver compares against its own re-derivation (#1096). Details and attack cost: §5.1.

### 11.4 Block enforcement

`user_block` is directional (A blocking B does not mean B blocks A); enforcement checks both directions, at DM creation (re-checked by the DS) and at send (`messages/send.rs`, `blocks::any_blocked_either_way`). The send check runs in the sender's client; the DS hides a blocked DM from the blocker's listing and suppresses push for it.

DM blocks are deliberately asymmetric in what each side can observe:
- The **blocker** no longer sees the conversation; the DS's DM listing hides channels whose other member the caller has blocked.
- The **blockee** still sees it. Sending appears to succeed and the message is stored in their local `message` table, but it is not encrypted, not posted to the DS, and not announced on LiveKit. The blocker never receives it, and the blockee gets no signal that they are blocked.

This matches Signal and iMessage: a block is not a channel through which the blocker reveals anything.

Group-channel blocks are render-side only. The blocker's client hides blocked senders; their messages are still encrypted, stored and announced normally. MLS is unaware of blocks.

### 11.5 Identity reset (destructive)

`reset_identity_and_recover` (`device_enrollment.rs`) is the destructive recovery path. It requires:

- a verified OTP for `users.email`;
- a constant-time match between the typed `confirm_email` and `users.email`.

It then:

1. Generates a fresh ML-DSA-44 account identity, bumps `users.identity_version`, and replaces the `account_recovery` blob (`POST /v1/account/rotate-identity`, CAS-guarded on `account_key_log`).
2. Removes the user from every `group_member`, `dm_channel_member`, `mls_key_package`, `conversation_watermark` and `mls_welcome` row and orphans their other devices. If the user was sole admin it promotes a new admin and hands over `groups.owner_id`. Groups and DMs left empty are torn down table by table (`pollis-delivery/src/teardown.rs`). The `users` row survives: this is a reset, not a deletion.
3. Wipes the local SQLCipher DB and its WAL/SHM.
4. The DS writes a `security_event` of kind `identity_rotated` inside the rotation transaction, naming the authorising credential (`credential=session` here, `credential=signature` for a rotation from an enrolled device). The client cannot suppress it.

**With the OTP session as credential, steps 1 and 2 are one server-side transaction.** A pre-enrollment device has no signing key, so `rotate-identity` accepts a verified-OTP session, and the DS treats that credential as meaning a full reset: `apply_rotate_identity` (`pollis-delivery/src/account.rs`) runs the whole wipe (memberships, key packages, every device except the one the session was minted for, taken from the session record) in the same transaction as the rotation and the audit row. No server state exists in which a session-minted key sits on an account that still has its memberships and devices. The client's follow-up `reset-recover` call is an idempotent no-op on this path. A device-signed `rotate-identity` is a plain rotation, and there the client's `reset-recover` does the wipe.

**The reset request also deletes the account's pending Welcomes.** Welcomes live in the separate commit-log database, so they cannot join the main transaction. Once that transaction commits, the same request (the session `rotate-identity`, or `reset-recover`) deletes every pending Welcome addressed to the account, along with the commit-log state of conversations the wipe tore down. If that delete fails, the request fails, so a reset is never reported complete while Welcomes remain; rerunning the reset repeats both halves. No separate client call is needed to remove them.

Every other device the user enrolled is cryptographically orphaned: its account private key no longer matches `account_id_pub`, so its `device_cert` no longer verifies and its leaves are not admitted to new commits.

**A reset starts the account over; it never carries it across.** The session path can never produce a rotated key that keeps the account's memberships or leaves its other devices enrolled. Every reset is recorded as a server-authored `identity_rotated` row on the user's Security page, and the user's other devices stop working on their next use. Tests: `pollis-delivery/tests/reset_session.rs`.

---

## 12. Key Material Summary

| Material | Algorithm | Where it lives | Where it does not live |
|---|---|---|---|
| Account identity private | ML-DSA-44 seed (32 B) | Keystore `account_id_key_wrapped_{uid}` under the PIN KEK (and, on the file backend, a second AES-256-GCM layer under a machine-bound KEK, §3.5); `AppState.unlock` (zeroizing) | Unwrapped on disk; any server as plaintext |
| Account identity public | ML-DSA-44 (1312 B) | `users.account_id_pub`; `account_key_log`; local `mls_kv` indirectly | — |
| Secret Key (recovery) | 150-bit Crockford base32 | The user's offline copy | Any Pollis system |
| Recovery wrap key | HKDF-SHA256 → 32 B | Derived on demand from Secret Key + per-user salt | Stored anywhere |
| Device MLS signing private (one per scheme) | ML-DSA-44 seed (32 B), used for `CS_PQ` leaves and DS request auth; Ed25519 (32 B), still minted so older code points stay readable | Local `mls_kv` (SQLCipher), keyed by scheme | Off-device |
| Device MLS signing public (one per scheme) | Ed25519 (32 B) / ML-DSA-44 (1312 B) | `user_device.mls_signature_pub` / `mls_signature_pub_pq`; local `mls_kv`; both bound by one v2 `device_cert` | — |
| Device cert | ML-DSA-44 signature (2420 B) by the account key over both device publics | `user_device.device_cert` | — |
| MLS leaf / commit / Welcome material | TreeKEM, RFC 9420 | Local `mls_kv` (SQLCipher) | — |
| MLS HPKE init private | X-Wing (X25519 + ML-KEM-768) decapsulation key | Local `mls_kv` (SQLCipher) | Off-device |
| Published KeyPackages | Public halves, `CS_PQ` | `mls_key_package`, suite-tagged, claimed once | Any private half |
| MLS application secrets | RFC 9420 | Ephemeral, per epoch | Persisted past their epoch |
| SQLCipher DB key | 32 random bytes | Keystore `db_key_wrapped_{uid}` under the PIN KEK (§3.5); `AppState.unlock`; on mobile with rich notifications on, also `notify_db_key_{uid}` under the OS-held keystore KEK only (§3.8) | Unwrapped on disk (desktop); off the device |
| PIN | 4 ASCII digits | The user's head | Disk or wire |
| PIN KEK | Argon2id → 32 B | Derived at unwrap time | Stored anywhere |
| OTP | 6 digits | DS memory, as a salted hash; 10-min TTL; attempt-capped | Disk; the client |
| Enrollment ephemeral private | X25519 (32 B) + ML-KEM-768 seed (64 B) | `AppState.enrollment_ephemeral_keys` (memory) | Disk, server |
| Attachment key | HKDF-SHA256(ikm = SHA-256 of the plaintext, `pollis-file-key-v2`) → 32 B; for message and Vault files, its input travels only inside the end-to-end encrypted reference | Derived on demand | Persisted; sent to R2 or the DS |
| Ingest key ring (a group moved from Discord, §6.12) | X25519 + ML-KEM-768 pairs, wrapped under keys from the group's MLS epochs | Members' local `ingest_key_cache` (SQLCipher); DS wrapped only | Unwrapped off a member's device; the relay |
| File key ring (per conversation, files stored before #2109) | Random 32 B keys, wrapped under MLS exporter `pollis-file-kek` | Local `file_key_cache` (SQLCipher); DS `file_keystate` wrapped only | Unwrapped off a member's device |
| Voice frame key | MLS exporter (32 B) → PBKDF2 → AES-128-GCM | LiveKit key provider ring, in memory | Off-device; the SFU |
| Database credentials (`TURSO_TOKEN`, `LOG_DB_ADMIN_TOKEN`) | bearer | DS environment only (§8) | The client binary |
| `R2_ACCESS_KEY_ID` / `R2_SECRET_ACCESS_KEY` | SigV4 | DS environment only | The client binary |
| `LIVEKIT_API_KEY` / `LIVEKIT_API_SECRET` | JWT signing | DS environment only | The client binary |
| `POLLIS_PSEUDONYM_KEY` | DS-only derivation root: HKDF-SHA256 → separate HMAC keys for LiveKit room names, participant identities and the sign-in code limit table (`otp_mailbox`) | DS environment only | The client binary; the LiveKit server |
| `RESEND_API_KEY`, `EXPO_TOKEN` | bearer | DS environment only | The client binary |
| Transparency-log signing key | ML-DSA-44 seed | GitHub Actions secret `STH_SIGNING_KEY` (`docs/sth-signing-key-custody.md`) | The client; the DS |

---

## 13. Design properties

Properties of the design that matter when weighing Pollis against a threat model. Each points to the section with the detail.

1. **Members evict an uncertified leaf rather than decline the commit that added it.** §5.3, §6.4. The DS neither stores nor serves an uncertified KeyPackage and refuses a commit whose Welcome or GroupInfo adds an uncertified leaf; conforming committers refuse uncertified KeyPackages; every replaying member verifies added leaves from the commit itself; a joining device does not enter a tree holding one. A commit the DS has accepted is canonical, so a member that finds such a leaf in it merges it, records `uncertified_mls_leaf` and evicts the leaf, which is in the group until that eviction commit lands. Mitigations: TOFU pins (`batch_check_and_pin_account_keys`, refs #277) run before adds and anchor the leaf check; the account-key log (#330, §6.9) makes key swaps publicly auditable (limits in item 6).
2. **The PIN is a short local factor.** §3.1, §3.3. A 4-digit PIN has 10⁴ values. Each guess costs ~250 ms of Argon2id, and the 10th wrong PIN deletes the wrapped keys. On the file keystore backend the wrapped blobs are also sealed under a machine-bound key (§3.5).
3. **Avatars and group icons are public R2 objects.** §9.4. Anyone who obtains an `avatar_url` / `icon_url` can fetch the image without authentication.
4. **No Megolm-style key backup, by design.** §6.8. Pre-join Pollis messages are not recoverable (history a group brings from Discord is readable by every member, §6.8), and a new device starts empty unless the user copies history to it from another of their enrolled devices (#1735: device to device, sealed end to end; no key moves and the server holds nothing it can decrypt). The product principle (`CLAUDE.md`) accepts this.
5. **Rich notifications are a user choice (#1599).** §3.8. With *Name and message* or *Name only*, the phone keeps the database key in the device keystore so notifications can be decrypted without the PIN: the Signal/WhatsApp model, where the OS sandbox and device encryption protect the data. Setting *Nothing* removes the escrow and the PIN alone protects the database. Desktop never escrows.
6. **Account-key transparency detects a swap; it does not block one.** §6.9. Client checks are advisory: they alert and never block a send. The tree has no VRF, so the user set and rotation cadence are enumerable. `pollis-verify` lets anyone audit the logs.
7. **Soft recovery is a full reset.** §11.5. A reset needs a verified OTP and a matching email, starts the account over with a new identity, and is atomically a full membership and device wipe; it never carries the account's conversations or devices across. It is recorded as a DS-authored `identity_rotated` event.
8. **The DS stores no sender with an envelope.** §1.2. Sealed sender, size padding and signalling minimization are shipped. Conversation existence, member counts and the `user_id`-keyed graph are visible to the DS and Turso. IP hiding is the opt-in relay overlay, off by default. Post-quantum confidentiality (#454) and authentication (#668) are claimed with the scope in §6.1 and §6.10: forward-only from each group's migration.

---

## 14. References

**Core standards**
- RFC 9420: *The Messaging Layer Security (MLS) Protocol*. Barnes et al., 2023.
- RFC 9180: *Hybrid Public Key Encryption (HPKE)*. Barnes, Bhargavan, Lipp, Wood, 2022.
- RFC 9106: *Argon2 Memory-Hard Function for Password Hashing and Proof-of-Work Applications*. Biryukov, Dinu, Khovratovich, Josefsson, 2021.
- RFC 8032: *Edwards-Curve Digital Signature Algorithm (EdDSA)*. Josefsson, Liusvaara, 2017.
- NIST FIPS 204: *Module-Lattice-Based Digital Signature Standard (ML-DSA)*, 2024. Account identity keys, device certs, DS request auth, transparency-log tree heads, MLS leaves (§6.1).
- NIST FIPS 203: *Module-Lattice-Based Key-Encapsulation Mechanism Standard (ML-KEM)*, 2024. The post-quantum half of X-Wing (§6.1).
- RFC 7748: *Elliptic Curves for Security* (X25519). Langley, Hamburg, Turner, 2016.
- RFC 5869: *HMAC-based Extract-and-Expand Key Derivation Function (HKDF)*. Krawczyk, Eronen, 2010.
- RFC 8439: *ChaCha20 and Poly1305 for IETF Protocols*. Nir, Langley, 2018.
- `draft-irtf-cfrg-xchacha`: *XChaCha: eXtended-nonce ChaCha and AEAD_XChaCha20_Poly1305*. Arciszewski.
- NIST SP 800-38D: *Galois/Counter Mode (GCM) and GMAC*. Dworkin, 2007.
- RFC 6962 / RFC 9162: Certificate Transparency (Merkle tree, STH and proof formats used in §6.9).
- RFC 5763 / RFC 5764: DTLS-SRTP. Rescorla, McGrew, 2010.
- AWS SigV4, used by the DS presigner (§9.3), not the client. https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_aws-signing.html

**Implementations relied upon**
- OpenMLS (https://github.com/openmls/openmls), with the RustCrypto provider.
- SQLCipher (https://www.zetetic.net/sqlcipher/): AES-256-CBC + HMAC-SHA512, page-level.
- LiveKit (https://livekit.io/): WebRTC SFU. The Rust `livekit` crate's `FrameCryptor`, keyed from the MLS exporter (§10.2).
- `keyring` (https://crates.io/crates/keyring): macOS Keychain, Secret Service, Windows Credential Manager.
- Cloudflare R2 (https://developers.cloudflare.com/r2/): S3-compatible object storage.

**Comparable products**
- **Signal / WhatsApp / Messenger Secret Conversations:** Signal Protocol (X3DH + Double Ratchet), pairwise sessions, Sender Keys for groups. Pollis uses MLS for better asymptotic group cost and continuous group authentication. It has Signal-style 60-digit safety numbers with TOFU pinning (§5.4) on top of per-device cross-signing (§5.3), backed by the account-key transparency log (§6.9). Cross-signing covers server-injected devices; safety numbers, pinning and the log cover a swapped account key.
- **Wire / Element X / Webex:** also MLS. Their public deployments use the RFC 9420 mandatory suite `0x0001`, which Pollis ran until #669; Pollis now runs the PQ suite `0x0052` (§6.1).
- **Matrix / Element (legacy):** Megolm + Olm, with server-side key backup, which Pollis deliberately omits.
- **Slack / Microsoft Teams:** TLS in transit, server-side at-rest encryption, no E2EE for messages or media. Their operators can read content; Pollis's cannot.
- **Discord:** no E2EE for messages. The DAVE protocol (MLS key agreement, SFrame media encryption) provides E2EE for audio and video in DMs, group DMs, voice channels and Go Live since September 2024. Pollis's voice design (§10.2) has the same shape; its messages are also E2EE.
- **iMessage:** pairwise E2EE per device with per-user fan-out at send time. iCloud Messages backup is held under Apple's keys unless the user enables Advanced Data Protection (iOS 16.2+, December 2022). Pollis uses MLS group state and has no backup of any kind.
- **1Password:** Secret Key + master password, with PBKDF2-HMAC-SHA256 (650k iterations as of 2023) and the Secret Key mixed into the KDF. Pollis pairs a high-entropy Secret Key with a low-entropy local factor too, but uses Argon2id for the PIN, and its Secret Key wraps the account identity key on the server (HKDF-SHA256 + AES-256-GCM) rather than feeding the PIN KDF. Pollis splits device unlock (PIN) from server-side recovery (Secret Key).
