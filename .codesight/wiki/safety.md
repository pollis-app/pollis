# Safety Numbers & TOFU Pinning

Signal-style contact verification layered on top of MLS. The cryptographic anchor
for *who someone is* in Pollis is `users.account_id_pub` (1312-byte ML-DSA-44,
per-user, never rotates unless the user resets their identity). Every device
cert chains to it, so verifying that one value out-of-band transitively covers
every device the user owns now or in the future.

Turso is untrusted. The server can write any row, including swapping a peer's
`account_id_pub` for one it controls — at which point MLS would happily admit
the attacker's device into a group, because MLS only checks that the *device*
cert signs against the `account_id_pub` it's currently told to use. The defence
against this is at a layer above MLS: Trust-On-First-Use pinning of the
`account_id_pub` itself, with a comparable safety number for explicit
human verification.

## Surfaces

### Safety number derivation

`pollis-core/src/commands/safety.rs::get_safety_number`. 60 decimal digits,
displayed as twelve 5-digit blocks. Per-user 30-digit fingerprint:

```
fingerprint(account_id_pub) = SHA-512^5200 over (version || pubkey || stable_id)
  → take 6 disjoint 5-byte windows → each rendered as 5 decimal digits
```

Iteration count matches Signal's `NumericFingerprintGenerator` default — slow
on purpose so brute-forcing against a truncated display is infeasible.
`FP_VERSION = 0`. Bump it if the derivation ever changes so old and new clients
never display matching numbers under different schemes.

The combined number is the sorted concatenation of both parties' 30-digit
fingerprints. Order independence is enforced by sorting before joining, so
Alice asking about Bob and Bob asking about Alice produce the byte-identical
string. QR payload is `hex(sorted_pubkeys).join(":")` so a scanner can verify
without branching on "is this my key or theirs."

The wire shape is `SafetyNumberInfo { safety_number, status, peer_identity_version,
qr_payload }` (and `PeerVerificationEntry { peer_user_id, verified, key_changed }`
for `list_peer_verifications`). Both clients type it by hand — desktop in
`frontend/src/hooks/queries/useUserProfile.ts`, mobile in
`mobile/hooks/queries/useSafety.ts` — so keep both in step with the Rust
structs. Mobile once drifted (`combined` / `verification`): the profile showed
a blank number and Mark verified never appeared to take (#1278). The Maestro
`dm-safety` flow asserts the 12 blocks and the verify toggle (it was `report`
until #1563 moved the number off the profile).

### TOFU pin store

Local DB table `contact_verification`:

| Column | Notes |
|---|---|
| `peer_user_id` (PK) | Pin is per-USER, not per-conversation. Verifying once propagates everywhere. |
| `account_id_pub` (BLOB) | The pinned key — what we compare future server values against. |
| `identity_version` (INTEGER) | Server's claimed version at pin time. Bumps on account reset. |
| `verified` (INTEGER 0/1) | User explicitly compared safety numbers out-of-band. Derived from the account's synced decision once one exists (#2482, below). |
| `updated_at` | Touched on every pin/update for audit. |

The local user's own row is never inserted — `batch_check_and_pin_account_keys`
explicitly skips `actor_user_id`.

### Detection hooks

Two call sites guarantee every conversation kind is covered:

1. **DM message ingest** — `pollis-core/src/commands/messages/ingest.rs:981`
   calls `batch_check_and_pin_account_keys` for the DM's peers on every incoming
   message. Batched since #875 — one call for the whole peer set, the same
   function `mls::reconcile` uses.

2. **Group MLS reconcile** — `pollis-core/src/commands/mls/reconcile.rs` calls
   `batch_check_and_pin_account_keys` after the roster fetch and before the
   device-pair fetch (around the `1b.` numbered step). One Turso query for the
   entire roster, batched for performance — a 50-person group costs one
   round-trip, not 50. Refs #277 closed the historical hole where only DMs ran
   TOFU and groups had no automatic detection.

### Mismatch behaviour

On detected mismatch, the helper:

1. `UPDATE contact_verification SET account_id_pub = ?, identity_version = ?,
   verified = 0, updated_at = datetime('now')` — the pin is refreshed in place
   to the new key, and the verified flag is cleared.
2. **The local DB records a durable notice (#1605).** The trigger
   `contact_verification_key_change` (`db/local_schema.sql`) inserts a
   `key_change_notice` row (`peer_user_id`, old + new key, `detected_at` UTC
   with ms) whenever a pinned `account_id_pub` actually changes. No Rust writes
   it, so every re-pin path records it — DM ingest, group reconcile, the
   headless notification fetch (iOS Notification Service Extension, Android
   FCM service), and Mark verified re-pinning a newer key. The WHEN clause
   compares the row's OLD value under SQLite's write lock, so the same change
   seen by the extension and then the app writes ONE row (the second UPDATE
   sets the key it already has); a `CHECK` refuses a notice whose old and new
   keys match. Tests: `commands::safety::tests` (unit) and
   `flows::rich_push::a_key_change_seen_headless_shows_once_in_the_app`.
3. Emits `RealtimeEvent::KeyChanged { peer_user_id, peer_identity_version }`
   on the local sink, when there is one (the desktop app). It is only a
   refetch hint now: desktop invalidates the notices and
   `peerVerificationKeys.all`. A headless fetch has no sink, which is why the
   notice, not the event, is the record.
4. Returns success. **Sends are not blocked.** The policy is advisory: the
   line in the timeline is the user-facing signal; the user chooses whether to
   re-verify. Hard-blocking a 50-person group on one rotated key would wreck
   UX without adding security (the warning is the security).

**Where it shows (Signal-style).** `list_key_change_notices(peer_user_ids)`
returns a DM's notices; both clients place each one as a system line in every
DM with that peer — "Your safety number with @x changed. Verify it" — at
`detected_at` among the messages (`placeKeyChangeNotices`, one rule in
`frontend/src/utils/keyChangeTimeline.ts` and `mobile/lib/keyChangeTimeline.ts`,
pinned by `frontend/tests/key-change-timeline.test.ts`). A notice older than the
loaded page waits for that page. Desktop: `KeyChangeNoticeRow` in `MessageList`,
"Verify it" opens the safety-number panel; mobile: `components/chat/KeyChangeNoticeRow`
in `chat/[id]`, the whole line opens `dm/safety`. Notices are per PEER, not per
conversation: the path that noticed the change may be a group reconcile, and
the DM must still show it. They are history, not dismissable warnings (the
in-memory banner and `keyChangeStore` they replaced lost every change made
while the app was closed). The 1:1 DM header carries the verified shield only
while `verified = 1` (desktop `dm-header-verified` / `dm-header-unverified`,
mobile `icon-dm-verified`). Playwright `e2e/safety-number.spec.ts`; Maestro
`scripts/maestro-key-change.sh` (peer `pollis-tui/examples/key_change_peer.rs`).

The `key_changed` boolean from `list_peer_verifications` only fires when the
local pin is *stale* (server moved, local hasn't synced yet); after the helper
runs, both sides match and the boolean returns to false. The cleared verified
flag and the notice are what persist as evidence the swap happened.

## Across your own devices (#2482)

Verifying is a decision about one KEY, and it belongs to the person, not the
device. Each device keeps the account's decisions in the local
`verification_record` table (one per contact: `key_fp` = SHA-256 of the account
key compared, `verified`, `decided_at`), and they sync through the same channel
as read cursors: one blob per account on the DS (`verification_sync`), sealed
with AES-256-GCM under an HKDF key from the account identity key (`info`
`pollis-verification-sync-v1`), padded to the framing buckets. The DS stores and
serves ciphertext only; it learns that the blob changed, its size bucket and
when, never who was verified. `commands/verification_sync.rs`:

- **Merge**, per contact: the later `decided_at` wins; an exact tie goes to "not
  verified". A decision made here is stamped now, or 1 ms after the record it
  replaces if that one is later (a device whose clock runs ahead), so it always
  supersedes what this device last knew.
- **Apply**: `contact_verification.verified` = the record says verified AND its
  `key_fp` is the pinned key's. So a key change un-verifies on every device even
  while the synced record still says verified, and a device whose pin is stale
  never shows a verification of a key it has not seen.
- **Key change**: the TOFU re-pin (`check_and_pin_account_key`,
  `batch_check_and_pin_account_keys`, the headless fetch included) records
  "not verified" for the new key when the account had verified the contact,
  unless the record already verifies exactly that key (the user verified it on
  another device first). The other devices drop the shield on their next
  converge, before they see the new key themselves.
- **New device / first sight**: every first pin (ingest, reconcile, and now
  `get_safety_number`, which pins a contact it has no pin for) applies the
  record, so a device linked later shows the contact verified only if the key
  the DS serves is the one the user verified elsewhere. Pins verified before the
  sync existed get a record on the first converge (`backfill`).
- **Sync**: `refresh_verifications` (pull, merge, push only if ahead) on startup
  / landing, focus / foreground, `realtime_reconnected` and the DS's
  `verifications_changed` nudge; `set_contact_verified` converges in the
  background after recording. A headless fetch only records; the app pushes it
  on its next converge.

Tests: `commands::verification_sync::tests` (rules and seal),
`src-tauri/tests/flows/verification_sync.rs` (two and three devices of one
account through the real DS), `pollis-delivery/tests/verification_sync.rs`
(custody, authz), Playwright `e2e/cross-device-verification.spec.ts`, Maestro
`scripts/maestro-cross-device-verification.sh` (peer `cross_read_peer`).

## Verification UX

- **In the DM, never on a profile (#1563).** The number belongs to a pair —
  your key with theirs — so it lives where Signal and WhatsApp keep it: inside
  the conversation, titled "You & <name>", with the digits, a QR of the digits
  and the Verify toggle. A group DM offers one per other member, never one for
  "the conversation". The profile shows none.
  - Desktop: the DM's right panel lists "Verify safety number" (1:1) or one
    "You & @name" row per peer (group DM) under the members
    (`MembersPanel.tsx`); a row sets `?safety=<peerUserId>` and the panel
    renders `SafetyNumberPanel.tsx` (panel kind `safety`, `useRightPanel`).
    Test ids `safety-number`, `safety-number-digits`, `safety-status`,
    `safety-verify-toggle`; Playwright `e2e/safety-number.spec.ts`.
  - Mobile: the same rows (`components/direct/SafetyNumberRows.tsx`) on DM
    info (`dm/info`) and on the members screen the chat header opens
    (`conversation/info`), pushing `dm/safety` (a pane page on iPad,
    `PANE_PATHS`). Test ids `text-safety-number`, `btn-verify`; Maestro
    `flows/dm-safety.yaml`.
  - The QR encodes the 60 digits, not `qr_payload`: two ML-DSA-44 keys in hex
    are ~5 KB, past what a QR code can hold.
- Shield-check (verified, accent) / shield-alert (key changed, `warning`)
  badges beside a peer in the DM lists and member lists, on both apps (#2481).
  Key changed overrides verified; nothing for yourself or a peer that is
  neither. One component per app, one rule:
  - Desktop `components/ui/PeerShield.tsx`: the sidebar's DM rows
    (`Sidebar.tsx`, `dm-verification-*-<dmId>`), the DMs hub (`DMs.tsx`, same
    ids), a group's Members page (`Members.tsx`, `member-verification-*-<userId>`)
    and the right panel's member rows (`MemberRow.tsx`,
    `right-panel-verification-*-<userId>`); `*` is `changed` / `verified`.
    All read `usePeerVerificationMap`. Playwright `e2e/peer-shield.spec.ts`
    (the mock's `keyChangedPeers` preload stands in for a stale pin).
  - Mobile `components/PeerShield.tsx` (rule in `lib/peerShield.ts`,
    `tests/peer-shield.test.ts`): Direct rows (`icon-dm-{key-changed,verified}-<dmId>`),
    `group/members`, `conversation/info` and `dm/info`
    (`icon-member-{key-changed,verified}-<userId>`). The row's spoken label
    names the state (`dms:list.keyChanged` / `dms:list.verified`). Reads
    `usePeerVerificationMap` in `hooks/queries/useSafety.ts`. Mobile has no
    `KeyChanged` sink, so that hook re-reads the flags when a key-change notice
    is newer than the start of the last read (every ingest refreshes the
    notices); desktop re-reads on the event. Maestro
    `scripts/maestro-key-change.sh` asserts the verified shield in both lists
    and that it clears with the change.
  - The alert is short-lived by design (see the `key_changed` note above): it
    shows only until this device re-pins, which the next DM ingest or group
    reconcile does, and launch catch-ups run both.

## Membership changes are never announced (#1506)

There are no "X joined / X left / X added a device" lines in any timeline —
group channel or DM. They used to come from MLS roster reconciliation, which
made them wrong in exactly the ways that matter: a pending invitee sits in the
desired roster, so the INVITE grafted them into the tree and every channel
announced a "join" for someone who had not accepted (often by raw user id, since
a non-member's name does not resolve); device adds and removes produced lines
too; and the lines lived only in memory, so only clients online at that moment
saw them. Leaves and removals are never announced anywhere.

When `reconcile_group_mls_impl` produces a non-empty commit it still emits
`RealtimeEvent::RosterChanged { conversation_id, epoch_before, epoch_after }` —
locally, and as the cleartext `roster_changed` room wake-up
(`livekit_signalling.rs::roster_changed_payload`) — but only as a refetch hint:
both clients invalidate the member list and the pending-invite list. Neither
carries a user or device id, so there is no diff to compute (the #1084
two-tree-walk diff and `ReconcileOutcome::tree_before` went with the banners).

What replaces the join line is the **"new" tag**: a member's messages carry a
small "new" tag after their name for 7 days after their `group_member.joined_at`,
in every channel of the group (desktop draws it in the Modern skin only; the terminal skin shows no tag). `joined_at` is stamped by the DS when an invite is
ACCEPTED (or a join request / invite link admits them), never at invite time, and
every input is server data the member list already carries, so every device —
including one added later — tags the same messages. The group's creator is never
tagged. One rule, two copies: `frontend/src/utils/newMember.ts` and
`mobile/lib/newMember.ts` (`frontend/tests/new-member.test.ts` pins both and
that they match). The server's zone-less `YYYY-MM-DD HH:MM:SS` is read as UTC;
a 5-minute tolerance covers a sender whose clock runs behind, and a rejoiner's
messages from an earlier stint are not tagged.

Pending invites are shown on the member page instead, under **Invited**
(invitee, who invited, when; `list_group_invites`), where the inviter and the
group's admins can revoke (`revoke_group_invite`) — see
[commands.md](./commands.md).

## Threat model

| Attack | Detection | Action |
|---|---|---|
| Turso swaps a peer's `account_id_pub` | Next DM ingest OR next group reconcile via TOFU helper; permanently visible in the account-key transparency log (#330) | Pin refreshed, verified cleared, a durable key-change line in every DM with them (#1605); swap is absent from / accountable in the published log (`pollis-verify account`, `audit_peer_account_key`) |
| Turso adds a rogue device under an existing user (account-key unchanged), or substitutes an attacker's KeyPackage at claim time | Leaf cross-signing (`mls/device.rs::IdentityDirectory::leaf_verdict`) on the committer — every claimed KeyPackage's leaf key must be the device key the user's account certified — and on every replaying member, from the commit's own Add proposals | The DS neither stores nor serves an uncertified KeyPackage and refuses a commit whose Welcome or GroupInfo adds one (#1851, `pollis-delivery/src/leaf_cert.rs`); the committer refuses the add (package burnt, `refused_uncertified`); a leaf a rogue committer added anyway is recorded as an `uncertified_mls_leaf` security event and evicted by the next honest reconcile, and a joining device refuses a tree that holds it (whitepaper §5.3) |
| Turso adds a rogue device under a *swapped* account-key | Both layers fire: TOFU detects the key swap; cross-sign detects the cert mismatch | Banner + warning |
| Network MITM between two clients (no Turso write) | MLS cipher integrity (ChaCha20-Poly1305 AEAD) | Decryption fails — cannot impersonate anyone |
| A user sets their username to a victim's email address so invites / DM-starts for that address resolve to them (MLS would then admit the squatter, since membership follows whatever id the DS hands back) | Prevented, not detected: the DS refuses any username outside `^[a-z0-9_.-]{3,32}$`, migration `000021` refuses `@` at the schema, and every identifier lookup matches `@`-shaped input against `email` only (`database.md` → users) | The state cannot be created; a legacy `@` username is unreachable by lookup and cannot be saved again |
| Local DB tampering on attacker's own machine | Out of scope — that machine's user can do whatever they want to their own DB |

## Key transparency (verifiable logs)

Implemented in #330 (was the top Roadmap item below). Append-only,
ML-DSA-44-signed Merkle trees (RFC 6962/9162) published at
**https://verify.pollis.com**, domain-separated by STH context so a head for one
tree can never stand in for another:

- **Commit-log tenant** (`pollis-verifiable-log:sth:v2`) — one leaf per MLS
  commit. Closes server-side fork / epoch-regression / replay on the MLS commit
  stream: replaying under its invariant proves no two commits share a
  `(conversation_pseudonym, generation, epoch)`, that `(generation, epoch)` only
  increases lexicographically, and that a new generation opens at epoch 0. The
  `generation` term is the PQ suite lineage (#454 P4). **Since #701 the leaf's
  identity fields are windowed pseudonyms** (`conversation_pseudonym`,
  `sender_pseudonym` = keyless `H(conversation_id[|sender_id]|window)`,
  `window = seq / PSEUDONYM_WINDOW_SIZE`), not raw ids, so an outside scraper can no
  longer build a longitudinal group/activity map; the public invariant is checked
  *within* a window and a member (who knows the real `conversation_id`) verifies
  across windows via `pollis-verify group`. This lands at the next full republish
  (frozen leaf → the #672/#699 key-rotation ceremony). See `docs/transparency.md`.
  **Since #1579 the live commit log is `commit-log-2`** (`/v1/commit-log-2/...`,
  context `pollis-verifiable-log:sth:v2:commit-log-2`), built only by appending to
  persisted leaves (`internal/commit-log-2-leaves.json`, #1580). The first tree
  (`/v1/...`, `sth:v2`) is retired and frozen after it signed forked heads (56, 113,
  129) from the pruned DS table; `/v1/commit-log-reset.json` is the signed reset
  statement (`verifiable-log/src/reset.rs`, domain `pollis-verifiable-log:reset:v1`)
  listing its consistent chain to 137, the forks and older superseded heads.
  `remote` reports the retired tree as RETIRED and fails on anything unlisted; a
  key-set signer for the commit log also counts for `commit-log-2`
  (`key_set_authority_for`).
- **Account-key tenant** (`pollis-verifiable-log:sth:v2:account-keys`) — one leaf
  per account identity-key version, sourced from the append-only
  `account_key_log` table (dual-written with `users.account_id_pub` at signup and
  `reset_identity`). Closes selective targeting + key-history accountability: a
  user's whole key history is publicly checkable and `identity_version` is proven
  monotonic, so a server-swapped `account_id_pub` can no longer hide — it is
  either absent from the published history (caught) or a visible, accountable
  rotation.

- **Binaries tenant** (`pollis-verifiable-log:sth:v2:binaries`, #453) — one leaf
  per released build artifact on the SAME log infrastructure, a third independent
  tenant with its own tree and domain-separated STH context (so a binaries head
  can never be presented as a commit-log or account-key head). Each leaf commits
  to an artifact's reproducible signature-normalized payload hash + its signed sha256
  (`BinaryRecord` / `BinaryInvariant` in `verifiable-log-builder`). The release
  pipeline attests-and-logs every artifact; `pollis-verify release https://verify.pollis.com <tag>` verifies
  that every published artifact for a tag is provably included in the signed
  binaries tree at verify.pollis.com (`/v1/binaries`).

  **Honest scope.** P2 (leaf structure, hashes, pipeline wiring), **P4 — the
  optional in-app "Verify this build" check (`verify_own_build`, #484)**, **P5 —
  Linux payload reproducibility + independent rebuilder (#484)**, and **P3 — a
  keyless cosign/SLSA provenance anchor (#484)** are shipped. On every release the
  `provenance` job in `desktop-release.yml` (permissions `id-token`/`attestations`
  write) emits a keyless **SLSA v1 build-provenance attestation**
  (`actions/attest-build-provenance`) and a **cosign** signature per installer +
  updater bundle — both anchored in the **public Rekor** log via Pollis's GitHub
  Actions OIDC identity, with **no Pollis key on that verification path** — and
  publishes them next to each artifact on `cdn.pollis.com` (the `.intoto.jsonl` at
  exactly the `provenance_uri` each leaf records). Verify recipe:
  `docs/verify-transparency-log.md` §7. What is still **not** proven by the log +
  provenance alone is bit-for-bit reproducibility of *every* platform (asserted
  for the Linux payload only): logging that a signed artifact was published — and
  confirming this build's fingerprint is in the log with a non-Pollis Rekor anchor
  — is a transparency/accountability property, not a proof the macOS/Windows bytes
  were built from the published source; that step is the independent rebuilders'.

  **The recipe in the leaf (#877).** Each leaf's `toolchain` object is the build
  recipe a rebuilder is meant to install. For 258 leaves (v1.3.4 → v1.9.7) it read
  `{"rustc":"unknown","node":"unknown","pnpm":"unknown"}` next to a floating
  runner label, because `scripts/attest-binaries.sh` defaulted the fields and no
  workflow set them. Each build job now writes a
  `pollis-<tag>-<platform>.toolchain.json` sidecar with the real versions and a
  dated runner image (`ubuntu22@20250804.1.0`; the Linux value names the
  capture-helper's image too, since the AppImage embeds a binary built on it), and
  `load_toolchain` **hard-fails** rather than defaulting — a silent default is what
  let 26 releases publish a false recipe with green runs. The existing leaves are
  **not** backfilled: the tree is append-only by design.

  **The build-job environment is the recipe and nothing else.** Every value the
  client bakes via `option_env!` (`pollis-core/src/config.rs`) is a public URL or
  verification key, and those are the only names a `build-*` job of
  `desktop-release.yml` / `cli-release.yml` may write to `$GITHUB_ENV` — whatever
  a build job exports is readable by every crate `build.rs`, proc-macro, pnpm
  lifecycle script and third-party action that runs after it. The account-wide R2
  write key (which writes `cdn.pollis.com`: `install.sh`, `latest.json`, the
  installers) and the LiveKit API secret used to be exported into every build job
  with no consumer there; they are gone, and the R2 key is step-scoped `env:` on
  exactly the `aws s3` upload steps of the publish jobs, read straight from
  `secrets.*`. `scripts/check-build-recipe.py` fails `scripts-check.yml` on any
  build-job export outside the recipe (plus the determinism/signtool toolchain
  flags) and on any `secrets.*` export via `$GITHUB_ENV` in any job of those two
  workflows; `scripts/test-check-build-recipe.sh` re-creates each shape of the
  mistake and asserts it is named.

  **Every third-party action is SHA-pinned.** A `uses: owner/action@v4` names a
  mutable tag, so whoever can move that tag runs code in our jobs — including the
  release jobs that hold the Apple/Windows signing identities, the `cdn.pollis.com`
  write key and the transparency log's append credential (the tj-actions retag,
  CVE-2025-30066, is exactly this). Every `uses:` in `.github/workflows/**` and in
  the composite actions under `.github/actions/**` therefore carries a full commit
  SHA with the resolved version as a trailing comment
  (`actions/checkout@11d5960… # v4.4.0`); `scripts/check-action-pins.py` fails
  `scripts-check.yml` on a tag, a branch, a short SHA, a bare SHA with no version
  comment, or a `docker://` image with no `@sha256:` digest, and
  `scripts/test-check-action-pins.sh` re-creates each of those shapes and asserts
  it is named. Local `./.github/actions/...` references are exempt: they ship in
  the same reviewed commit as their caller. `.github/dependabot.yml` bumps the pins
  weekly so pinning does not mean rotting — a dependabot PR rewrites both the SHA
  and its comment. The three `dtolnay/rust-toolchain` pins are branch heads
  (`stable`, `1.97.0`, `master`), which dependabot cannot bump; those are refreshed
  by hand. Repository/organization settings the pins cannot cover — rulesets,
  release environments, dispatch restrictions — are listed in `docs/ci-trust.md`.

  Two adjacent defects in the same class, also fixed: `attest-and-log` now requires
  `provenance` to have succeeded *and* proves each leaf's `provenance_uri` resolves
  before appending (v1.9.0/v1.9.1 baked permanent 404s), and the R2 retention prune
  no longer deletes the attestations, signatures, SBOMs and recipe sidecars those
  URIs point at.

  **SBOM (#877).** Every release publishes a CycloneDX SBOM covering both the Rust
  and JS dependency graphs (`pollis-<tag>.cdx.json`, from the `--locked` lockfiles
  at the tag; since #1832 generated by `scripts/oss-inventory.mjs`, scoped to what
  the desktop app ships — the mobile app, CLI and DS publish one too, see
  overview.md → "Open-source inventory"). The SBOM is a SLSA provenance subject,
  so its digest is anchored in Rekor, and since #1848 it is a binaries-tree leaf
  too, so a later, quieter SBOM cannot silently replace it. It needs no new
  `Layer` (a deployed verifier cannot decode an unknown variant, so one would
  fail every old verifier): `layer: payload`, `bundle` `sbom`, platform and arch
  `any`, a shape `BinaryInvariant` enforces (`ReleaseDocument` in
  `verifiable-log-builder/src/binaries.rs`). `pollis-verify release` lists it;
  pre-#1848 tags have none and pass as before.

This is the scalable backstop the TOFU layer above always wanted: TOFU catches a
swap only on the next message and only for keys *this* device has seen; the log
makes every user's full history auditable by anyone.

### Client integration

`pollis-core/src/commands/transparency.rs`:

- `self_audit_account_key` — verifies OWN published key history, reusing the same
  `verifiable_log_serve::account::verify_account` the `pollis-verify` CLI runs
  (no re-implementation), and compares the chain's latest version to this
  device's current key. Shown as one line under "Account key" on the Security page of
  both apps (desktop `SecurityPage`, mobile `app/self/security.tsx` through the
  bridge arm, #2476), with the same states as the peer line below.
- `audit_peer_account_key` — the same against a TOFU-pinned peer's pinned key:
  pinned key present in the published history → `ok` (notes a newer version as a
  rotation); pinned key absent from a verifying history → `alarm` (the server
  showed a key it never published). Shown as one line on a peer's profile on
  both apps (desktop `UserProfile`, mobile `app/user/[id].tsx` through the
  bridge arm, #2114): "Checking key…" while it runs, a failure reads as
  `unavailable`, and the line holds its slot in every state.
- `verify_own_build` (#484, binaries tenant) — the in-app "Verify this build"
  check. Computes the running binary's payload hash, pins the served binaries
  key, then runs the SAME `verifiable_log_serve::release::verify_release` the
  `pollis-verify release` CLI runs. The pure `derive_build_verify` maps the
  report to `verified` (our hash is a published payload leaf for `v{version}`) /
  `pending` (tag not yet republished) / `mismatch` (tag present but our hash
  absent, or the tree/served key failed the trust check — the targeted-backdoor
  signal) / `unavailable` (couldn't check). The version/commit are baked in
  (`pollis-core/build.rs`, commit omitted if absent). On-demand only (a mutation,
  never auto-run) and advisory — it never gates launch or update.

  **Mobile (#2480).** The same command name on the bridge (`verify_own_build`
  with a `build` argument) runs `verify_mobile_build`: the JS passes what is
  running (`hooks/queries/useTransparency.ts` `runningMobileBuild`: platform, the
  native app version, and the launched OTA update's id plus its bundle path from
  `lib/otaBundlePath.ts`, expo-updates' own `.expo-internal/<key>.bundle`
  layout). The core hashes that file, then — through the same pin and key-set
  checks (`fetch_trusted_release_with`) — runs
  `verify_release_holding_via_trusting`, which picks the release from the served
  records instead of a tag: `ota_bundle_leaf` takes the newest `ota-bundle` leaf
  for the platform with the bundle's hash, else the newest named for the update
  id (so other bytes under a logged update are a `mismatch`, not `pending`). The
  verdict is `derive_build_verify`'s against that group (`derive_ota_verify`;
  `pending` reworded for an update not yet republished; the commit is the picked
  leaf's, shown only once verified). An install running the JS it shipped with
  answers `unavailable` with `CheckReason::BuildEmbedded`. **The pollis.com APK
  (#2470)** also sends its embedded install channel (`installChannel`, read from
  the native build, never `Constants.expoConfig`); on Android with `sideload` the
  core first checks the APK itself (`verify_sideload_apk`): it finds the installed
  `base.apk` in `/proc/self/maps` (`apk_path_from_maps`, package
  `com.pollis.mobile`; Android keeps it byte-for-byte), hashes it and compares it
  with the `signed` `apk` leaves of `mobile-v<version>` (`MyPayload::Signed`,
  `derive_apk_verify`; the commit comes from `sideload_apk_leaf`). A verified APK
  running an update then checks the update too, and the verdict is the update's.
  Store builds (Play, App Store) are not logged and keep the OTA-only check. UI:
  `mobile/app/self/security.tsx` "This build", `components/self/BuildVerifyLine.tsx`;
  Maestro `flows/build-verify.yaml`.

  **The `exe` layer is what makes this work off Linux.** Originally the app
  compared `sha256(current_exe())` against `payload` leaves — but the `payload`
  leaf is a `sha_tree` of a directory (macOS: the shipped `.app` with Apple's
  signature and notarization ticket normalized out; Windows: the tree extracted
  from the shipped installer with Authenticode normalized out of every PE — both
  #750, both a `SOURCE_DATE_EPOCH`-pinned tar) or a `sha_file` of the *installer*, and an
  installed process has neither preimage. The comparison therefore missed 100% of the time on macOS
  `.app`, Windows NSIS and deb/rpm, rendering the danger-styled "Build not in
  public log" on every genuine signed release. Only the AppImage (whose shipped
  bytes ARE the payload, reachable via `$APPIMAGE`) ever matched.

  The fix is a third `Layer::Exe` leaf per bundle, carrying the sha256 of the
  main executable as installed (`Contents/MacOS/pollis`, `pollis.exe`,
  `usr/bin/pollis`) in `artifact_sha256`, bound to its `payload` leaf through the
  shared `payload_sha256` (the invariant's derived-layer pairing rule, now stated
  over "not payload" so future layers inherit it). Adding an enum variant leaves
  every published leaf's canonical bytes — and every inclusion proof — untouched.
  Client-side, `compute_my_payload` returns a `MyPayload` enum pairing the hash
  with the layer it is meaningful against (`Payload` for AppImage, `Exe`
  everywhere else) so a cross-layer comparison is unrepresentable, and
  `derive_build_verify` filters the tag's artifacts to that layer. A tag carrying
  no leaf of the needed layer — every release ≤ v1.5.2 — is `unavailable`
  ("couldn't check"), never `mismatch`. Tree-invalid and tag-not-found stay loud
  on all platforms; the gate is scoped to the hash comparison alone.

  The `exe` leaf attests the running binary, which is exactly the claim the UI
  makes. It is not a substitute for the `payload` leaf: that remains the
  rebuilders' reproducibility unit, and full payload reproduction off Linux is
  still Phase 5.

  **The Linux payload reproduces only on a matching runner image, and since #944
  the rebuilder checks that rather than assuming it.** An AppImage is not purely
  a function of Pollis source: `linuxdeploy` copies the app's system shared
  libraries off the build runner into the bundle, so a rebuild on a different
  GitHub runner image legitimately yields different bytes from identical source.
  `ReleaseArtifact` therefore carries the leaf's `toolchain` (hence
  `pollis-verify release --json` does too), and `rebuild-verify.yml` compares the
  recorded `runner_image` against the one it ran on before deciding what a byte
  divergence means: `did_not_reproduce` (same image — the real finding),
  `environment_drift` (images differ — inconclusive), or `recipe_unrecorded` (the
  leaf predates #939 and records `unknown`). All three fail the run; only the
  first accuses the shipped binary. `scripts/lib/rebuild-verdict.sh` holds the
  decision and `scripts/test-rebuild-verdict.sh` pins both directions. v1.9.3 was
  published as an unexplained non-reproduction for three days before this
  existed — see `docs/reproducible-builds-residuals.md` §6.

Statuses are `ok` / `pending` / `alarm` / `unavailable`. The log's public key is
pinned in the client; a served key ≠ the pin is a hard `alarm` (any key can sign
a self-consistent forged tree). All checks are **advisory** — they alert, they
never block a send, the same policy as the key-change line above.

**UI surfacing.** Both commands are wrapped by React Query hooks in
`frontend/src/hooks/queries/useTransparency.ts` (`useSelfAuditAccountKey`,
`usePeerAuditAccountKey`) and rendered by the shared, deliberately quiet
`components/Security/AccountKeyAuditLine.tsx` — a single advisory status line
(no modal, no blocker), warning-toned only on `alarm` (amber, where it appends
the report's reason). The **peer** audit shows on the user profile page
(`pages/UserProfile.tsx`, `/user/$userId`); the
**self** audit shows in its own "Account key" section on the security page
(`pages/SecurityPage.tsx`). Mobile mirrors both with `hooks/queries/useSafety.ts`
(`usePeerAuditAccountKey`, `useSelfAuditAccountKey`) and its own
`components/AccountKeyAuditLine.tsx`: the peer line on `app/user/[id].tsx`, the
self line in the "Account key" group on `app/self/security.tsx` (#2476).

### Which key verifies a head (rotation overlap, #875)

A signed head is checked against the **set** of keys the log publishes as
acceptable right now, never against a single key. `public_key.json` carries
`public_key` (the active signer) plus a `keys` array; each entry has a
`not_after`, and a retiring key stays acceptable until its window closes. The set
is turned into verifying keys in exactly one place —
`Bundle::key_candidates(now_ms)` → `PublicKeyDoc::verifying_candidates` in
`verifiable-log-serve/src/bundle.rs` — and every head check goes through
`Sth::verify_any[_with_context]`.

**All five verify paths apply it**, and that uniformity is the contract:

| path | entry point | context |
|---|---|---|
| whole-log audit | `remote::verify_remote` | commit-log-2 + retired default (`sth:v2`) + account + binaries |
| per-group | `group::verify_group[_in_bundle_with_context]` | commit-log-2 when served, else default (`sth:v2`) |
| per-account | `account::verify_account[_in_bundle]` | account |
| per-release | `release::verify_release[_in_bundle]` | binaries |
| offline CLI | `monitor::verify_bundle` (`monitor verify --tree …`) | whichever `--tree` names |

Before #875 only the first did. Three of the others rebuilt a verification-side
`Bundle` with `retired_keys: Vec::new()` and verified against `public_key` alone,
so during a rotation overlap — `public_key.json` and `sth/latest.json` are
separate artifacts on separate cache policies and legitimately move at different
moments (custody doc §7 step 5) — every `pollis-verify` check passed while
`self_audit_account_key`, `audit_peer_account_key` and `verify_own_build` all
raised a hard `alarm` against an honest log. A client crying tampering at an
honest server is worse than the bug it guards against.

Rules that keep it honest:

- **Expiry is enforced client-side**, at verification time, from the verifier's
  own clock — never trusted from the server. The window is a deadline.
- `verify_*_in_bundle_at(bundle, id, now_ms)` takes the clock explicitly;
  `verify_*_in_bundle` is that against the wall clock. Tests drive the window.
- `key_id` on an STH only reorders which candidate is tried first. It is derived,
  outside the signed preimage, and can never make a bad head verify.
- The pin is a **separate** gate and stays anchored to the served *active* key
  (`active_served_key` in `pollis-core/src/commands/transparency.rs`). Matching
  the pin against the served key *set* would let a hostile host publish the
  genuine pinned key as a retired entry, sign every head with its own key, and
  pass the pin check on a key it never used.
- The **offline monitor** (`cargo run -p verifiable-log --bin monitor -- verify`)
  had the same class of bug from the other end: its private stand-in `Bundle`
  had no `retired_keys` field at all, so serde dropped the overlap set and every
  head signed by a retiring key reported FAIL. The bundle shape is now declared
  once, in `verifiable_log::bundle`, and the builder re-exports it. It also
  hard-coded the commit-log STH context, so an account-keys or binaries bundle —
  which the builder README tells you to check with that exact command — always
  failed; `--tree {commit-log|account-keys|binaries}` selects the context, with
  no auto-detection (the bundle does not name its own tree, and guessing would
  let the log pick which question it is asked). `--now-ms` pins the clock the
  overlap window is measured against, so a verdict is reproducible.

### Root-signed key set at runtime (#754, #1454)

The offline root (`PINNED_LOG_ROOT_KEYS` in `transparency.rs`, mirrored in
`verifiable-log-serve/src/pinned.rs`; a pollis-core test and
`scripts/check-pinned-log-key.py` hold the two copies identical) signs
`/v1/key-set.json`. Both the client and `pollis-verify` use the same steps for
every tree, implemented once in `verifiable_log_serve::pinned`:

1. Fetch `/v1/key-set.json` (`key_set_trust_via`).
2. Verify it under a live pinned root, then take the signers it authorises for
   this tree's STH context right now. The result is a `KeySetTrust { signers, alarm }`.
3. Trust those signers **in addition to** the compiled pins, both in the client's
   served-key check (`check_pin_trusting_at`) and at the verifier's fetch boundary
   (`require_pinned_with`, via `verify_{account,release,group}_via_trusting`). The
   client resolves `KeySetTrust` once and hands the same value to both checks.

Failure handling:

- **Fetch fails or no set is published** (404, network): `KeySetTrust::default()`,
  so compiled pins only and no alarm. Old and self-hosted logs keep working.
- **A set is served but cannot be attributed to the root** (forged, malformed,
  expired, or naming no signer for this tree): compiled pins only, plus an alarm.
  In the app, the self and peer audits report `Alarm` and verify-own-build reports
  `Mismatch`. In the verifier, the report fails with the key-set violation first.
  Never a silent accept.

The key set cannot **revoke** a compiled pin. Retiring a compiled-in signer still
needs a release. Tests: `key_set_runtime_tests` (pollis-core),
`pinned::tests` and `tests/key_set.rs` (verifiable-log-serve, an end-to-end run
over HTTP with a log signed by a key that only the key set names). Runbook:
`docs/signing-key-compromise-runbook.md`.

### Auditing infrastructure

`pollis-verify account https://verify.pollis.com <user_id>` (released CLI), precomputed
`/verify/account/<id>` reports, a CI post-publish self-audit, and an equivocation
tripwire comparing each new head against the previously-published one.

### Honest limits

Daily publish lag (a rotation is invisible until the next build — `pending`, not
alarm); advisory-only client checks; enumerable `user_id`s / keys (no VRF private
lookups — keys are public by design; VRF is the upgrade path); single first-party
log + auditor (anyone can run their own via the released `pollis-verify`);
CI/GitHub in the publishing TCB (signing key in Actions secrets). Full
threat-model writeup: whitepaper §6.9 / §13 item 10.

## Account reset (pre-enrollment soft reset, #492)

A user who has lost their Secret Key resets from a **pre-enrollment** device — one
sitting on the login/OTP gate that has no device signing key yet, so it cannot
produce a signature the DS would accept. The identity-reset writes it drives —
`POST /v1/account/rotate-identity` (bump `identity_version`, append to
`account_key_log`, rewrap `account_recovery`), `POST /v1/account/reset-recover`
(the membership/device wipe), and the accompanying `POST /v1/welcomes/purge` —
therefore accept **either** a device signature **or** a verified-OTP session
(`gate_or_session` in `pollis-delivery`). Every op stays SELF-scoped: the target
user is bound from the session record, never re-derived from a client-supplied id.
The `account_key_log` append is still CAS-guarded (one head per user, no fork/gap),
so a reset produces a visible, accountable rotation in the account-key tenant
above rather than a hidden key swap.

**A session-authenticated `rotate-identity` IS the reset.** The DS reads *which*
credential the gate accepted (`gate_or_session_kind` → `GateCredential`) and, when it
is a bare OTP session, runs the whole `reset-recover` wipe — group/DM membership,
key packages, every `user_device` except the session's own — inside the rotation's
transaction (`apply_rotate_identity` → `reset_recover_in_tx`), then purges the
actor's Welcomes and any emptied conversations' commit-log state post-commit
(`reset_log_half`, shared with `reset-recover`; a failure there fails the request,
and both halves are idempotent, so rerunning the reset finishes it — the client's
`welcomes/purge` is kept for older builds and no longer needed). An
email OTP alone can therefore only ever produce a fresh identity that owns nothing;
it cannot mint a key that inherits the account or leaves the victim's devices
enrolled beside it. A device-signed rotation (an enrolled device holding the
account key) stays a plain rotation, and the client's follow-up `reset-recover` is
load-bearing there; on the session path that follow-up is an idempotent no-op. In
both cases the DS appends its own `security_event` (`kind = identity_rotated`,
`metadata = credential=<session|signature>,new_identity_version=<n>`, `device_id` =
the verified device) in the same transaction — the client no longer writes an
`identity_reset` row. Properties: `pollis-delivery/tests/reset_session.rs`.

## Roadmap

- **VRF private lookups for key transparency.** The **account-key** tree (#330) is
  enumerable by design — `user_id`s and public keys are listable, since the keys are
  public anyway. A CONIKS / Signal-KT-style VRF-backed private-lookup layer would
  hide the user set and rotation cadence while keeping the same auditability. This
  is the remaining future upgrade, not a quick follow-up. (The **commit-log** tree's
  analogous enumeration — stable conversation/sender ids — is closed by #701's
  windowed pseudonyms; see "Key transparency" above.)
- **Hard-block-on-mismatch policy.** Today's stance is advisory across
  the board. A user-configurable per-conversation "block sends until
  acknowledged" mode is an open product call — would make sense for
  high-stakes DMs, would be UX-hostile in large groups.
- **Member/device-change events.** `RosterChanged` is a bare refetch hint
  (#1506): membership is never announced in a timeline, and "role changed"
  or "owner transferred" go through other code paths.

## Tests

`src-tauri/tests/flows/auth.rs`:

- `safety_number_lifecycle_and_key_change_detection` — full DM lifecycle:
  pin via DM, verify, swap on Turso, observe `status="changed"` on
  `get_safety_number`.
- `group_reconcile_tofu_detects_key_swap` — same attack via the group
  path: create group → invite → swap server-side → trigger reconcile
  with a second invite → assert `verified` flag was cleared and the pin
  was refreshed in place. This is the test that locks in the #277 fix.
