# Mobile store-compliance answer drafts (WS4 / #708 / PL-20)

**Status: DRAFTS for the owner to file. This repository cannot file any of these.**
Everything below is engineering's best reading of the questionnaires so the owner has an
accurate starting point to transcribe into App Store Connect, Google Play Console, and (for
export compliance) the U.S. Bureau of Industry and Security (BIS) / NSA. The *in-repo* half of
this ticket — `mobile/PrivacyInfo.xcprivacy` + the `expo.ios.privacyManifests` wiring in
`app.json` — is done and lives alongside this file. The store forms and the export filing need
accounts and a legal declaration that only the owner holds (WS4/PL-17 registers those accounts).

> **Export-control caveat.** The encryption / EAR analysis below is an engineering reading, not
> legal advice. U.S. export law carries real penalties. Confirm the ECCN, the license exception,
> and whether any filing is owed against current BIS guidance (and/or counsel) before relying on
> it. The *exporter of record* is **Pollis Inc.** (§2), which is responsible for any filing.

---

## 0. What data Pollis actually collects (the source of truth for every form)

This section was derived directly from the remote schema
(`pollis-schema/migrations/000000_baseline.sql`, the `users` table) and the mobile sign-in /
profile code, then reconciled against **`docs/metadata-retention-policy.md`** (PL-14, #702), which
landed while this ticket was in flight. That policy is the authoritative account of *what is kept
and for how long*; this section is the mobile-collection view of the same facts. Where the two ever
disagree, the retention policy wins and this table is the bug.

Server-visible (Turso, plaintext) account/directory metadata, all **linked to the user**:

| Data | Where | Collected on mobile? | Evidence |
|---|---|---|---|
| **Email address** | `users.email` (NOT NULL UNIQUE) | **Yes** — the sole sign-in identifier (email → OTP → PIN). | `pollis-core/src/commands/auth.rs` `verify_otp`; `mobile/app/(auth)/email.tsx` |
| **Username / handle** | `users.username` (NOT NULL UNIQUE) | **Yes** — account handle, editable in Account → Profile; directory-searchable. | `pollis-core/src/commands/user.rs`; `mobile/app/self/user-settings.tsx`, `mobile/app/dm/new.tsx` |
| **Display / preferred name** | `users.preferred_name` (nullable) | **Yes, optional** — user-set profile name. | migration `000001_user_preferred_name.sql`; `mobile/app/self/user-settings.tsx` |
| Phone number | `users.phone` (nullable) | **No** — column exists but the mobile app has no phone input and never writes it. | schema only; no mobile UI |
| Avatar | `users.avatar_url` | Optional — points to a **public, unencrypted** R2 object (profile decoration, not message content; anyone with the URL can fetch it). | `pollis-core/src/commands/r2.rs` "Public objects (avatars, group icons)" |
| Message content, attachments | `message_envelope.ciphertext`, R2 blobs | Transmitted as **E2EE ciphertext only** — the server/developer **cannot** read plaintext (MLS, RFC 9420). | `docs/security-whitepaper.md`; `docs/metadata-minimization-design.md` |
| Reactions | `message_reaction` (message, user, emoji) | **Yes** — stored so members see them; readable by the server. | migration `000000_baseline.sql`; `pollis-core/src/commands/messages/reactions.rs` |
| Push token | `push_token` table | **Yes** — device push token, best-effort, for content-free notifications. Payload carries a fixed title/body plus `{ h }` — an opaque per-notification handle resolved over the app's own authenticated channel — never the conversation, a sender, or a preview. Retained until the device re-registers or the account is deleted; **no expiry sweep** for uninstalled apps. | migration `000006_push_token.sql`; `mobile/lib/push/`; retention policy §4 |
| Device id / device name | `user_device` | **Yes** — app-generated per-device id + optional device name (device management). | schema; `mobile/app/self/security.tsx` |
| Source IP | **not stored anywhere** | Read for rate-limit keying only (`CF-Connecting-IP` → in-process counter, pruned, not persisted, does not survive a restart). Cloudflare as our edge necessarily sees it, as does any transit provider. | `pollis-delivery/src/ratelimit.rs`; retention policy §3 |

**We do NOT collect:** precise/coarse location, contacts, calendar, photos library (beyond media
the user deliberately sends), health/fitness, financial info, browsing history, search history,
advertising identifiers, or any analytics/crash/telemetry (no analytics or crash SDK is linked).
**No tracking. No data sold or shared for advertising. No third-party ad SDKs.**

Third parties that receive data act as **service providers / processors**, not independent
controllers: Turso (encrypted envelopes + directory metadata), Cloudflare R2 (encrypted blobs),
LiveKit (E2EE-opaque realtime signalling / wake-ups), Expo + APNs/FCM (content-free push).

---

## 1. iOS privacy manifest — `PrivacyInfo.xcprivacy` (DONE in-repo)

Delivered as `mobile/PrivacyInfo.xcprivacy` and wired via `expo.ios.privacyManifests` in
`mobile/app.json`. `expo prebuild` renders that block into `ios/mobile/PrivacyInfo.xcprivacy` and
links it into the app target, so an EAS/prebuild iOS build includes it automatically (`ios/` is
gitignored / regenerated, which is why the wiring lives in `app.json` rather than a committed
`ios/` file; the standalone `.xcprivacy` is the reviewable mirror).

**Collected data types declared:** Email Address, User ID (username + account/device ids), Name
(optional display name) — each **linked = true**, **tracking = false**, purpose **App
Functionality** only. Message content is deliberately **not** declared as collected: it is E2EE
and the developer cannot access it (same posture as Signal/WhatsApp for message bodies).

**Tracking:** `NSPrivacyTracking = false`, `NSPrivacyTrackingDomains = []` (we do not track).

**Required-reason APIs — audited against the actual installed dependency tree**
(`mobile/node_modules`, Expo SDK 55 / RN 0.83.6), not guessed:

Third-party SDKs ship their **own** `PrivacyInfo.xcprivacy`, and Apple unions every linked
manifest, so we do **not** re-declare their usage. Evidence (files present in the tree):

| Required-reason API | Reason code(s) | Declared by (self-covered) |
|---|---|---|
| `…CategoryFileTimestamp` | `C617.1` | `react-native/React/Resources/PrivacyInfo.xcprivacy`, `expo-application` |
| `…CategoryFileTimestamp` | `0A2A.1`, `3B52.1` | `expo-file-system/ios/PrivacyInfo.xcprivacy` |
| `…CategoryUserDefaults` | `CA92.1` | `react-native` core, `expo-constants`, `expo-notifications` |
| `…CategoryDiskSpace` | `E174.1`, `85F4.1` | `expo-file-system` |

**What the app-level manifest adds on top** (first-party code that ships no manifest of its own):

- **`NSPrivacyAccessedAPICategoryFileTimestamp`, reason `C617.1`.** The `pollis-native` Rust
  turbo-module statically links SQLite/SQLCipher (`rusqlite` with `bundled-sqlcipher`, see
  `pollis-core/Cargo.toml`). SQLite's Unix VFS `stat`/`fstat`/`lstat`s the local database + the
  file-backed keystore, both inside the **app container** — exactly what `C617.1` covers. This is
  the one required-reason API our own binary contributes that no pod declares, so it is declared
  at app level.

**Deliberately NOT declared:**

- `…CategoryUserDefaults` and `…CategoryDiskSpace` — used only by the RN/Expo pods above, which
  self-declare. Our Rust code uses neither (`NSUserDefaults` is never called; SQLite does not
  `statfs` for free space). Re-declaring them at app level would be over-broad.

- **`NSPrivacyAccessedAPICategorySystemBootTime` — UNVERIFIED, intentionally omitted for now.**
  The audit found exactly one reference to `mach_absolute_time` in the installed tree:
  `node_modules/@livekit/react-native-webrtc/ios/RCTWebRTC/ScreenCapturer.m`. That package ships
  **no** `PrivacyInfo.xcprivacy`. Whether it is linked into the shipping binary is unsettled:
  voice/video and screen-share are excluded by product decision (#343), and per `mobile/CLAUDE.md`
  the WebRTC Expo config plugins are deliberately absent, so the intended build does not activate
  it — but RN autolinking may still pull the pod in unless it is explicitly excluded. **Action for
  the owner / the EAS build (PL-18):**
  1. Confirm whether `@livekit/react-native-webrtc` is autolinked into the iOS target
     (`npx expo prebuild -p ios` then inspect `ios/Podfile.lock` / the Pods project).
  2. If it is **not** linked → no change; SystemBootTime stays out.
  3. If it **is** linked → either exclude it until voice lands under #343 (preferred, matches the
     "not activated" stance), **or** add `NSPrivacyAccessedAPICategorySystemBootTime` with reason
     `8FFB.1` to `app.json` `privacyManifests` (and this file). A used-but-undeclared API is an
     App Store rejection (ITMS-91053), so this must be resolved at build time, not guessed now.

**Validation:** the plist was parsed with Python `plistlib` (`plutil` is macOS-only; `xmllint`
is not installed on the build box) — parses clean, all keys present. `app.json` re-validated as
JSON.

---

## 2. Export compliance (encryption) — iOS and Android

**Last checked: 2026-12-04, against `main` (mobile 1.0.46) and the live store records.**
§2.1 and §2.4 are facts read from the code, the dependency tree and the stores. §2.2 and §2.3 are
an engineering reading of the rules, not legal advice. §2.5 lists what is still open; those items
are the owner's to decide.

**Exporter of record: Pollis Inc.** The App Store listing has been published under the company's
Apple team (`8JT3WH45NZ`) since 2026-10-28. The retired personal team (`9JF7WWYMU2`) only ever
held an app record that never passed review. Any filing (§2.3) names Pollis Inc. as the
manufacturer/exporter. On Google Play the listed seller is Pollis Inc., but
`docs/store-listing.md` §6 records the Play developer account as a personal account
(2026-10-02). See §2.5 item 3.

### 2.1 What the mobile app actually ships

Pollis is an **end-to-end-encrypted messenger**, and encryption is its primary function. It
uses only standard, published algorithms and has no proprietary cryptography. The table covers
what the store binaries link: `pollis-core` built with `--no-default-features`
(`mobile/modules/pollis-native/ubrn.config.yaml`), plus the JS/native packages in
`mobile/package.json`.

| Purpose | Algorithms | Implementation | Where |
|---|---|---|---|
| Message E2EE (MLS, RFC 9420) | Ciphersuite `0x0052`: X-Wing KEM (ML-KEM-768 + X25519) for HPKE, ChaCha20-Poly1305, SHA-384 / HKDF, **ML-DSA-44** signatures. The only suite on which groups are created. | `openmls` 0.8 + `openmls_rust_crypto` (RustCrypto: `ml-kem`, `ml-dsa`, `x-wing`, `chacha20poly1305`) | `pollis-core/src/commands/mls/provider.rs` (`CS_PQ`); `docs/pq-hybrid-mls-design.md` |
| Account and device signatures | ML-DSA-44 for the account identity key, device request signing (`X-Pollis-*`) and every Pollis-owned signature. Ed25519 for the device certificate the relay handshake checks. | `ml-dsa`, `ed25519-dalek` | `pollis-core/src/mldsa.rs`, `pollis-device-cert` |
| History copy between own devices (#1735) | ML-KEM-768 + X25519 combined through HKDF, XChaCha20-Poly1305 for the chunks | `ml-kem`, `x25519-dalek`, `chacha20poly1305` | `docs/history-transfer-design.md` |
| Attachments and the media cache | AES-256-GCM, SHA-256 | `aes-gcm` | `pollis-core/src/commands/r2*` |
| Transport: DS API, media, relay | TLS 1.3 through `rustls` 0.23 on the `pollis-tls` provider: ring's suites, with the **hybrid X25519MLKEM768** key exchange offered first on every connection (#2310). HTTP/2 over TLS (`reqwest`) and **HTTP/3 over QUIC** (`quinn` + `h3`, same provider, #2357). | `pollis-tls`, `rustls`, `ring`, `ml-kem`, `quinn`, `h3` | `pollis-tls/`, `pollis-core/src/net/quic/` |
| Local database at rest | SQLCipher 4 page encryption (AES-256 with HMAC-SHA512 page authentication) under a raw 256-bit key sealed under the PIN. **iOS: CommonCrypto** (`bundled-sqlcipher`). **Android: RustCrypto** through the `pollis-sqlcipher` provider. | `rusqlite` / `pollis-sqlcipher` | `pollis-core/Cargo.toml` (per-target `rusqlite`), `pollis-core/src/db/local.rs` |
| Device keystore at rest | AES-256-GCM in Rust under a key-encryption key held by the **iOS Keychain** / **Android Keystore** | `aes-gcm`; OS keystores | `pollis-core/src/keystore.rs` |
| Realtime events (data only, no media on mobile) | WebRTC data channels (DTLS) and WSS signalling to the LiveKit SFU | `livekit-client` + `@livekit/react-native-webrtc` | `mobile/lib/realtime/` |
| OS services | HTTPS for Expo push registration and OTA update fetches (OS HTTP stack); RSA signature *verification* of OTA manifests (authentication only); Keychain / Keystore via `expo-secure-store` | Apple / Google platform crypto, `expo-updates` | `mobile/app.config.js`, `mobile/CLAUDE.md` → "OTA updates" |

**No OpenSSL on mobile.** It was removed in #2305: iOS SQLCipher uses CommonCrypto and Android
SQLCipher uses `pollis-sqlcipher`. Checked with `cargo tree -p pollis-core --no-default-features
--target aarch64-apple-ios` and `--target aarch64-linux-android`. Neither tree contains
`openssl-sys` or `aws-lc`, and both contain `pollis-tls`, `rustls`, `ring`, `quinn`, `h3`,
`ml-kem`, `ml-dsa` and `x-wing`.

For any form that asks for a one-line description: *"End-to-end-encrypted messaging app. Uses
standard published algorithms only: MLS (RFC 9420) with ML-KEM-768/X25519 (X-Wing),
ChaCha20-Poly1305, AES-256-GCM, SHA-2, HKDF, ML-DSA-44 and Ed25519; TLS 1.3 (including hybrid
X25519MLKEM768) and QUIC for transport; SQLCipher for local storage."*

### 2.2 Classification (engineering reading)

The app uses only standard cryptography and is publicly available as mass-market consumer
software. It is sold through public stores, installed by the user without the supplier's help,
and its cryptography cannot be changed by the user. That fits the **Cryptography Note (Note 3
to Category 5, Part 2)**, which makes it a self-classified **ECCN 5D992.c** item exported under
**License Exception ENC, EAR §740.17(b)(1)**. Note 4 ("cryptography ancillary to the primary
function") does **not** fit a messenger whose primary function is encryption. Post-quantum
algorithms do not change this: ML-KEM and ML-DSA are published NIST standards (FIPS 203 /
FIPS 204), and X-Wing and X25519MLKEM768 are published IETF constructions.

The same reading covers the desktop app, the CLI and the Android sideload APK. They share
`pollis-core` and its algorithms.

### 2.3 Filings with the U.S. government

- **Encryption registration (ERN).** Not part of this route. BIS removed the encryption
  registration requirement in 2016.
- **CCATS (classification request).** Not needed for the §740.17(b)(1) self-classification
  route. A CCATS is for the (b)(2)/(b)(3) paths.
- **Annual self-classification report (Supplement No. 8 to Part 742, to `crypt@bis.doc.gov`
  and `enc@nsa.gov`, due February 1): open, see §2.5 item 1.** Earlier versions of this doc said
  the report "must still be filed". That predates checking BIS's March 2021 rule (86 FR 16482).
  As commonly summarised, that rule removed the report for most mass-market items under
  §740.17(b)(1) and kept it for a narrower set (mass-market components, chips/chipsets,
  executable software for them, and similar). Whether a finished consumer app is outside that
  set, and so owes no report, is the open question.

### 2.4 What the stores record today (read-only check, 2026-12-04)

**App Store Connect** (app `6827840396`, `com.pollis.ios`, Pollis Inc.):

- `mobile/app.json` → `expo.ios.infoPlist.ITSAppUsesNonExemptEncryption: false`. There is **no**
  `ITSEncryptionExportComplianceCode`.
- Every recent build (1.0.39 → 1.0.46, build numbers 1003900–1004600) records
  `usesNonExemptEncryption: false`.
- There are **no** App Encryption Declarations on the app record.
- Availability: 174 of 175 territories. **France is not available** (`available: false`,
  `CANNOT_SELL`), and `availableInNewTerritories` is on.
- App Review approved the Pollis Inc. record with these answers (1.0.20, 2026-11-05). Every
  version since has used the same answers and raised nothing about export compliance.
  Approval only means Apple accepted the declaration; it is not a legal clearance.

What the `false` value means is Apple's, not the EAR's. The key asks whether the app needs
Apple's export-compliance **documentation**. Apple asks for none from an app that uses only
standard algorithms and is not distributed in France, where the ANSSI declaration must be
uploaded. That is why the value is `false` even though the app is an encryption item. An
earlier `true` draft was refused at upload (ITMS-90592), because `true` needs an approved
Encryption Documentation record and its code in the binary.

**If France is ever added on iOS:** file the ANSSI declaration, create the Encryption
Documentation in App Store Connect with the receipt, wait for approval, then set
`ITSAppUsesNonExemptEncryption: true` **and** `ITSEncryptionExportComplianceCode: "<code>"` in
`mobile/app.json` → `expo.ios.infoPlist` before the next upload. Builds already in the store
keep their own value.

**Google Play** (`com.pollis.mobile`): Play Console has no export-compliance questionnaire.
Export compliance is the developer's own responsibility under the Developer Distribution
Agreement. The production track (1.0.46) is available in 177 countries, **France included**.
The sideload APK (pollis.com/android) and the desktop downloads are not limited by country either.

### 2.5 Needs Dan's decision

1. **Whether Pollis Inc. files the annual BIS/NSA self-classification report.**
   - *Facts:* mobile, desktop and the CLI are each self-classified 5D992.c under §740.17(b)(1)
     (§2.2). The March 2021 BIS rule narrowed which mass-market items need the report (§2.3).
     Nothing has been filed for 2026 so far as this repo records. The next due date is
     **2027-02-01**, covering items first exported in 2026.
   - *Options:* (a) file it anyway. It is one CSV email (product name, ECCN 5D992.c,
     authorization type, item description, manufacturer Pollis Inc.).
     (b) Confirm with counsel or BIS that a finished consumer app falls outside the post-2021
     reporting set, and record that conclusion here.
2. **France on Google Play (and the sideload APK / desktop).**
   - *Facts:* iOS deliberately excludes France until an ANSSI declaration exists. Play
     production, the sideload APK and the desktop downloads are available in France. French
     law (Law 2004-575, Arts. 29–30; décret 2007-663) covers supplying means of cryptology in
     France, whatever the store. Apple enforces it at upload; Google does not.
   - *Options:* (a) file the ANSSI declaration (one-time, free), which also opens France on iOS
     (§2.4). (b) Remove France from Play's country availability to match iOS, accepting that the
     APK and desktop downloads are not geo-limited. (c) Keep the current mix.
3. **The Play developer account type.**
   - *Facts:* `docs/store-listing.md` says the seller name on both stores is Pollis Inc. It also
     records the Play developer account, as of 2026-10-02, as a personal account under
     `dan@pollis.com`. The App Store account is the company's (team `8JT3WH45NZ`).
   - *Options:* (a) keep it as is. (b) Convert or transfer the Play app to an organization
     account for Pollis Inc., so that both stores name the same exporter of record.

---

## 3. Google Play "Data safety" answers (draft)

Complete in Play Console → *App content → Data safety*. Draft, matching §0:

**Does your app collect or share any of the required user data types?** — **Yes** (collect), **No
sharing** with third parties (Turso / R2 / LiveKit / Expo are processors acting on Pollis's behalf,
not independent recipients — confirm each is configured as a service provider).

**Data types collected** (all: *collected*, **not shared**, **linked to the user**, **not** used
for ads/marketing, **cannot** be requested-to-not-collect except by not using the feature):

| Play data type | Category | Purpose | Notes |
|---|---|---|---|
| Email address | Personal info | Account management, App functionality | Required sign-in identifier. |
| User IDs | Personal info | Account management, App functionality | Username/handle + account/device ids. |
| Name | Personal info | App functionality | Optional display name. |
| Messages (in-app) | Messages | App functionality | **E2EE** — transmitted as ciphertext; developer cannot read. Mark *encrypted in transit*; note E2EE. |
| Photos / videos, Files & docs | Photos and videos / Files and docs | App functionality | Only media the user sends; **E2EE** encrypted blobs. |
| Device or other IDs | Device or other IDs | App functionality (notifications) | Push token + app-generated device id; content-free push only. |

**Security section:**
- **Is your data encrypted in transit?** — **Yes** (TLS everywhere; message content additionally
  **end-to-end encrypted**).
- **Can users request that their data be deleted?** — **Yes** — provide the in-app account-deletion
  path / contact and the deletion URL Play requires. (Confirm the account-deletion flow is wired
  and reachable before answering Yes.)
- **Committed to Play Families policy?** — Not a Families/children app.

**Data types NOT collected** (explicitly answer No): location, contacts, calendar, financial info,
health & fitness, web browsing history, search history, installed apps, audio recordings, and any
analytics/crash/diagnostics.

> **Owner judgment calls to confirm before filing:**
> - Whether to mark Messages / Photos / Files as *collected* at all, given they are E2EE and the
>   developer cannot access them. Google's Data-safety guidance treats "transmitted off device" as
>   collection but recognizes E2EE; the conservative, defensible choice is to declare them
>   *collected + encrypted-in-transit + E2EE, not shared, not for ads*. Do **not** claim they are
>   not transmitted.
> - Confirm each processor (Turso, R2, LiveKit, Expo) is contractually a service provider so
>   "sharing = No" holds.

---

## 4. Age rating answers (draft)

Pollis is an **unmoderated, end-to-end-encrypted communication app**: because content is E2EE, the
operator **cannot** moderate message content by design. Answer the questionnaires honestly on that
basis — do **not** claim content moderation the product cannot perform. This drives the rating
upward (comparable apps: Signal 17+, Discord 17+, Telegram 17+ on the App Store).

**Apple (App Store Connect age-rating questionnaire):**
- Made for Kids: **No.**
- Cartoon/realistic violence, sexual content, nudity, profanity, horror, alcohol/drugs/tobacco,
  gambling, contests: **None** (the *app* contains none of these; it ships no such content).
- **Unrestricted web access:** **No** — there is no in-app browser.
- **User-generated content / the app enables communication or sharing of user-generated content:**
  **Yes** — and it is **not moderated** (E2EE). Answer the UGC/messaging questions truthfully;
  expect the result to land at the mature tier (historically **17+**; map to Apple's current
  2025 tier — 13+/16+/18+ — as the questionnaire dictates).
- Provide standard **safety/UGC controls** you *do* have (block user, report — confirm what exists:
  `user_block` / safety-number verification) in the questionnaire where asked.

**Google Play (IARC questionnaire):**
- Category: **Communication / Social**.
- Complete the IARC questionnaire honestly: **users interact**, **user-generated content is
  shared and unmoderated**, **unrestricted internet access**. No app-supplied violence/sexual/
  gambling content.
- Declare the **interactive elements**: "Users Interact," "Shares Location" — **No** (we don't
  share location), "Shares Info" — as applicable (users can share account handle), "Digital
  Purchases" — as applicable to the supporter/community tier if/when it ships.
- IARC will emit regional ratings (ESRB / PEGI / USK / etc.) automatically from the answers.

> **Owner action:** the exact resulting tier depends on the live questionnaire wording (Apple
> revised its tiers in 2025). File honestly per the above inputs; do not overstate moderation.

---

## 5. Checklist — repo vs. owner

| Item | Owner / Store / BIS | This repo |
|---|---|---|
| `PrivacyInfo.xcprivacy` + `app.json` wiring | — | **DONE** |
| SystemBootTime decision (WebRTC linkage) | verify at EAS build (PL-18) | flagged UNVERIFIED above |
| `ITSAppUsesNonExemptEncryption` value | **`false`** on every recent build (France excluded on iOS); checked 2026-12-04 | done (§2.4) |
| BIS/NSA annual self-classification report | **Needs Dan's decision** (§2.5 item 1) | facts in §2.3 |
| France / ANSSI (Play, APK, desktop) | **Needs Dan's decision** (§2.5 item 2) | facts in §2.4 |
| App Store "App Privacy" nutrition label | **owner files** | drafted (§1, §0) |
| Play "Data safety" form | **owner files** | drafted (§3) |
| Age ratings (Apple + IARC) | **owner files** | drafted (§4) |
| Developer accounts / bundle id / D-U-N-S | **owner** (PL-17) | — |
| Privacy-policy URL + legal text | **owner** (out of scope for #708) | — |
