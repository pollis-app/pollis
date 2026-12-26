# MLS (Message Layer Security)

All group encryption uses MLS (RFC 9420) via the `openmls` crate. One MLS group per Pollis group (all its public channels share it). DM channels and secret channels (#2555) each have their own MLS group, keyed by their id.

Source: `pollis-core/src/commands/mls/`

## Core Concepts

- **Epoch**: monotonically increasing version number of the group tree. Every commit advances the epoch by 1.
- **Commit**: an MLS operation that changes the group tree (add/remove members). Serialized to `mls_commit_log`.
- **Welcome**: an MLS message that lets a new member join at a specific epoch. Serialized to `mls_welcome`.
- **GroupInfo**: a snapshot of the group tree at a specific epoch. Stored in `mls_group_info`. Used for external-join.
- **KeyPackage**: a one-time-use cryptographic token published by each device. Consumed when the device is added to a group — and consumption is now BOUNDED: claiming is cross-account by construction (it is how you add someone), so the DS gates it on the product's reachability rule (not blocked either way, the same rule `/v1/dm/create` applies) and on a durable per-(claimer, target) and per-target-device budget recorded in `mls_key_package_claim`. Without one, any authenticated account could loop until a target's pool was empty and hold that user out of every group they were invited to. Each device publishes ONE pool, in `CS_PQ`. #454 P2 published TWO disjoint pools — classic and post-quantum hybrid — so that a peer on either suite could always claim one; #669 retired the classic pool with the classic suite. `ensure_mls_key_package` rotates the pool on every login (after the unlock's Welcome drain unless the local DB is fresh, #2185) and `replenish_key_packages` tops it up, both through the one `PollisProvider`, signing each leaf with the suite's scheme (ML-DSA-44). The pool is `POOL_TARGET` (5). Since #1412 the top-up is driven by the Welcome drain (`POST /v1/welcomes/fetch` with `count_key_packages_in_suite`), which reports the signing device's unclaimed count in the same response, so every wake-up / foreground / unlock sweep / conversation open refills a low pool at no extra round trip (`key_packages::drain_wants_refill`). Before, the only refill trigger was "processed a Welcome", and packages also leave the pool with no Welcome (a claim whose commit lost its epoch race, a refused leaf), so a backgrounded device could drain to zero unseen and be skipped by every later add. Against a DS without the field the client falls back to the old rule. The top-up is single-flight per process (`AppState::key_package_refill`, `try_lock`) so a burst of concurrent drains publishes once. A device skipped for want of a package recovers two ways: it external-joins on its next catch-up of that conversation (`process_one_generation`'s no-local-group path), and a current member's sweep re-adds it once it has a package again (see the reconcile backstop below).
- **Last-resort KeyPackage (#1571).** Beside the pool, each device publishes ONE last-resort package per suite (`KeyPackage::builder().mark_as_last_resort()`, RFC 9420 §16.8; the leaf's capabilities list `LastResort`, which `KeyPackageIn::validate` requires of every extension a package carries). Remote schema: `mls_key_package.last_resort` (migration `000042_key_package_last_resort.sql`), a partial UNIQUE index allowing one per `(user_id, device_id, ciphersuite)`, and a trigger that resets `claimed` to 0 on any last-resort row, so "a claimed last-resort package" cannot be stored (a reset, not an abort, so a DS that predates it — a rollback — still gets the bytes from its claim and the row stays usable). The DS claim (`devices::apply_claim_key_package`) spends the oldest regular package first (`claim_regular`, `last_resort = 0`) and only when the device's pool in that suite is empty serves the last-resort one with a plain SELECT (`last_resort_package`), device-scoped claims only; the audit row and both claim budgets still apply. The unclaimed count a refill tops up excludes it; the same reads report its presence (`KeyPackagesResponse::has_last_resort`, `FetchWelcomesResponse::has_last_resort_key_package`). Because it is never claimed, the claimable-devices read (`claimed = 0`) keeps listing a device with a spent pool, so reconcile and the sweep's `has_addable_device` add it. openmls keeps a last-resort package's private key after a Welcome uses it (`keys_for_welcome` skips the delete) and `signal::mls_storage` never deletes key packages itself, so one package admits the device to any number of groups (`mls::tests::a_last_resort_key_package_admits_the_device_to_more_than_one_group`). Lifecycle: `ensure_mls_key_package` (login rotation) sends a fresh one in the same replenish request; the DS's rotation deletes the old one with the rest of the unclaimed pool in that suite, so a rotation from a client that predates last-resort packages leaves a regular pool only, exactly as before. `replenish_key_packages` publishes one when the DS answers `has_last_resort == Some(false)`, and `drain_wants_refill` treats that answer as a refill trigger, so an upgraded device gets one on its next wake-up. Wire: `KeyPackageEntry::last_resort` (default false, omitted when false); a DS that predates it stores the package as a sixth regular one. Tests: `pollis-delivery/tests/key_package_last_resort.rs`, `src-tauri/tests/flows/device_outside_tree.rs`.
- **External Join**: a device adds itself to a group using published GroupInfo, without needing a Welcome from an existing member.
- **Ciphersuite**: fixed per group at creation — RFC 9420 does not permit changing it in place (see **Suite generations** below for how a group moves anyway). Pollis runs exactly one: `CS_PQ` (`MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44`, code point `0x0052`, KEM = X-Wing = X25519 + ML-KEM-768, signature = ML-DSA-44). #454 introduced it as a *second* suite beside the classic `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519` (`0x0001`) so a fleet mid-upgrade could still add each other; #668 moved it in place from `0x004D`, which was post-quantum in *confidentiality* only (same KEM, Ed25519 leaves); #669 deleted the classic suite — and with it the code that chose between the two — so `CS_HYBRID` was renamed `CS_PQ` and is now the sole suite. The point is provisional (`draft-ietf-mls-pq-ciphersuites` has renumbered once already) and moving it again is a wire break for every group on the suite — treat it as a migration, see `docs/pq-hybrid-mls-design.md` §7. Every new group is born on `CS_PQ` (`init_mls_group`); there is no selection step. The suite is still an explicit argument to the only two functions that mint suite-bound material — `create_mls_group_in_suite` and `build_key_package_in_suite` (#454 P1b) — so a code-point change stays a one-constant edit; one backend (`PollisProvider`, RustCrypto) serves it, so there is no suite→provider routing. Signing is still a function of the suite (`provider::signature_scheme`) rather than a constant, because a stored group persisted under an older code point must be read under *its* scheme; `CS_PQ` leaves sign ML-DSA-44. A device holds ONE signing key **per scheme** (`load_or_create_device_signer`, scheme-scoped) — published as `user_device.mls_signature_pub` (Ed25519) and `mls_signature_pub_pq` (ML-DSA-44), and both bound by the single v2 `device_cert` so no leaf is ever uncertified. A key package's suite is still stored in `mls_key_package.ciphersuite` and claims still narrow on it: the DS cannot read the suite out of the opaque blob, and the column is what keeps a package published under a retired code point from ever being served for a current group. `user_device.pq_capable` is **dead** since #669 — nothing reads or writes it (see [database.md](./database.md#user_device-migration-11--13--post-baseline-000011)).

- **ML-DSA key caches (#2159)**: both halves of an ML-DSA operation used to rebuild a large key every time. A verify re-derived the expanded matrix from the public key (`VerifyingKey::decode`, half a verify); a sign re-expanded the seed (`SigningKey::from_seed`, a third of a sign). Two caches remove that, and neither changes a signature or a verify answer:
  - The patched provider (`patches/openmls-rust-crypto/src/provider.rs`, `verifying_key_cache`) keeps decoded verifying keys per scheme, keyed by the full encoded public key: at most 64, cleared when full. The lock covers only the lookup and the insert, never the decode or the verify.
  - `commands/mls/signer_cache.rs` keeps this device's expanded ML-DSA-44 signing key. MLS signing uses it through `DeviceSigner` (what `own_signer` / `load_group_with_signer` return). `ds_post_bytes` signs from it without taking `local_db`; on a miss it loads the key under the lock and fills the cache. It lives only while a `LocalDb` is open: `impl Drop for LocalDb` clears it, so lock, sign-out, account switch, suspension and the end of a headless fetch all drop it. A regenerated device key clears it too. ml-dsa's `zeroize` feature wipes a dropped key. Each process has its own cache; nothing is shared with the extensions.

## Key Functions

| Function | File | Purpose |
|----------|------|---------|
| `reconcile_group_mls_impl` | mls.rs | Declarative: diffs desired roster vs actual tree, commits adds/removes |
| `process_pending_commits_inner` | mls.rs | Processes inbound commits from commit log; external-joins if no local group |
| `external_join_group` | mls.rs | Self-service join using published GroupInfo |
| `poll_mls_welcomes_inner` | mls.rs | Fetches and applies pending Welcome messages |
| `apply_welcome` | mls.rs | Deserializes and applies a single Welcome |
| `publish_group_info` | mls.rs | Exports and stores current GroupInfo for external-join |
| `ensure_mls_key_package` | mls.rs | Rotates this device's pool: publishes 5 fresh `CS_PQ` KeyPackages |
| `init_mls_group` | mls.rs | Creates a new MLS group — always in `CS_PQ` (#669) |
| `migrate_to_current_suite_if_due` | mls/migrate.rs | Sweep-driven: stands up a `CS_PQ` **successor group** for any conversation whose stored suite is not `CS_PQ` |
| `self_update_if_due` | mls/self_update.rs | Sweep-driven leaf rotation for PCS — join + every 7 days ± jitter, ≤3 conversations per sweep (#666) |
| `has_local_group` | mls.rs | Checks if a local MLS group is held (stored AND readable, #2158) for a conversation |

## Reconcile Flow (the core operation)

`reconcile_group_mls_impl(state, conversation_id, actor_user_id)` is the **single function** that handles all group membership changes. It's called from:
- `create_group` (add creator's other devices)
- `send_group_invite` (pre-add invitee so Welcome is ready)
- `approve_join_request` (add requester)
- `remove_member_from_group` (remove member)
- the realtime `membership_changed` handler, **on a leave only** (`mls::apply_membership_wake`, below)

`leave_group` / `leave_dm_channel` deliberately do **not** appear in that list. MLS forbids removing your own leaf, so a leaver can only delete its roster row, wipe local state, and broadcast; the remove has to be staged by somebody still online. See "A leave has no committer" below.

Steps:
1. **Build roster** from `group_member` + `group_invite` (or `dm_channel_member`)
2. **TOFU-pin every roster peer's `account_id_pub`** via `batch_check_and_pin_account_keys` (one Turso query). First-seen keys are pinned silently; an existing pin that no longer matches the server flips `verified=0`, refreshes the pin in place, records a `key_change_notice` (local trigger, #1605), and emits a `KeyChanged` realtime event. The actor's own user id is excluded. This closes the historical group MITM hole — see `.codesight/wiki/safety.md`.
3. **Find devices** with unclaimed KeyPackages for roster users — filtered to `revoked_at IS NULL`, so a revoked device's leftover KeyPackages are never claimed. A device's last-resort package (#1571) keeps it on this list after its pool is spent
3a. **Diff every registered roster device against the tree (#1571)** — `reconcile::unaddable_devices`: a device in `registered_devices` with no leaf and NOTHING to claim used to be absent from step 3's list and so was left out with no trace. It is now logged and returned in `ReconcileOutcome::skipped_no_suite_kp` (also on a pass that commits nothing). A claim REQUEST that fails skips that one device the same way instead of aborting the pass, which used to throw away every package already claimed for the devices before it
3b. **Read the roster's cross-signing material** — one `POST /v1/read/roster-identities` (`ds_reads::roster_identities`): every roster user's `account_id_pub` plus all their `user_device` cert rows, revoked included. `reconcile::load_pinned_identities` then pins it: the actor's own account key is replaced by the one in the device keystore, and a peer whose reported key differs from the local `contact_verification` pin has its key **dropped** (every leaf of theirs verdicts `Unverifiable`). The result is a `device::IdentityDirectory`; a failed read is an error, never a partial directory
4. **Peek at tree** to see who's already a member (avoids wasting KPs)
5. **Claim KPs** only for devices not in the tree
5b. **Verify every claimed KeyPackage's leaf** (`stage_reconcile_commit`) — beyond `KeyPackageIn::validate` (self-consistency), suite equality and the credential string, the leaf's signature key must be [`LeafVerdict::Certified`](#leaf-cross-signing): the device key the claimed user's `account_id_pub` certified in its `device_cert`. Anything else is **refused** — the package is burnt (claimed, discarded) and reported in `ReconcileOutcome::refused_uncertified`. This is the committer-side half of cross-signing: the DS is untrusted at claim time, and a self-consistent KeyPackage only proves that *someone* holds the leaf key
6. **Diff**: desired set vs actual tree → compute adds and removes. The desired set (`desired_set`) is the union of two sources — devices with an available KeyPackage (the adds) and existing leaves whose user is still on the roster (the retentions, which is what stops the committer evicting itself). **Both** are gated on `valid_devices`, the `revoked_at IS NULL` snapshot from `registered_devices`. Gating only the retention half was #679: a revoked device rode back in through its own leftover KeyPackage, so it never reached `to_remove` and its leaf survived. `valid_devices = None` (snapshot unreadable) disables the gate; `Some(empty)` means nothing is valid — the two are deliberately different states, so a transient `user_device` read failure cannot empty a group. A `Some(empty)`/short answer is still indistinguishable from "everyone was revoked", so #1082 adds a **self-presence gate** (`reconcile::snapshot_includes_actor`) ahead of the diff: the actor runs the pass as a roster member, so its own `(user_id, device_id)` must appear in the snapshot, and if it does not the whole pass is refused (and `migrate` defers) rather than evicting every other leaf on one bad read. An empty roster (legitimate teardown) and an unknown own `device_id` (cannot evaluate) deliberately do not gate. A third gate uses the identity directory: a leaf already in the tree whose signature key is **positively** not its user's certified key (`LeafVerdict::Uncertified` — revoked, cert invalid, or a key that is not the certified one) is evicted like a revoked device, and left out of `actual` so the device's genuine KeyPackage (if any) can be added in the same commit. `Unverifiable` leaves are retained: absence of a row is not evidence. Our own leaf is never judged. This is how a rogue leaf grafted in by a malicious or pre-fix committer leaves the tree — append-only, on the next honest member's reconcile.
7. **Build and stage commit** with both add and remove proposals — do NOT `merge_pending_commit` yet
8. **Submit the commit bundle to the DS on a fresh connection**: commit + GroupInfo + Welcome(s) are one **atomic** `POST /v1/commits` — the DS writes all three in a single libsql transaction (see "MLS durability hardening" below), so a recipient never sees a commit with no matching Welcome. The body also names **every** added user (`added_user_id`, CSV) and device (`added_device_ids`, CSV). These are a *prefetch hint* — the DS folds the named users' cert rows into the commit batch replaying members fetch (`reads::added_identities`, which splits both columns and queries per user) — not what they verify, which is the commit itself (below).

   **Every** is load-bearing, and both writers now honour it (#1080). One commit routinely adds devices of two users: `desired_set` admits every roster device with a claimable KeyPackage, so an enrolment that coincides with an invite, an approval or a DM add lands in one commit, and a suite migration re-adds the *whole roster* at once. Naming only the first user left every other member's leaf `Unverifiable` to a replaying device — which is not a security hole (verification reads the commit, not the columns) but did cost a pointless eviction reconcile on every receiver and a log line saying a teammate's device could not be verified. `reconcile` was fixed first; `migrate::added_metadata` kept the single-user projection until #1080, and only an external join into a fresh lineage could see it, because a Welcome joiner starts at the successor's epoch 1 and never replays its opening commit
9. **On success**: `merge_pending_commit` locally → advance the local epoch
10. **On failure**: `clear_pending_commit` → leave local state at the prior epoch; caller can retry. **On a lost race** the pass converges on the winner (interleaved catch-up) and `reconcile_group_mls_impl` runs it again on the converged epoch, up to `RECONCILE_ATTEMPTS` (3) passes (#1571). Before, a lost race returned and left the add to "a later reconcile". The incident: a DM creator's create-time reconcile lost epoch 0 to the recipient's own external join (`init_mls_group` publishes GroupInfo before reconcile commits), so it added nobody — every other device had to find the DM and join itself, and one that was not running was left out
11. **Publish GroupInfo** so external-join works
12. **Emit `RosterChanged` event** — `conversation_id` + epochs only, a refetch hint (local sink + room broadcast). No timeline line is rendered from it (#1506).

### Ordering invariant

The remote DB is the source of truth for MLS state. Staging the commit locally, writing it remotely on a **fresh** libsql connection, and only then merging locally means:
- A libsql stream eviction (hrana idle GC) mid-reconcile cannot advance the local epoch past a commit that never reached the server.
- A retry after a remote failure sees a clean local state rather than a doomed "local is ahead of remote" configuration.

See commit `d715ef4` for the rationale; breaking this ordering re-introduces the 9-user churn flake.


**No roster banner (#1506).** The inline "X joined / X left" banner and the #1084 two-tree-walk diff behind it (`ReconcileOutcome::tree_before`) are gone: a pending invitee is in the desired roster, so the banner fired at INVITE time in every channel. Group timelines carry no membership lines; a fresh member's messages carry a "new" tag driven by `group_member.joined_at` instead — see [safety.md](./safety.md#membership-changes-are-never-announced-1506).

## How Other Devices Catch Up

When device A commits a membership change:
1. The commit is written to `mls_commit_log`
2. A `membership_changed` LiveKit event notifies online devices (convenience, not required). Like every realtime wake-up ping it carries **no sender/actor identity** — just the routing handle (see "Metadata-minimized signalling" below). The receiving device runs `mls::apply_membership_wake`: poll Welcomes, interleaved group catch-up, and — for a leave only — stage the remove (see below)
3. Other devices call `process_pending_commits_inner` which:
   - Fetches commits from `mls_commit_log` at `epoch >= local_epoch`
   - Applies them sequentially via `apply_one_commit` — which first requires the row to be a `ContentType::Commit` for *this* `GroupId` before openmls ever processes it (#1161 C2/H5: the DS never parses commit bytes, so a member could otherwise post an application message that either advanced every replayer's epoch counter past the real group epoch — permanently losing delivery for everyone — or, read back as `OwnPrivateMessage`, merged a staged commit onto a branch the log never accepted). It returns the leaves each commit added, read off the staged commit's own Add proposals **plus a before/after tree diff (`grafted_leaves`), so a leaf arriving in an external-join UpdatePath is verdicted like an Add rather than skipping verification entirely (#1161 H4)** (`AddedLeaf`: credential `user:device`, leaf signature key, scheme). Every added leaf is checked against the batch's `IdentityDirectory` (built from the snapshot's `added_identities`); a leaf that is not `Certified` is logged and answered with a detached eviction reconcile (`report_uncertified_leaves`). **Only a POSITIVELY `Uncertified` leaf also writes an `uncertified_mls_leaf` `security_event`** to this user's own audit log (the Security page lists it). An `Unverifiable` one does not (#1127): "the cert row has not reached me yet" — or "the commit's `added_user_id` hint did not name this user" — is the absence of evidence, the reconcile self-corrects it, and alarming on it would both train people to ignore the real event and let a malicious committer manufacture alarms in other members' audit logs by omitting the hint. The split is `FlagKind` / `FlagKind::alarms`. The commit is still merged: it won the epoch CAS and is canonical, and a `StagedCommit` cannot be dropped and re-processed later (its ratchet generation is consumed), so the remedy is eviction, not refusal. Because the leaves come from the commit and not from the `added_*` columns, a committer that NULLs or shortens the hint can only make its own honest add look *unverifiable* (which the eviction reconcile, reading the whole roster's material, then finds certified and keeps) — never make a rogue add look verified. See [Leaf cross-signing](#leaf-cross-signing)
   - If no local group exists → external-joins using published GroupInfo
   - If the group was evicted (user was kicked) → deletes it, then external-joins
   - **Adopting a lineage is gated twice (2026-09-18 security review, #1161 M6).** A `GroupId` is not a capability — anyone can build an MLS group with an arbitrary one — so a hostile DS could otherwise stand up its own group named `{conversation_id}#g{N+1}`, answer `head_generation = N+1`, and have every device external-join it and delete the predecessor's keys. First gate: `build_external_commit` refuses a GroupInfo whose `GroupId` is not `mls_group_id(conversation_id, generation)`, which pins the lineage's *name*. Second gate: `check_lineage_provenance` pins its *provenance* — it verifies the ratchet tree out of the GroupInfo, recovers the signing leaf by trial verification against each leaf's key (the pinned openmls rev keeps `signer()` `pub(crate)`, and checking the signature under a leaf's key is the same operation an index would have needed anyway), and verdicts that leaf against the pinned `IdentityDirectory`. A DS holds no account identity key, so it cannot produce a certified signer.
     The decision is the pure `invariants::lineage_adoption`, and its **bias is deliberate**: it refuses only on a positive `Uncertified` or a signer demonstrably off the roster. `Unverifiable`, and a read that simply failed, both **adopt** — a device recovering with no local state must not be locked out of recovery by a cert row that has not propagated yet. A 3×3 truth-table test exists so that widening refusal into the `Unverifiable` column fails there rather than in production.
     **Not covered:** a lineage founded by *Welcome* rather than external commit. `join_from_welcome` cannot read the conversation id until the KeyPackage has opened the blob, so the identity read cannot precede the join; that path is guarded instead by the epoch guard, the filed-under check and `welcome_is_corroborated` (#1161 C1). Predecessor chaining was considered and rejected: the chain is only verifiable by a device that still holds predecessor state, which is exactly what this gate's callers do not have.
   - Publishes updated GroupInfo after processing
   - Reports this device's now-current applied epoch to the DS (`ds_report_commit_since` → **device-signed** `POST /v1/commits/since`) so the server can compute the commit-log **retention floor** (#539, below), when it moved or a day after the last report the DS took (#2160). The report is authenticated (#681): it raises the floor, so it must be bound to the reporting device. The open `GET /v1/commits/:id` it replaced is retired outright — catch-up reads go through the signed, membership-gated `POST /v1/mls/conversation-state`, so no control-plane read is unauthenticated any more. The report is fully best-effort and bounded by a short (5s) timeout inside `ds_report_commit_since`, so a black-holed DS can never stall catch-up — nor the suite-migration path (`migrate.rs`), which awaits it inline

### A new group has no room yet

The wake-up in step 2 goes to the group's room, which only reaches devices already in it. A group that was just created has nobody in its room — not even the creator's own other devices, which do not know it exists. So `create_group` sends its `membership_changed` (the bare, routing-only `membership_changed_payload`, no `kind`) to the creator's **inbox** (`inbox-<user>`, via DS SendData), after its reconcile has queued the Welcomes for those devices. Every client already answers an inbox `membership_changed`: desktop's core runs `apply_membership_wake` (pulling the Welcome) and the renderer refetches the group list, which also joins the new room; mobile refetches the list and pulls the Welcome on first ingest. Without it the group appeared on the user's other devices only after a hard refresh. Flows: `a_group_created_on_one_device_wakes_the_users_other_devices` (the harness records every `/v1/livekit/send-data` it sees — `harness::await_wake_up`); device tier: `mobile/scripts/maestro-own-groups.sh`.

A new **DM** has the same gap, twice over (#1410). `create_dm_channel` woke only the peers' inboxes, and `accept_dm_request` woke nobody, so the actor's other devices — not in the DM's room, which they had not listed — never listed the DM (or kept it as a request), never joined its room, and so got no `new_message` wake-up for anything said in it: a device signed in the whole time showed none of the conversation until a restart. Both now send `dm_created` (`dm_created_inbox_payload`) to the actor's **own** inbox — after the create's reconcile, so the Welcomes are queued. Every shipped client answers it: desktop refetches the DM lists (which joins the room), pulls Welcomes and processes commits; mobile refetches the DM lists and (since this change) ingests the DM. The DS stamps the verified sender, so `RealtimeEvent::DmCreated` now carries `sender_id`, and desktop raises no DM-request alert when it is the user's own id (a desktop built before this shows one, once, naming the user — cosmetic, nothing lost). Flows: `a_dm_created_on_one_device_reaches_the_creators_other_devices`, `a_dm_accepted_on_one_device_reaches_the_accepters_other_devices`.

On mobile the core has no Rust-side LiveKit `Room`, so the group-room publishers (`publish_membership_changed_to_room`, `publish_member_role_changed_to_room`, `publish_join_requests_changed_to_room`) go through DS SendData there (`livekit_stub.rs`); they used to be no-ops, so a channel created or renamed, a group renamed, a member removed or re-roled, or a join request filed on a phone never reached anyone live. Both implementations take `&Arc<AppState>`. On the receiving side, desktop's `livekit::dispatch_data` now forwards `deleted_message` and `member_role_changed` too — every client published them and the renderer handled them, but the core dropped both on receipt (`every_published_wake_up_reaches_the_renderer` pins the set).

### A leave has no committer (#1081)

Every membership change is committed by the device that made it — except a leave, because MLS rejects `remove_members` with self as the target. So `leave_group` / `leave_dm_channel` (and `delete_account`, which is a leave of every conversation at once) do three things: delete the roster row through the DS, `forget_local_mls_group`, and broadcast a `membership_changed` wake-up. Somebody still online has to stage the remove.

The realtime handler used to run Welcome polling and the catch-up only, on the explicit grounds that "reconcile is NOT needed here — it already ran on the device that made the change". True for invite / remove / approve, false for leave. So nothing staged the remove commit until the **sweep's** reconcile backstop happened to run on some remaining member's next cold launch or reconnect — and `sweep.rs` documents that backstop as a retry for a *dropped* remove commit, whereas for a leave it was the first attempt. Until it ran, the leaver's leaf stayed in every remaining member's tree and every message sealed after the leave was still sealed for it (recoverable from a disk image of the leaver's pre-wipe state).

The leave wake-up therefore carries `kind: "leave"` (`livekit_signalling::member_left_group_payload` / `member_left_conversation_payload`, the constant is `LEAVE_KIND`), and `mls::apply_membership_wake` treats that kind as "reconcile too", **after** the catch-up so the commit is staged from the current epoch:

- Gated on `sweep::reconcile_if_tree_has_stale_leaf`, the same cheap precheck the sweep backstop uses — one local MLS load plus two small SELECTs, derived from `reconcile::desired_set` so it flags exactly the leaves a reconcile would evict. In steady state the answer is `false` and no reconcile runs, so this costs a wake-up almost nothing.
- Convergent when several members do it at once: they all stage from the same epoch, race on the DS commit-log CAS, one wins and the rest see `LostRace` and converge.
- The kind is load-bearing, not a label. An unknown future kind is **not** treated as a leave, so it cannot accidentally make every receiver stage a commit.
- The payload still names nobody (§5.3) — who left is re-derived from the authenticated commit and the roster refetch.
- The sweep backstop stays as the safety net for the case where nobody was online to hear the broadcast.

### Commit-apply recovery: no silent wedge (#680)

`apply_one_commit` returns either `Applied` (the local epoch advanced) or
`Recover(RecoverReason)` — never a bare "stop" that a caller could mistake for
"caught up". Every failure to advance is a **recoverable** state that
delete-and-rejoins (external-join), and the caller keys recovery off the explicit
reason, not off the group merely being absent. This closes the four former `Stop`
sites (`MlsGroup::load` None/Err, `tls_deserialize`, `try_into_protocol_message`,
`merge_staged_commit`) that used to wedge a group that existed locally but could
never advance.

Classification matches the **real openmls error enums**, never their `Display`
strings (`classify_process_message_error`): a string match silently reclassifies
the moment openmls rewords a message or moves a case, and the group wedges with no
signal. An error this code does not recognise falls to `RecoverReason::Unclassified`
and still recovers — so a future openmls bump surfaces loudly (caught by the
classification unit tests) instead of wedging.

- **Own commit fanned back (#411):** at the pinned openmls rev, our own commit
  echoed by the DS is returned as *content* (`OwnPrivateMessage` for Pollis's
  PrivateMessage-framed handshake, or `OwnPendingCommit` if it were PublicMessage),
  **not** an error. `apply_one_commit` merges the pending commit to adopt it. The
  pre-#680 code only matched the old `"created by this client"` error string, so at
  this rev the own commit fell through unmerged, was miscounted as applied, and the
  dangling-pending clear then discarded the landed commit — stranding the committer
  at a phantom epoch.
- **Eviction / fork / corrupt / merge failure:** delete the local group and
  external-join at head (gated by `may_rejoin` — a removed/revoked device stays
  out). Messages sealed at the jumped-over epoch fall under accepted loss #1
  (messages sent before you (re)joined the tree).

Regression harness: `commands/mls/tests.rs` (classifier + per-Stop-site real-MLS
recovery + own-commit convergence) and `tests/flows/adversarial.rs`
(`corrupt_commit_recovers_instead_of_wedging`).

### Commit-log retention (I4, #539)

The DS (sole writer) prunes `mls_commit_log` below a **retention floor** so storage
and a long-offline member's catch-up cost stay bounded — event-driven on
commit-append and on a device's catch-up report, never on a timer. **Tier 1** keeps
the floor at/below the MIN applied epoch across all CURRENT member devices (guarded
by the SLOWEST member — zero loss; `NoLossForCurrentMember`, `specs/tla/Delivery.tla`
Spec B), applied only once the whole roster has reported (`mls_commit_since`).
A removed (unrevoked, recently reporting) device keeps pinning it at its last
report, so a re-add can replay to its own removal (#1772, see "Lost messages are
visible" below).
**Tier 2** is a hard cap (`head − PRUNE_MAX_BEHIND_HEAD`) that bounds storage even
against a never-returning device; a member pruned past its epoch hits an epoch gap
on return (`invariants::classify` → `GapRecover`) and external-joins at head,
forfeiting only the pruned-gap messages (accepted loss #1). `may_rejoin` (I5) still
blocks a removed/revoked device from that rejoin. See
[database.md](./database.md#mls_commit_since-commit-log-db-migration-000003-539).

The epoch floor (`prune_floor`) is **clamped to `head − 1`** (#681): the reported
`since` values it derives Tier 1 from are untrusted, so a report above the real head
must never drive the floor at/above `head` and delete the whole live log — the head
commit (`epoch = head − 1`) is always retained, keeping the head reading true and the
group advanceable. This mirrors `closed_generation_floor`'s `.min(head_generation)`
(the live lineage is never retired wholesale). The report auth (above) and this clamp
are the two halves of #681: together an unauthenticated, per-conversation commit-log
wipe. Coverage: `prune_floor` clamp property + omit-clamp mutant (Kani, `commit.rs`);
`pollis-delivery/tests/retention.rs` (bogus high-water cannot wipe); the report
endpoint's signed/unsigned/revoked cases (`pollis-delivery/tests/auth.rs`); and the
E2E `forged_retention_high_water_cannot_wipe_the_live_log` (`flows/adversarial.rs`).

The bare `process_pending_commits_inner` / `_locked` variants are the raw commit replay used internally by the interleaved catch-up (via `process_pending_commits_inner_with_hook`). Callers that ADVANCE the epoch — the **commit-INITIATION** paths and the recovery converge alike — must NOT use the bare variant directly. The **commit-INITIATION** paths — send, edit, invite (add), remove — must NOT use the bare variant: advancing this device to head before its own op discards the ratchet keys for the current epoch (`max_past_epochs = 0`), so a current-epoch inbound message this device hasn't fetched yet would be **stranded** by its own commit (issue #440, the *committer strand*). They instead run the interleaved ingesting catch-up **before** advancing — see "Pre-op ingest-before-advance" below.

### Group-level interleaved catch-up (message-loss fix)

Every **catch-up** entry point instead routes through
`messages::catch_up_mls_group_interleaved(state, mls_group_id, user_id)`:
- `get_channel_messages` (opening a channel) and `get_dm_messages`
- the cold-launch/reconnect sweep `catch_up_all_mls_groups`
- the realtime `membership_changed` handler (`livekit/realtime.rs`)
- the `process_pending_commits` command (the app's manual "sync" shortcut)

**Why a group-level catch-up exists.** All channels in a group share ONE MLS
group (`mls_group_id == group_id`), but message ingest is per-conversation, and
`max_past_epochs = 0` (forward secrecy — the ratchet keys for an epoch are
discarded the instant the group advances past it). A per-channel or commit-only
catch-up advances the shared local group past an epoch at which *some* bound
conversation still holds an un-ingested message, and that message is then
**permanently undecryptable**. Three variants of the same root:
1. **cross-channel strand** — opening channel A advances the shared group past an
   epoch at which sibling channel B holds an un-ingested message;
2. **cold-launch sweep** — a bare commit-only replay advances every group to head
   before any message is ingested;
3. **realtime membership signal** — a bare commit-only replay on the membership
   event does the same.

**How it fixes them.** Given an `mls_group_id`, it enumerates *all* bound
conversations (a group's `channels`, or the single DM whose id IS the
`mls_group_id`), pulls each one's un-ingested envelopes past *that conversation's*
own watermark, indexes every envelope by its parsed MLS epoch across all
conversations, then drives the shared group's commit replay **once** — decrypting
the envelopes (from any conversation) sealed at each epoch via the `on_epoch` hook
in `process_pending_commits_locked_impl` **before** the next commit advances past
it. Each conversation's watermark advances independently over its own envelopes.
The replay still reaches head even with zero envelopes, so the cold-launch
"advance every group to head" guarantee is preserved. Steady state is cheap:
watermarks make repeat catch-ups return zero envelopes.

**Within an epoch, decrypt in the order senders sealed — not channel by
channel.** One sender's ratchet generations run across every channel of the
group, and openmls keeps only the last 5 skipped generations per sender
(`out_of_order_tolerance`): once it opens generation `n`, anything below `n - 5`
is `TooDistantInThePast`, gone for good. Each epoch's run used to be built
conversation by conversation, so a device catching a group up in one pass (a
phone that was in the background) after a member interleaved channels opened
the later channel's newer generations first and lost the older ones — while a
member reading along live, in arrival order, lost nothing. The catch-up now
carries `EnvelopeWire::arrival` (the `message_envelope` rowid: the DS's
group-wide acceptance order, which within a conversation coincides with `seq`)
and `ingest::into_sealing_order` stable-sorts each epoch's run by it; the
committer's pre-merge sweep does the same. The watermark is unaffected — it is
still computed per conversation in `seq` order. An older DS sends no `arrival`
and the run keeps its old order. Test: `flows/cross_channel_ingest.rs`.

**Backstop: a 100-generation window.** Under the ordering, every group runs with
`out_of_order_tolerance = 100` (`maximum_forward_distance` stays openmls' 1000),
built once in `provider::sender_ratchet_configuration` / `provider::join_config`
and used by create, Welcome and external join. Groups stored before this carry
openmls' default of 5; `provider::upgrade_sender_ratchet` widens them the first
time `load_stored_group_at` or `load_group_with_signer` loads them, writing the
join config only when it differs. openmls reads the window from the group's
config on every decrypt, so the upgrade applies to existing ratchets at once
(keys dropped under the old window stay dropped). Cost: up to 100 skipped,
unused message keys per sender, held in the encrypted local DB and wiped at the
next commit (`max_past_epochs = 0`). Tests: `mls/tests.rs`
`the_default_window_loses_a_message_fifty_generations_behind`,
`a_message_fifty_generations_behind_still_opens`,
`a_group_stored_with_the_default_window_is_upgraded_on_load`,
`a_created_group_starts_with_the_wide_window`.

### Join paths never replace a confirmed group (#1220)

The watermark advances past any envelope sealed below the epoch the replay
started at — it treats those as permanently undecryptable, which is only true if
the device never threw away an epoch it was entitled to read. Both join paths
used to replace whatever group was stored, and the DM epoch-0 race broke that:
the recipient external-joins in the pre-reconcile window (no Welcome yet), loses
epoch 0 to the creator's Add, and either (A) its Welcome lands before the retry
and the retry's `build_external_commit` deletes the confirmed Welcome group at
epoch 1 to join at epoch 2, or (B) its Welcome is polled while the doomed branch
is still stored at epoch 1, refused as a replay and acknowledged. Either way the
creator's message sealed at epoch 1 was lost, and the cursor moved past it.

`mls::join_branch` closes it at the replacement chokepoint. An external join's
branch is merged locally BEFORE the log's CAS decides it, so it is marked
*unconfirmed* (an `mls_kv` row in the same critical section that stores it) and
cleared when the log accepts the commit or a canonical commit applies on top.
`external_join_may_replace`: an external join replaces only its own unconfirmed
branch — a confirmed group makes the attempt stand down as `AlreadyMember`.
`welcome_may_replace`: a Welcome replaces a strictly older group (#1161 C1) or an
unconfirmed branch at its own epoch (the commit behind it holds the epoch the
branch is claiming). A lost CAS deletes only a still-unconfirmed branch
(`forget_unconfirmed_branch`). Rebuild paths that mean to discard a broken group
(epoch desync, gap recovery) delete it by name first. Invariant I10 in
`docs/backend-core-invariants.md`; flows tests
`dms::retry_after_a_lost_epoch_zero_race_*` and
`dms::welcome_polled_while_a_doomed_join_holds_its_branch_*` force each ordering through
rendezvous points (`ExternalJoinBeforeSubmit`, `ExternalJoinAfterLostRace`).

**A Welcome is applied under its group's MLS lock.** `apply_welcome` takes a
`state::MlsLockHeld` witness and refuses a Welcome for any group but the locked
one (`MlsGroupGuard` records its group), so applying one without the lock does
not compile. `drain_welcomes` peeks each Welcome first (`peek_welcome`, in a
rolled-back savepoint: the lineage it joins, and whether it replaces a confirmed
group held below its epoch), replays those held groups (#1772), then applies each
Welcome under `mls_group_lock(<its lineage>)`, taken only after the replays (the
lock is not re-entrant) and released before the next. A catch-up replay holds the
same lock from reading its group's epoch to its last commit, so a pass that
started on the held group (a realtime wake, mobile's concurrent ingest) finishes
first, and `join_from_welcome`'s `welcome_may_replace` check then judges what it
left. Before, a pass that had read the held group's epoch could apply that
group's commits to the Welcome's group, fail, delete it and external-join later,
and what was sealed in between came back as loss placeholders
(`lost_messages::a_re_add_welcome_waits_for_a_pass_holding_the_group`). A Welcome
whose lock cannot be had (the cross-process lock timed out) is left unacked for the
next drain. The #1220 orderings above now meet this lock too: a Welcome that arrives
while an external join holds the group (its branch stored, or between a lost CAS and
the retry) waits for it, and the retry, seeing the Welcome pending, stands down to it
(`DeferredToWelcome`); the two `dms::` tests park the join and assert the poll waits.
A branch can still be met by a Welcome with no join holding it: a process killed between
storing the branch and its CAS leaves it stored and unconfirmed, and the Welcome at its
epoch, applied under the lock, replaces it
(`dms::welcome_replaces_the_branch_a_join_killed_before_its_cas_left_stored`).

**A Welcome drain never runs inside a catch-up pass.** A drain waits on other
groups' catch-ups (its #1772 replays) and takes group locks, so inside a pass,
which holds its group's catch-up and, while replaying, its MLS lock, it could
close a wait cycle with a task doing the same the other way round. The one place
that drained there, the no-local-group / no-GroupInfo branch of
`process_one_generation` (#832), now sets `AppState::welcome_poll_owed` instead,
and `poll_mls_welcomes_inner` / `_deferring` refuse to start inside a pass or
inside another drain (`welcomes::may_drain_now`, which owes the poll instead).
The outermost catch-up runs an owed poll once it holds nothing:
`catch_up_interleaved` after its pass (before the #1571 second pass, as the
inline poll was), and `process_pending_commits_inner` after its lock drops. A
drain that owed one to itself goes round once more. So a drain only ever waits
while holding the cross-process share, which every MLS section shares.

### Pre-op ingest-before-advance (committer strand, #440)

The group-level catch-up above closes the *fetch / sweep / realtime* variants,
but a fourth variant lives on the **commit-INITIATION** paths. When a client
performs its OWN operation it first catches up to head; if that catch-up is
commit-only, the client advances its epoch past a current-epoch inbound message
it hasn't ingested and loses it (`max_past_epochs = 0`). So every pre-op catch-up
runs the **interleaved ingesting** `catch_up_mls_group_interleaved` before the op
advances the epoch:

| Path | Call site | Lock held at the catch-up? |
| --- | --- | --- |
| Send message | `messages/send.rs` | No — swaps `process_pending_commits_inner` → interleaved catch-up |
| Edit message | `messages/edit_delete.rs` | No — same swap |
| Add member (invite) | `groups/invites.rs` (`send_group_invite`) | **Yes inside reconcile** — so the catch-up is HOISTED into the caller, before `reconcile_group_mls_impl` takes the per-conversation `mls_group_lock` |
| Remove member | `groups/membership.rs` (`remove_member_from_group`) | Same hoist, same reason |
| Voice / screenshare join | `voice_e2ee::derive_voice_key` | Already ingests (`ingest_*_envelopes_inner` → interleaved catch-up) — no change |

**The lock is now load-bearing for sealing too (#1079).** Send and edit hold no
lock *at the catch-up* — that is what makes the swap above safe — but they take
the per-conversation `mls_group_lock` for the seal itself, so a post can never
observe a committer's staged commit and be forced to guess its epoch. The lock is
taken after the catch-up and dropped before the post (whose re-seal path runs its
own catch-up), and always before `state.local_db`, matching `reconcile` and
`self_update`. See "The epoch gate" point 4.

**Locking caveat.** `catch_up_mls_group_interleaved` internally calls
`process_pending_commits_inner_with_hook`, which acquires the per-conversation
`mls_group_lock`. It therefore MUST NOT be invoked while that lock is already
held. `reconcile_group_mls_impl` (the add/remove committer) holds the lock for
its whole body, so the invite/remove paths run the catch-up in their *caller*
BEFORE reconcile is entered. Send/edit hold no lock and swap in place.

**Recovery seam — lost-race converge (#4).** The reconcile-internal lost-race
converge was the LAST epoch-advancing path still using a bare commit-only replay
(`process_pending_commits_locked`). Applying the winner's commit — or rebuilding
via external-join if the converge forks — advances past the current epoch, so a
current-epoch inbound message not yet ingested would be stranded
(`max_past_epochs = 0`), exactly the strand-through-rebuild the marathon flagged
for a continuous member. It now runs the INTERLEAVED
`catch_up_mls_group_interleaved` instead, decrypting each epoch's messages before
advancing/rebuilding past it. Because that catch-up re-acquires the
`mls_group_lock`, reconcile drops its own guard first (it returns immediately
after the converge, so this is equivalent to reconcile finishing and a normal
catch-up running). This extends the ingest-before-advance invariant to every
advance path — fetch/sweep/realtime (group-level catch-up), send/edit/invite/
remove (pre-op hoist), and now the recovery converge.

### The epoch gate — no envelope behind the log head (#1041)

The pre-op catch-up above is not atomic with the op that follows it, and that
window was the flake behind `pollis-tui/tests/ui_e2e.rs`. Two arms of one race:

- **Committer window.** A committer catches up at epoch *e*, then builds and
  CASes its commit. Any envelope sealed at *e* that lands between those two
  steps is decryptable only at *e*; the committer merges to *e+1*, discards the
  keys (`max_past_epochs = 0`), later fetches the envelope, fails to decrypt it,
  and marks it handled — silently lost.
- **Sender window.** A sender catches up at *e* and seals; a commit to *e+1*
  lands before its post. Every member is at *e+1* — nobody can ever read it.

Three enforcement points, lowest layer first:

1. **Protocol chokepoint (DS).** `SendMessageBody` / `EditMessageBody` carry
   the sealer's `(generation, epoch)` (read off the ciphertext's own MLS
   header — `envelope_lineage`). `/v1/messages/send|edit` keep an envelope only
   if that pair equals the commit log's head (`head_epoch_in`); otherwise 409
   `epoch_behind { head_generation, head_epoch }`. The main and log DBs are
   separate handles, so the gate is pre-check → insert → re-check → delete on
   mismatch (`apply_at_head`, `pollis-delivery/src/messages.rs`). A commit that
   lands *after* an envelope is admitted is the committer's problem (point 2);
   one that lands *before* makes the envelope unstorable. Unasserted bodies
   (older clients) are still admitted. Tests: `messages::epoch_gate_tests`.
2. **Committer pre-merge sweep.** On `Resolution::Won`, `publish_staged_commit`
   runs `sweep_before_merge` → `messages::sweep_current_epoch` BEFORE
   `finalize_won_commit`: it decrypts every envelope of the closing epoch at the
   still-live keys (without moving watermarks) and only then merges. Once the
   commit is in the log the DS admits nothing more at that epoch, so this sweep
   is complete. It stores through the same chunked helper as the replay (#2174);
   an envelope it cannot store fails the sweep. If the sweep fails twice the won commit stays STAGED (the next
   ingesting catch-up drains the epoch and adopts it from the log); a migration
   merges anyway with a loud log, because abandoning an opened successor
   lineage strands every member. Receipts for swept envelopes are owed with
   their rows and sent once the committer lets go of the lock (the receipt
   drain seals under it, see "Receipts are owed until sent" below).
3. **Sender re-seal.** Every post site — send, edit, redaction — goes through
   `messages::seal::post_resealing`: on `epoch_behind` it runs the interleaved
   catch-up, re-seals at the new epoch with a fresh `sent_at`, updates its own
   local row, and re-posts (up to `MAX_RESEALS` = 4, then a visible failure).
   The fresh stamp is now cosmetic — since #1087 a re-posted envelope simply
   takes the next **delivery sequence**, so it lands above every recipient's
   cursor whatever its timestamp says. Before that the stamp had to be refreshed
   or the re-post could sort beneath a cursor that had already moved.
   Receipts take the same path (`receipts::drain_owed`, below). Bounded replay
   on the receiver side:
   `CatchUpResponse.head` becomes a `ReplayBound`, so a receiver never applies a
   commit its fetched envelope set does not yet cover.

4. **Only the log decides an epoch (#1079).** All three points above assume the
   local epoch moves only when the commit log has spoken. `load_group_with_signer`
   broke that assumption: it merged any pending commit as a side effect of
   *loading a group*, so `try_mls_encrypt` — reached from the receipt emitter
   of the time, which took no MLS lock and fired at the end of every DM
   catch-up — merged a committer's staged commit mid-flight. On a
   lost race the device sat at a **phantom epoch** on a branch the log never held
   (`clear_pending_best_effort` then found nothing to clear, and the Kani-proved
   `invariants::resolve` never saw it); on a won one point 2's sweep opened its
   decryptor at the already-advanced lineage and skipped the whole closing epoch
   — the very loss the sweep exists to prevent.

   Three changes, lowest layer first:

   - `load_group_with_signer` no longer merges. Callers that need it do it
     themselves, in one line, where the decision belongs.
   - `try_mls_encrypt` and `export_group_info_blob` return "not now" when
     `pending_commit().is_some()` instead of resolving it. An encryptor does not
     get to choose a branch of history.
   - Which sites *may* merge is enforced on the source:
     `mls::merge_site_tests::no_new_site_merges_a_pending_commit` allowlists
     `(file, enclosing fn)` pairs — `reconcile::{merge_pending_in_suite,
     reconcile_group_mls_core, stage_reconcile_commit}`,
     `self_update::stage_self_update`, `group_state::apply_one_commit` — and
     fails on any other, including one whose allowlist entry has gone stale.

   Because a post must not merely *avoid* merging but must seal at a decided
   epoch, every user-initiated post now holds the per-conversation MLS lock
   across its seal. That is a type-level requirement, not a convention:
   `seal::seal_under_lock` demands a `state::MlsLockHeld` witness, constructible
   only from a live guard, so a new post site that forgets the lock does not
   compile. There is no lock-free caller any more: receipts seal under the lock
   too (below).
   Asking "do I have this group?" is `has_local_group`, never a failed encrypt —
   the edit/redaction repair probes used the latter, and a `false` there triggers
   an external-join rebuild.

Proofs (flows suite, `dms.rs`), each failing without the mechanism it pins:
`message_sealed_at_the_epoch_a_committer_leaves_is_still_delivered` (committer
arm, parks the committer at `SelfUpdateBeforeSubmit`),
`message_sealed_behind_a_landed_commit_is_resealed_and_delivered` (sender arm,
parks the sender at `EnvelopeBeforePost`), and
`a_read_receipt_cannot_advance_the_epoch_of_a_parked_committer` (#1079 — parks
the committer, drives `mark_messages_read` at it, and asserts the epoch and the
staged commit are both untouched).

**Receipts are owed until sent.** A DM delivered receipt used to be sealed with
no MLS lock straight after the catch-up that stored the message, and skipped
whenever it could not go: a staged commit (the encrypt returns "not now"), a
commit landing between seal and post (`epoch_behind`), or a locked device (a
push extension has no delete capability, #1135). Nothing re-sent it, since the
next pass found the message already stored, so most messages a phone stored
from a push were never acknowledged. Now:

- A receipt this device owes is a row in the local `receipt_owed` table
  (`receipts::RECEIPT_OWED_DDL`; `(conversation, kind, message)`, each row
  carrying the time its receipt states, NOT NULL: the store time for a
  delivered one, the reader's for a read one). A delivered one is written in the per-envelope savepoint that
  stores the message (`ingest::open_and_persist` → `owe_delivered_on`), so a
  stored inbound DM message always has its receipt sent or owed; a read one by
  `mark_messages_read`. Nothing is owed while the opt-out is on.
- `receipts::drain_owed` is the one way out, for every caller: the catch-up
  pass's tail (inline, or in a push fetch's deferred tail, #1804), the committer after its merge (`SweptEnvelopes::
  send_receipts`, in its own task, since the committer still holds the lock the
  seal needs), `mark_messages_read`, and the outbox drain (`flush_outbox`:
  unlock, reconnect, resume). It seals each frame (at most
  `MAX_IDS_PER_RECEIPT` ids) under the DM's MLS lock (`seal_under_lock`) and
  posts it through `seal::post_resealing`, which catches up and re-seals on
  `epoch_behind` like a message. A frame's rows are cleared only once it
  landed, or when the DS refused that one envelope in a way no retry fixes
  (it costs that frame and no other: the next is still sent); a locked device
  seals nothing and keeps them; a conversation that is no longer a DM or no
  longer has us, or the opt-out, clears all of it. One drain per conversation
  runs at a time per process (`AppState::receipt_drains`); one asked for
  meanwhile, including from inside the running drain's own re-seal catch-up,
  makes it go round again instead of waiting, whether the running round landed
  or failed, with the asker's ids; the end of a drain and a new request are
  decided under one lock, so no request falls between them. Two processes
  draining the same rows can each send a frame: the receiver's `INSERT OR
  IGNORE` makes that a no-op.
- The table exists on every open (`receipts::ensure_receipt_owed`): the app's
  strictly, the headless opens (notification and share extensions, the resume
  reopen) best-effort under the state lock with a short busy timeout, and the
  store's own savepoint if neither could (`database.md` → `receipt_owed` says
  why this is the one DDL a headless open runs). So a message a push fetch
  stores before the app's first unlock after the upgrade is still owed. Only a
  database that refuses the `CREATE` outright has no table; then the pass
  sends what it just stored once, from memory.

Tests (`dms.rs`, `rich_push.rs`), each failing before:
`a_read_receipt_asked_for_behind_a_staged_commit_still_reaches_the_sender`,
`a_delivered_receipt_sealed_behind_a_landed_commit_is_resealed_and_delivered`,
`a_message_a_headless_fetch_stored_is_acknowledged_by_the_apps_next_pass`,
`a_message_stored_before_the_apps_first_unlock_after_the_upgrade_is_acknowledged`;
unit tests in `receipts::tests` and `db::local::receipt_owed_open_tests`.

### Lost messages are visible (#1312)

Every path above exists to stop a device passing an epoch before it has read
what was sealed at it. When one is missed anyway, the watermark still has to
move past the envelope (holding it would wedge the conversation), and before
#1312 that was all that happened: no row, no log line. Losses were invisible by
construction, so a missing message looked exactly like one never sent.

Now `ingest::record_losses` runs after each pass's watermark is computed. For
every `message`/`edit` envelope at or below the new cursor that the pass did
not open, and that has neither a real row nor a `known_envelope` record, it
asks `messages::loss::classify`:

- **Not a loss** — sealed below the epoch this device was added to the tree at
  (`mls::first_join`), or in a lineage it never held. A Welcome sets that floor
  (`record_welcome_join`, replacing an earlier one); creating the group or an external join only
  sets it if none exists (`record_first_join`), because a recovery rebuild's gap
  was sent while the device was a member and IS a loss. A Welcome that re-adds a
  device which held the lineage before keeps the old floor instead (#1772): when it
  replaced a group the device still held, when the device dropped its group
  without seeing its removal (`note_unwitnessed_exit`: a rebuild over a pruned
  log, a fork recovery), or when a gap is recorded. Only that gap then passes.
  That is the accepted pre-join loss; one summary log line counts them.
- **Not a loss either** — refused with `evicted`: sealed at an epoch this device
  had been removed from (#1524). Logged as one `[ingest] … sealed after this
  device was removed` count.
- **Not a loss either** — never reached, and sealed inside a recorded
  out-of-tree gap `[from, until)` (`join_branch::left_gap`, #1765, #1772),
  counted with `evicted`. `from` comes only from the device's own view of the
  lineage, never from the DS:
  - the replay reached the commit that removed it: openmls staged it as removing
    our leaf (`StagedCommit::self_removed`), or refused the next commit with
    `UseAfterEviction`. `from` is the epoch the removing commit produced.
  - the user left (`leave_local_mls_group`): `from` is the epoch it held.

  For the replay to reach the removal, the DS keeps a removed device's commits
  from its last report on (see "Commit-log retention" above), and the client
  replays what it holds before a re-add can replace it:
  - a Welcome into a lineage whose group the device still holds:
    `poll_mls_welcomes` peeks at the Welcome's target inside a rolled-back
    savepoint (opening one consumes its KeyPackage) and runs the interleaved
    catch-up on that group first. What was sealed to the device before its
    removal opens; the eviction records the gap. A catch-up whose group is gone
    while a Welcome for the device is pending waits for that Welcome instead of
    external-joining (the I6 gate's own rule), so the Welcome, not a rejoin,
    brings it back;
  - a Welcome into a successor lineage: the post-join catch-up drains the old
    lineage before adopting the successor, as before.

  If the log was pruned past the device anyway (Tier 2, staleness, or a DS that
  collected it), it cannot tell where it was removed. It then errs toward
  showing: no gap, so everything it never reached from its last held epoch on
  shows, including what was sealed while it was out. #1771 used to start the
  gap one above the held epoch on two of these paths (a rebuild whose signed
  head tree lacked the device's leaf, and a Welcome into a successor), which
  passed real losses silently; both are gone. A signed GroupInfo from the
  removal is not used as a substitute: it is not chained to the device's own
  state, so a DS that refused a removing commit and kept its GroupInfo could
  present an earlier removal than the canonical one.

  Each stint out of the tree keeps its own gap (up to 32 per lineage): a device
  removed, re-added and removed again before it read past the first stint
  still passes that stint silently.

  `until` is the device's own join (external join or Welcome). The DS's
  `added_device_ids` hint is ciphertext-unverifiable, so it may only end a gap
  sooner (`readded_epoch`), never open one: a lying DS can only show more
  placeholders. A message sealed before `from` that the device never reached
  still shows.
- **`stranded`** — the replay started above its epoch, so it was never attempted.
- **`failed`** — attempted at its own epoch and would not open.
- **`lineage`** — sealed in a generation this device held but no longer does.

A loss writes a `[loss]` line to the on-device log (conversation, envelope,
sealed position, where the replay went, the join floor) — for `failed`, with
the step that refused it (#1520), e.g. `failed: secret reuse (message at (0, 9),
group at (0, 9))` — and, for a `message`,
a placeholder row (`message.undecryptable`). Clients render it as "This message
couldn't be decrypted on this device" with no author and no message actions,
only a link to Diagnostics (desktop `/diagnostics`, mobile Account → Diagnostics;
the TUI has no such page). A run of consecutive placeholders is drawn as ONE
row that says how many (`collapseUndecryptable` on desktop and mobile,
`message_lines` in the TUI); the rows themselves stay one per envelope. A
successful decrypt of the same id later replaces it; a control frame drops it.

Opening an envelope and storing its row are one local transaction (#1524,
`ingest::OneEnvelope`, a savepoint on the connection the provider writes
through): `process_message` persists the ratchet step that spends the key before
it returns, so a process killed between the two used to leave the key spent and
no row — the next pass hit `secret reuse` and wrote a placeholder for a message
the device had fully received. A row that will not store is now a `failed`
(storage) loss rather than a silent one.

**Stored in chunks, never past an unstored row (#2174).** Both the per-epoch hook
and the committer's pre-merge sweep store through one helper,
`ingest::epoch_store::store_epoch_run`, so every path (receive, open, send
catch-up, the cold sweep, the notification fetch, the committer) stores the same
way. An epoch's run is written in chunks of up to `CHUNK` (200) envelopes, each
one `BEGIN IMMEDIATE … COMMIT` (one sync at `synchronous=FULL` instead of one per
envelope), with every envelope still in its own nested `OneEnvelope` savepoint and
the run still in sealing order. The failure path is in the types:

- `EpochTxn` borrows the `local_db` guard's connection for one chunk inside one
  hook call and rolls back on drop (a panic included), so the shared connection is
  in autocommit again before the hook returns; nothing is open across a commit
  apply, a merge or an `.await`. The group is loaded inside the transaction.
- A chunk's outcomes reach `newly_delivered` / `failed` only as a
  `CommittedChunk`, which only a successful `COMMIT` returns.
- After every envelope and before `COMMIT` the transaction must still be open
  (SQLite rolls one back by itself on a full disk or an I/O error); a savepoint
  that will not release, and an envelope that hits a storage error, fail the chunk
  too, with the envelope rolled back rather than recorded as a loss. A failed
  chunk is rolled back whole (ratchet included) and re-run one envelope per
  transaction on a freshly loaded group, inside the same hook call.
- An envelope even that cannot store makes the run `Held`: the hook returns
  `EpochFlow::Hold`, the replay applies no further commit and makes no generation
  hop, the epoch does not count as reached (so no cursor passes any envelope sealed
  at it), and the next pass retries. The sweep returns `Err`, so
  `sweep_before_merge` keeps the won commit staged.
- A run entered on a connection already inside a transaction (never expected; a
  `debug_assert`) stores one envelope at a time on that transaction, as before
  #2174, and logs it. `OneEnvelope::release` reports a failed release, so that path
  counts such an envelope as a `failed` (storage), never as opened.

The per-envelope statements are `prepare_cached`, and each connection caches 64
statements (`db::local::STATEMENT_CACHE`) so they do not evict `mls_storage`'s.
Bench (the #2174 issue's harness, 500 envelopes into a 100k-message DB,
`synchronous=FULL`, Apple M-series APFS, medians): 155 ms per-envelope → 22 ms.

A lineage this device held before #1312 has no recorded join; its floor becomes
one above the epoch the first catch-up after the upgrade started at
(`loss::fallback_floor`), so control frames it posted before `known_envelope`
existed cannot come back as losses. The price is that one epoch stays silent.

**Why a decrypt failed (#1520).** `MlsDecryptor::decrypt` returns
`Result<_, DecryptFailure>`: a `DecryptFailureKind` naming the step (malformed
bytes, not a protocol message, foreign lineage, group id mismatch, no local
group, not an application message) or the openmls error variant from
`process_message` (`classify_decrypt_error`: secret reuse, too distant in the
past, generation too far in the future, wrong epoch, no past epoch data, AEAD
failure, malformed content, unknown sender, own-sender ratchet, invalid
signature, evicted, wrong wire format, storage error, unclassified), plus the
envelope's and the group's `(generation, epoch)`. The sender's leaf index and
ratchet generation are inside the encrypted sender data and the pinned openmls
does not put them in its errors, so they are not logged. The reason rides
`Ingested::Failed` into `record_losses`, and the failure is also logged when it
happens as `[decrypt] <conv>: <type> <id> would not open — <reason>`, once per
envelope id per process and again only if the reason changes
(`ingest::first_sighting`). `try_mls_decrypt` keeps its `Option` shape;
`try_mls_decrypt_why` returns the reason.

**Each envelope is opened once (#1629).** Two things used to put a second
decrypt on a fetched envelope and log a `[decrypt]` failure for nothing:

- A fetch returns this device's own receipts and edits. openmls answers
  `OwnPrivateMessage` for them (its own sender ratchet only encrypts), which was
  folded into "not an application message". It is now `own envelope`, a quiet
  skip that is never logged and never a loss.
- `catch_up_once` reads past the watermark first and posts the new watermark
  last, so a second catch-up of the same group in between (a wake racing a
  send's catch-up or a page load) fetched the same envelopes and hit `secret
  reuse` on every one the first had opened.

`decrypt_and_persist_one` now skips any envelope `ingest_guard::already_held`
finds (a `known_envelope` record, own or opened, or a real row; a placeholder
does not count) before decrypting. `catch_up_mls_group_interleaved` runs its
passes through `ingest_guard::coalesced`, which is single-flight per group: a
caller that arrives during a pass waits for it, then runs a pass of its own
unless a finished pass already answered its request, so a burst costs at most
one more pass. "Answered" means the read that pass applied was sent after the
request was made. Every caller takes a ticket from one counter
(`ingest_guard::FlightTable`, on `AppState::catch_up_flights`), every catch-up
read is marked (`ReadMark`) with the counter as it stood just before the read
went out, and a pass records as covered the mark of the read it applied, not
the count when the pass began. A pass reading for itself covers everyone who
asked before it started, as before. A pass applying a read made before it began
(a push fetch's prefetch, #1804) covers only the
requests made before that read, so a wake that asked after it, for a message
that read cannot hold, runs its own pass instead of returning with nothing
fetched. No polling or timers. Test:
`rich_push::a_wake_after_the_push_read_is_not_covered_by_the_push_pass` (fails
when a pass covers by its start instead of its read), and
`ingest_guard::tests::a_pass_covers_only_what_its_read_answers_for` and
`a_wake_asked_after_a_prefetch_read_gets_a_fresh_pass` (#2160).
A pass that re-enters its own group's catch-up runs in place (a task-local
records the groups the task is running), so it cannot wait on itself. What
still logs is a real fault. `secret reuse` on an id this device never opened
means the sender reused a ratchet generation, and the line says so.

**A late join is not a new device (#1571).** The pre-join pass above is right
for a NEW device (loss #2) and for what was sent before the USER joined (loss
#1). It was wrong for a device that was registered before its user became a
member and was left out of the tree (a skipped add, a failed Welcome): its
user was a member all along, and the device found the conversation empty with
no explanation. The snapshot (`ConversationState`) now carries
`device_registered_at` (`user_device.created_at`) and `member_since`
(`dm_channel_member.added_at` / `group_member.joined_at`); when a join is
admitted — an external join (`external_join_attempt`) or a corroborated
Welcome (`welcome_is_corroborated`) — `join_branch::record_entitlement` stores
`member_since` under `mls_kv` scope `pollis_entitled_since` if the device was
registered strictly before it. `record_losses` then writes a `stranded`
placeholder (and a `[loss] … registered but outside the tree` line) for a
below-floor `message` envelope sent at or after that instant and sealed below the epoch of that FIRST hold (the marker stores it, so a later removal and re-add, which moves the floor, keeps its gap silent per #1524)
(`loss::sealed_while_entitled`). A device registered after the membership
records nothing, and anything sent before the membership stays silent, so
losses #1 and #2 are unchanged; a DS that predates the fields reports neither
and nothing changes. The existing placeholder copy ("couldn't be decrypted on
this device … your other devices may still have it") is accurate for it, so
no UI or schema change was needed. A catch-up that began with no local group
and ended holding one (it joined) runs one more pass
(`catch_up_mls_group_interleaved`), so the conversation the user opened shows
those placeholders on the first open rather than after the next wake-up.

**A Welcome that fails to apply (#1571).** `poll_mls_welcomes_inner` still
acknowledges it (an unappliable Welcome — its KeyPackage private key gone with
a wiped local DB — must not be retried forever), and then
`rejoin_after_failed_welcomes` re-joins that conversation in the same pass:
the ack means no Welcome is pending, so the Kani-proved I6 gate
(`invariants::join_recovery`, unchanged) admits the external join that replaces
the device's unusable leaf. The conversation id is the row's
`PendingWelcome::conversation_id`. Skipped when the pass also applied a
Welcome for that conversation or the device already holds a group (a refused
replay fails the same way). What was sealed for the unusable leaf in between is
cryptographically gone and is shown as above; everything after is read.

Tests: `src-tauri/tests/flows/lost_messages.rs` forces a strand (a bare commit
replay) and a decrypt failure (`messages::test_hooks::corrupt_next_send`, a
`test-harness`-only hook) and asserts one placeholder each, and that pre-join
history, a device's own receipts/edits/deletes and a sibling device's frames
produce none.

### Recovery-path guards (revocation + membership lockout)

The external-join **recovery** paths in `process_pending_commits_locked_impl`
(no local group at start; group self-deleted during processing via eviction /
fork / epoch-gap) rebuild this device onto the published GroupInfo. Both are
gated by `may_rejoin_via_external_join`, which requires **two** things before it
lets a device rebuild:

1. `local_device_registered` — this device's `user_device` row still exists and
   is not revoked. Fails **closed** on a conn/query error (`group_state.rs:845`
   — "Fails CLOSED"): an unconfirmable device does not rebuild, and a legitimate
   one recovers on the next pass. The only fail-open case is an absent local
   device id, i.e. pre-enrollment;
2. `local_user_is_member` — the user is still a CURRENT member of the group
   (`group_member` / `dm_channel_member` / channel→group), mirroring the DS-side
   `writes::is_member`. Fails **closed** on error: this guards a membership
   *leak*, so when membership can't be confirmed we do NOT rebuild (never a
   permanent lockout — a real member recovers on the next pass).

**Why membership, not just revocation (fuzzer finding #2).** The DS
`/v1/commits` endpoint did not gate submissions on membership when this was
found. It does now — `pollis-delivery/src/lib.rs:570` rejects with `Forbidden`
when `writes::is_member` is false — and the client-side gate below is the other
half of the same invariant. A member who was
*removed* (their `group_member` row deleted) but whose device was NOT revoked
would pass the revocation gate, self-evict on catch-up, then external-join and
WIN its epoch on the CAS — climbing back into the tree and decrypting
post-removal traffic. The membership gate makes "a removed member rebuilds
itself" unrepresentable client-side. The `[Add(1), Remove(1), Add(2)]` shape is
the tightest repro (`removed_member_cannot_climb_back_via_external_join`): the
leak is only observable once a message is sent AFTER the climb-back.

Since #987 the membership check is an ordinary DS read
(`POST /v1/read/conversation-state`, `is_member`), so it holds no local lock at
all and stays safe to call from inside `process_pending_commits_locked_impl`,
which already holds `mls_group_lock`. It arrives on the SAME snapshot as the
GroupInfo and the pending-Welcome flag — one server-side read transaction — and
it fails **CLOSED** (`Option<bool>`, `None` reads as "not a member"), while
`welcome_pending` seven lines away fails OPEN. Those two biases are opposite on
purpose; see `commands.md`, "The client holds no database credential".

The `local_device_registered` gate here is the client half of the same
fail-closed logic the DS enforces server-side: the external-join **recovery** path
in `group_state.rs` treats a transient error as "cannot confirm membership → do
NOT rebuild" (a real member simply recovers on the next pass), so a blip can never
climb a removed device back into the tree (#430 P2).

## MLS durability hardening (#430)

A cluster of fixes that make membership state durable against dropped writes,
races, and duplicate deliveries. All are additive to the flows above.

- **Atomic DS commit bundle (P0).** `submit_commit` (`pollis-delivery/src/commit.rs`)
  writes the commit, its resulting-epoch GroupInfo, and any Welcomes inside **one**
  `IMMEDIATE` libsql transaction: all-commit-or-all-rollback. A partial write
  (commit lands, Welcome lost) used to be possible and recoverable only via the
  client's external-join fallback — the safety net was the exception path, not a
  guarantee. `IMMEDIATE` takes the write lock at BEGIN, so concurrent submitters
  still serialize exactly as the bare conditional INSERT did (one winner per epoch,
  no fork). The accept decision remains the single conditional
  `INSERT … SELECT … WHERE based_on = head … ON CONFLICT DO NOTHING`.
- **Eviction/remove reconcile backstop (P1).** The MLS post that evicts a removed
  member is best-effort; if dropped, the removed device is gone from the server
  roster but LINGERS in every remaining member's LOCAL tree (still a recipient of
  new-message seals) until some unrelated membership change re-runs reconcile — a
  forward-secrecy gap. The cold-launch/reconnect sweep now runs a backstop
  (`mls/sweep.rs`) after catching each group up: a cheap local-tree-vs-roster
  pre-check (`local_tree_has_stale_leaf`, two SELECTs + a local MLS load; its decision comes from `sweep::has_stale_leaf`, which asks `reconcile::desired_set` rather than restating the removal rule — the two were separate copies of one rule, and `desired_set` has grown conditions twice (#679's `valid_devices` gating, then the cross-signing verdict), so the next one would have silently left this precheck predicting the wrong thing (#1083)) and, only
  if a stale leaf remains, a `reconcile_group_mls_impl` retry that actually prunes
  it. Steady state (tree already matches roster) costs only the pre-check. The
  pre-check is now `local_tree_drift` and, on the sweep, also looks the other way
  (#1412): a live roster device with **no** leaf that has a claimable KeyPackage
  in the group's suite (`sweep::has_addable_device`, again derived from
  `desired_set`) wakes the same reconcile, which adds it. That device was skipped
  because its pool was empty when the commit that should have added it was made,
  and nothing revisited it. The skipped device is never recorded — it is
  re-derived from the tree on every pass, so it cannot disagree with a concurrent
  commit; racing members resolve on the commit-log CAS like any reconcile. The
  KeyPackage read runs only when some roster device lacks a leaf. The leave wake
  keeps the stale-leaf-only check, so a wake every member answers at once does not
  burn a claim per member from a pool that just ran dry.
- **Concurrent launch sweep (#2161).** `catch_up_all_mls_groups` and `reconcile_backstop_all` are one function, `sweep::sweep`, in one order: the directory read, then per conversation and up to `SWEEP_CONCURRENCY` (8) at once the catch-up (launch only) followed by the reconcile backstop, then serially, groups before DMs, the migration (launch only) and self-update backstops. The concurrent part is `for_each_concurrent` on the command's own future, not spawned tasks, so the command still returns after the last catch-up and the renderer's `isSyncing` and outbox flush stay ordered behind it. It relies on what already serializes one group: the single-flight catch-up (`catch_up_flights`), the group's MLS lock over its replay and reconcile, and `apply_welcome` requiring that lock's `MlsLockHeld` witness (#2200), so a re-add Welcome for a group the sweep is replaying waits for the replay. A drain started inside a catch-up pass is owed and runs once the pass holds nothing (`welcomes::may_drain_now`), which is what keeps two groups re-joined at once from locking each other. Owed drains run one at a time (`AppState::owed_welcome_drain`): catch-ups that end together find the first drain's fetch has answered them instead of fetching and applying the same Welcome again. There is no separate Welcome drain (#2160): each catch-up drains first when its own read says one is pending, and a pass's drain is the owed-poll drain, so concurrent catch-ups that all see a pending Welcome share one drain. Each catch-up is `catch_up_mls_group_interleaved` unchanged, so the sweep owes and carries its cursors and sends its receipts exactly as every other caller of that path does. Tests: `flows/concurrent_sweep.rs`. Bench: `flows/sweep_bench.rs` (ignored; a fixed delay per DS request via the harness's `DsLatency`).
- **Mobile, join-time and pre-seal backstop (#1571).** The sweep is desktop's, and runs once per sign-in/cold launch (`AppShell` mount) — a desktop left open for hours never runs it again. Mobile never ran it at all. In the incident a user's new desktop external-joined a DM seconds after creation while the creator's add of the user's older desktop (full pool) lost its race, and the new desktop stayed a member for thirteen hours without re-adding its sibling: no rule excludes a user's own devices (`desired_set` is user-agnostic), there was simply no trigger. Four more callers now reach the same `reconcile_if_tree_drifted`: `catch_up_mls_group_interleaved`, once, when a catch-up begins with no group and ends holding one (the joining device adds whoever is still missing — its own other devices included); the bridged `reconcile_backstop_all` (every conversation, no catch-up — mobile runs it after its landing and resume ingest pass, `mobile/lib/mlsBackstop.ts` from `useInboxRealtime`); `backstop_before_seal`, which `send::deliver_queued` runs after its catch-up and before sealing, at most once per conversation per `PRE_SEAL_CHECK_INTERVAL` (10 min, `AppState::pre_seal_checked`) so the next message into a conversation with a missing device adds it first; and `accept_dm_request`, which now catches the DM up and runs it, so the accepter's other devices are added by whichever device accepted. With last-resort packages `has_addable_device` wakes for a current build whose pool is empty; a device with nothing published (an old build's spent pool) still does not wake it.
- **Departures skip the pre-seal interval (#1874).** The DS bumps `conversation_membership_version` for an MLS group whenever an account or device leaves its roster: account deletion, identity reset, leaving or being removed from a group or DM, device revocation, and logout with data deletion. `send::deliver_queued` reads it on the catch-up it already makes (`CatchUpBody.want_membership_version`), and `backstop_before_seal` runs the check at once when it differs from the version `AppState::pre_seal_checked` recorded at the last check, interval or not. So the first message any remaining member sends after a departure is sealed only after the departed devices' leaves are removed. Edits and redactions (`edit_message`, `send_redaction_message`) run `backstop_on_membership_change`, which checks only on such a change, so they add no reads in steady state. Receipts are left out: they acknowledge what is already stored and carry no message content. Account deletion also has the DS send the `membership_changed` leave wake-up to every group and DM the account was in (`account::spawn_leave_wakes`), in addition to the deleting client's own. A DS without the field returns `None`, and the client keeps the interval alone. Older clients don't ask for the field and are unchanged.
- **Welcome dedupe + idempotent resubmit (P2).** A `UNIQUE (conversation_id,
  recipient_id, recipient_device_id)` index on `mls_welcome` (commit-log-DB
  migration 000002) plus `ON CONFLICT … DO UPDATE` upserts in the submit bundle
  and the new `POST /v1/welcomes/resubmit` endpoint mean a re-sent Welcome
  refreshes the blob and re-arms delivery instead of stacking a duplicate row — so
  a retried commit bundle can never wedge on a dup. See
  [database.md](./database.md#mls_welcome-migration-3--11-now-on-the-commit-log-db).
- **`is_member` gate on `POST /v1/commits` (P2).** The commit-submit handler now
  verifies the authenticated committer is a **current** member of the conversation
  (`writes::is_member`) before accepting — mirroring `/v1/group-info`'s gate. This
  is the server half of the client-side membership gate above; together they make
  "a removed member climbs back via external-join" unrepresentable on both sides.
- **Authenticated retention report + head-clamped floor (#681).** The catch-up
  high-water report is a **device-signed** `POST /v1/commits/since`
  (`auth::verify_request_identity`, same four `X-Pollis-*` headers as
  `POST /v1/commits`, refuses a revoked device) instead of an unsigned `GET`
  side-effect — nobody can raise the floor on another device's behalf. Paired with
  `prune_floor`'s clamp to `head − 1`, this closes what was a remote,
  unauthenticated, per-conversation commit-log wipe. Reads stay open; an
  unauthenticated report is dropped, which only ever leaves the floor conservative
  (an unreported member disables Tier 1).
- **Device-pubkey cache on the auth path (#658).** Every device-signed DS request
  used to re-read `user_device.mls_signature_pub_pq` from Turso; from the
  Cloudflare Container's network position that single query cost **2000–4700 ms**,
  and a first message in a fresh mobile group chains ~14 sequential signed calls
  (15–60 s of user-visible latency). `auth::DeviceKeyCache` — an in-process
  `(user_id, device_id) → verifying key` map on `AppState`, consulted by
  `writes::gate` and the two `lib.rs` call sites — removes that read on every
  request after the first. The **signature is still verified in full every time**;
  only the key lookup is cached.
  - *Revocation safety* is by explicit eviction: `/v1/devices/revoke`,
    `/v1/auth/logout`, `/v1/devices/resign`, `/v1/account/rotate-identity`,
    `/v1/account/delete`, `/v1/account/reset-recover`, `/v1/auth/register-device`
    and `/v1/auth/publish-device-cert` all invalidate. A 30 s **absolute** TTL
    (from insertion, never refreshed on use) backstops a hook that is ever missed.
  - *The read-then-evict race is closed by a per-key generation counter (#721).*
    A cache miss captures the key's generation **before** it reads the row; every
    invalidation bumps it (device-scoped) or a process-wide `bulk_generation`
    (user-scoped); an insert whose captured generation is stale is discarded. So a
    revoke that commits during an in-flight read can no longer resurrect the key
    for up to the TTL — the window is gone, not merely bounded.
  - *Negative results are never cached* — a missing row is the normal state of a
    device mid-enrollment, and a cached "unknown device" would 401 a device that
    has since registered.
  - *A failed lookup is a 503, not a 401 (#1500).* If the database cannot be read
    the request is refused (`AuthRejection::Unavailable`, `{"error":"unavailable"}`)
    — never authenticated, never cached — but a client is not told its perfectly
    good key is unknown. The cached entry points take the `Db` and check a
    connection out only on a miss.
  - *Depends on `max_instances: 1`* (`pollis-delivery/wrangler.{dev,prod}.jsonc`):
    one container ⇒ one cache ⇒ eviction is globally effective. **Raising
    `max_instances` breaks this** — a sibling instance would keep serving a
    revoked device's key for up to the TTL — so it would require dropping the
    cache or replacing eviction with a shared signal.
- **`user_device.last_seen` is bumped on the auth path** (`pollis-delivery/src/last_seen.rs`).
  #987 dropped the client's direct `last_seen` touch and nothing replaced it, so
  Settings → Devices showed every device's creation time. Now, after a cached
  verification succeeds (`auth::verify_request_inner` — every production
  device-signed endpoint), the DS spawns `UPDATE user_device SET last_seen =
  datetime('now') WHERE device_id = ? AND user_id = ? AND revoked_at IS NULL`,
  bound to both halves of the verified identity. Throttled by an in-process
  `LastSeenThrottle` (rides inside `DeviceKeyCache`) to one write per device per
  `LAST_SEEN_BUMP_INTERVAL_SECS` (15 min); fire-and-forget, a failure is logged,
  releases the slot for a retry, and never fails the request. Not
  security-relevant if the single-instance assumption breaks (N instances ⇒ ≤ N
  bumps per interval). Nothing else is recorded (no IP, no user agent). The only
  reader is `account_reads::devices` (own-device management columns); #720
  retention staleness keys on `conversation_watermark.reported_at`, not
  `last_seen`, so it is unaffected.

## Post-quantum suite: birth, migration, retirement (#454, #669)

### Which suite a new group gets

`CS_PQ`, always (`init_mls_group`). There is no decision to make and no code that
makes one.

**Why there used to be.** #454 shipped the PQ suite *alongside* the classic one and
`suite_for_new_group` (`mls/group_state.rs`) chose between them behind two gates: a
**roster gate** (every registered device on the desired roster, pending
`group_invite` rows included, had `pq_capable = 1`) and a deployment-wide **fleet
gate** (no unrevoked `user_device` seen within `FLEET_DORMANCY_DAYS` = 90 was still
classic-only). The roster gate alone was nearly vacuous — a group cannot see
*tomorrow's* invitees, and a PQ group that later has to admit a classic-only device
has only two options, both bad (skip it, or downgrade the group) — and the dormancy
window was what made "the whole fleet has updated" a reachable condition rather than
one hostage to a laptop in a drawer. Both gates failed toward availability.

**Why it dissolved.** #669 retired the classic suite outright: with one suite there
is no classic-only device to strand, so the gates have nothing left to protect
against. `suite_for_new_group`, `roster_is_fully_pq_capable`,
`fleet_is_fully_pq_capable`, `FLEET_DORMANCY_DAYS` and the `may_birth_hybrid`
predicate (with its I7 Kani harnesses) are all deleted, and `mark_pq_capable` with
them — nothing sets or reads `user_device.pq_capable` any more. The hard cutover was
available because the deployment has no active users; #669's own issue text assumed
it would have to wait out a 90-day fleet turnover, and that premise is what went
away, not the reasoning above.

### Suite generations — how an existing group moves

RFC 9420 has no "rekey to another suite" commit, so a migration is not an operation
on the group. `migrate_to_current_suite_if_due` (`mls/migrate.rs`,
≤`MAX_MIGRATIONS_PER_SWEEP` = 2 per sweep) stands up a **successor group** in
`CS_PQ`, moves the roster in by Welcome, and retires the predecessor. It fires for
any conversation whose stored suite is not `CS_PQ` — #454 wrote it as
"classic → hybrid", #669 generalised the trigger rather than deleting the path,
because `CS_PQ`'s code point is provisional and a renumber is exactly this
migration again with a different constant. In the steady state it is one local read
returning "nothing to do".

- Ordering key is the pair `(generation, epoch)`, compared **lexicographically** —
  the successor restarts at epoch 0, so a per-column max would read the migration
  as going backwards. Local `GroupId` is the conversation id verbatim at generation
  0 and `"{conversation_id}#g{generation}"` after; `mls_generation` tracks it.
- The whole thing is one **compare-and-swap**, enforced server-side: the DS accepts
  generation `N+1` at epoch 0 only when the submitter's `closes_epoch` names the
  head of generation `N` (`pollis_delivery::commit::accepts()`, Kani-proved). Any
  commit landing in the old lineage in between invalidates the migration rather
  than orphaning a commit on a lineage nobody will read again.
- Locally the successor is built under its own `GroupId`, so until the CAS resolves
  the device holds *both* lineages and a failure is a plain delete. Predecessor key
  material is dropped **last**, and only after the predecessor is drained to its
  head — it is the only thing that can still open pre-boundary envelopes, since
  `max_past_epochs = 0`.
- **No stranding**: before it creates anything, the migration claims a KeyPackage in
  the target suite for *every* roster device and aborts on the first miss — move
  everyone or nobody. A partial move would leave a device on the roster but never in
  the tree, unable to read its own conversation. #454 additionally gated on
  `pq_capable` (roster and fleet-wide); #669 dropped both reads, because the flag was
  only ever a *predictor* of this claim and the claim is the direct test.
- Forward-only: traffic sealed under the predecessor's suite before the boundary
  stays sealed under it. Nothing is re-encrypted.

Covered end-to-end by `src-tauri/tests/flows/pq_migration.rs` (suite-boundary
eviction of a stolen pre-migration leaf, dropped-Welcome recovery by external join)
and by the `model` fuzzer, which crosses the boundary mid-run and asserts no client
is stranded on a retired lineage.

### Self-update (#666)

`self_update_if_due` (`mls/self_update.rs`) rotates this device's own leaf: once on
join, then whenever its leaf in a conversation is older than `SELF_UPDATE_INTERVAL`
(7 days) plus a deterministic per-conversation jitter of up to `SELF_UPDATE_JITTER`
(2 days), capped at `MAX_SELF_UPDATES_PER_SWEEP` (3) per sweep. Desktop runs it from
`catch_up_all_mls_groups`; mobile from `reconcile_backstop_all` after its landing and
resume ingest pass (#1880); both are the one `sweep::sweep`, which runs the budgeted backstops
serially after its concurrent catch-ups (#2161), so the cap is exact, single-flight in `mobile/lib/mlsBackstop.ts`. Launch-driven, not a
timer — consistent with the no-periodic-polling rule; a group whose members are all
offline does not heal until one of them opens the app.

A group's founder starts with its rotation recorded (`init_mls_group`, as a migration's
successor does): its leaf is fresh by construction, so its first sweep owes nothing. Before
#1937 it committed a pointless epoch-0 rotation on the first launch after creating a group,
holding the group's MLS lock through that whole commit, and an admin approving a join request
right after unlocking queued behind it.

**Lock scope of a landed commit (#1937).** Reconcile and self-update hold the group's MLS lock
only until their commit is merged. The follow-ups (`reconcile::after_epoch_advanced`: voice
re-key, then the pin-key and attachment-key-ring re-wraps, which go out together) change no MLS
state and are DS round trips, so they run with the lock released; each re-derives from the
current epoch and the DS key-state writes are monotone, so a later epoch only makes them
redundant. The independent reads at the top of a reconcile pass (account-key pinning, claimable
devices, registered devices) and its KeyPackage claims also go out concurrently. Flows tests:
`groups::a_new_groups_founder_owes_no_self_update`,
`groups::an_approval_releases_the_mls_lock_before_its_key_follow_ups`. A wait of a second or more
for the lock is written to the diagnostics log (`[mls] waited …ms for the MLS lock`).

**An approve returns once the DS records it (#1960).** `approve_join_request` answers the admin
as soon as `POST` approve lands (the requester is on the roster then, ~1 s); the reconcile that
adds their devices to the tree, and the `membership_changed` notices to the requester and the
group room, run on in a task started with `AppState::spawn_background`. The requester is
told only after the add, so the group they open has their Welcome. A failed or interrupted add
(the admin's app closes) heals on the next reconcile by any member, as a failed add always did;
mail sealed before it is the first acceptable loss. `AppState::settle_background` waits for the
tasks; the flows harness's `approve_join_request` calls it. Flows test:
`groups::an_approval_returns_before_the_requesters_mls_add`.

The requester's side has the same shape (#1959): the unlock's `initialize_identity` waits for its Welcomes to be applied, acknowledged and their keys adopted (`mls::poll_mls_welcomes_deferring`), and the post-join self-update, KeyPackage top-up and re-joins follow in the background under the cross-process lock again. Flows test: `groups::the_unlock_returns_before_the_post_join_self_update`.

Two things depend on it. **PCS**: without it, a compromised leaf stays readable
until membership happens to change. **Commit size**: unmerged leaves dominate a
`CS_PQ` UpdatePath (`kem_output` is 1120 B under X-Wing vs 32 B under the retired
classic suite's DHKEM), so without
self-update commit growth is linear in unmerged leaves — measured at 8→16 members,
+10.6 KB unmerged vs +2.4 KB merged.

## Pinned-message key state (#99)

Each MLS conversation has one random 32-byte AES-256-GCM pin master key, `Kpin`.
Pin snapshots are sealed directly under it, exactly once, at pin time. What
rotates with the epoch is only the ~60-byte server-side WRAP of `Kpin`
(`pin_keystate`, main DB): AES-256-GCM under a KEK derived from the current
epoch's exporter — `export_secret("pollis-pin-kek", &[], 32)` — guarded by the
same lexicographic `(generation, epoch)` CAS as `mls_group_info`.

Because `max_past_epochs = 0` destroys the previous exporter at every merge, the
re-wrap is **cache-based, not unwrap-based**: a device that holds `Kpin` keeps it
in the local `pin_key_cache` table (same trust domain as `mls_kv`) and, after any
epoch advance, wraps the CACHED key under the CURRENT exporter. The hook
(`pinned_messages::maybe_rewrap_pin_key`) fires at every
`voice_e2ee::on_mls_epoch_changed` site — committer reconcile, receiver replay,
self-update, suite migration, generation hop — plus once per catch-up pass as a
durability backstop beside `ensure_group_info_published`. Steady state is one
local SELECT.

How a device COMES to hold `Kpin`:
- **group creation** — the creator mints it at epoch 0 (`init_mls_group`), as an
  insert-only DS write (`mint: true`), so two racing minters can never fork the
  key: exactly one insert wins and the loser refetches and adopts;
- **first pin in a pre-#99 conversation** — the pinner mints on demand;
- **Welcome join** — `try_adopt_pin_key` fires right after the Welcome applies,
  BEFORE the post-join self-update advances the epoch, while the joiner still
  sits at the exact epoch the adder's re-wrap targeted;
- **external join** — the joiner's own commit advances the epoch past the stored
  wrap, so it adopts lazily once any key-holding member processes its join and
  re-wraps (pins read as "not yet available" until then — an honest intermediate
  state, never a wrong one).

The honest guarantee: any current member, including one enrolled long after a
pin was created, reads every pin. A removed member cannot unwrap any wrap made
after its removal, and the membership-gated DS reads refuse it the rows; but
because `Kpin` itself never rotates, a removed member who extracted it while a
member AND can read Turso directly (a breach) could open pins created after its
removal. Rotating `Kpin` on removal would close that at O(pins) re-encryption
per membership change — the issue explicitly traded that away, since a removed
member could equally have cached every plaintext it ever saw.

## Attachment file key ring (#1382)

**Uploads use the ring while the #2109 switch is off** (as shipped). Once it is
on, new uploads are shared objects keyed by their own digest, which travels
inside the MLS message (`commands.md` → "shared_files"), so they need no ring;
the ring below is kept, minted and re-wrapped unchanged either way so every
member keeps opening the files stored under it.

Attachments were sealed under a per-conversation **file key ring**
(`commands/file_keys.rs`), built exactly like `Kpin` above: random 32-byte keys,
stored server-side only WRAPPED under `export_secret("pollis-file-kek", &[], 32)`
in `file_keystate` with the same `(generation, epoch)` CAS and head ceiling, and
cached unwrapped in the local `file_key_cache`. Its hooks sit beside the pin
key's: `maybe_rewrap_file_keys` at every epoch-advance site (committer reconcile,
receiver replay, self-update, suite migration) and the catch-up backstop;
`try_adopt_file_keys` right after a Welcome or external join;
`mint_file_keys_for_new_group` at creation (insert-only mint, `key_version = 1`).
So every current member — including one that joined later, by external commit, or
on a newly enrolled device — opens every file the conversation ever shared.

The one difference: **the ring rotates on removal.** The device that commits a
removal (`reconcile.rs` → `file_keys::on_member_removed`) records a durable
"rotation owed at `(g, e)`" mark, then appends one fresh key wrapped at the
post-removal epoch; uploads always use the newest key and record its version
(`kv`) in the MLS-encrypted `_att` reference, so a removed member who kept the
old ring cannot open files posted afterwards. Old files are not re-encrypted. The
DS refuses every fork (re-wrap keeps `key_version`; rotate is exactly `+1`), and
the mark clears only once the ring holds a key added at or after `(g, e)`, so two
racing removals cannot leave a removal un-rotated. This replaced convergent
encryption (key = HKDF(SHA-256(plaintext)), hash stored by the DS), under which
the bucket and the DS could decrypt every attachment. Proof:
`src-tauri/tests/flows/file_keys.rs` (mint, late join, rotation on removal).

**A device without the ring is never stranded by epoch skew.** The wrap is bound
to one epoch and openmls keeps no past exporter, so a device that had not adopted
the ring used to be able to open the DS's wrap only while sitting at exactly that
epoch. Two production strands followed (a 1:1 DM photo failing with "file key is
not available on this device yet" while text went through): (1) *behind* — the
upload runs before the send's catch-up, so a device one commit behind the peer's
re-wrap failed every attempt, Retry included; (2) *ahead* — one commit of its own
(the post-join self-update, a periodic leaf rotation) before the peer re-wrapped,
and it was locked out until the peer came online. Now `upload_key` /
`key_at_version` catch the conversation up and look again when they find no ring
they can open, and every device keeps the file KEK of each epoch it leaves
(`file_kek_history`, `keep_epoch_kek` before every merge) so it opens a wrap from
any epoch it was a member at, then re-wraps at its own epoch. What is left — a
wrap at an epoch from before this device joined, whose holders are all offline —
is a wait, not a failure: the outbox keeps the send `pending`
(`file_keys::FileKeyUnavailable`) and the next drain sends it.

## History transfer between own devices (#1735)
A new or lagging device can copy decrypted history from a sibling (`docs/history-transfer-design.md`). MLS-relevant rules: no MLS state moves; the receiver's request lists, per conversation it holds a group for, its join position (`mls::join_position`: the lineage's `first_join`, else the current epoch). A lineage held but unreadable when the request is made is included too (#2224): its position is the recorded join, else the head's epoch, so no load is needed and its copied rows land. The source sends a conversation only after a successful catch-up of that group leaves its local group (`mls::local_position`) at or past that position — otherwise the conversation is deferred, since edits/deletes sealed before the receiver joined are visible only to the source. Changes the receiver decrypts after joining but before it holds their target are kept in `pending_message_change` and applied on arrival.

## Multi-Device Enrollment

When a new device (deviceC) enrolls for an existing user:

1. **Approval path**: existing device approves → wraps `account_id_key` for deviceC
2. **DeviceC's `finalize_enrollment`**:
   - Publishes device cert (`ensure_device_cert`)
   - Publishes 5 `CS_PQ` KeyPackages (`ensure_mls_key_package`)
   - External-joins every group the user belongs to (`external_join_group`)
3. **Other devices** process deviceC's external-join commits on next read/send

The approver does NOT reconcile during approval (deviceC has no KPs yet at that point). DeviceC handles its own group joining via external-join.

**Cert re-signing on identity rotation.** When the account identity key rotates (`account_identity::reset_identity`, and opportunistically on every `pin::unlock`, behind the unlock in steady state with every leaf-changing step waiting for it, #2185; see `commands.md` → auth), every `user_device` row certed under the old key is stale and re-signed by `resign_stale_device_certs` (`mls/device.rs`). The candidate query (`stale_cert_candidates`) skips **revoked** rows (`revoked_at IS NULL`, #685): a revoked device can never rejoin the tree, so re-signing its cert is wasted work and would resurrect a valid-looking cert for a deliberately-retired device. (It also skips rows with a NULL leaf pub, which get their cert when that device next runs `ensure_device_cert`.)

## Secret channels (#2555)

A secret channel is a channel of a group that only its own members see or read. It is **its own MLS group**, keyed by the channel id, with the shape of a DM: its roster is `secret_channel_member` (`database.md`), never the group's members or invitees (`directory::desired_roster`, `writes::in_desired_roster`). Group membership alone, admins included, never admits.

- **One chokepoint.** `writes::member_predicate` admits a public channel through its group and a secret channel only through `writes::secret_member_predicate` (a member row AND a current group membership). Everything gated on `is_member` follows: catch-up and envelope fetch, publish, watermarks, reactions, pins, file key state, GroupInfo publish, commit submission (so an external commit by a non-member is refused) and `/v1/mls/conversation-state` (no GroupInfo for a non-member to build one on), LiveKit tokens for its room and call, room send-data, and abuse reports. Push recipients (`push::conversation_recipients`), the retention roster (`messages::channel_member_device_rows!`), cert-publish watermark seeding, `commit::current_member_devices`, `reads::member_since`, mute rows, mention pings (`broker::kind_fits_target`, both ends in the channel) and admin message deletes (`messages::channel_group_role`, only in a channel the admin is in) are scoped the same way.
- **Resolution.** `directory::RESOLVE_COLUMNS` / `RESOLVED_GROUP_SQL` resolve a secret channel to itself, so the catch-up answers `mls_group_id == channel_id` and `conversation_ids == [channel_id]`; the group's own catch-up lists its public channels only. The answer's `group_id` names the owning group, whose imported records (`ingest`) the channel shares. The client keys everything off the DS answer: the send seals to the channel's group, the realtime wake goes to the channel's room (every conversation keeps its own always-open room), the call key is exported from the channel's group (`voice_e2ee::resolve_mls_group_id` no longer trusts a renderer hint naming another group), and mentions resolve against the channel's members (`messages::send::channel_roster`, `@everyone` = its members).
- **Old clients never meet one.** Listings carry secret channels only when the request asks (`secret_channels: true` on the bootstrap and group reads), so a build that predates them never mistakes one for public.
- **Membership.** `create_channel` with `visibility: "secret"` creates the channel and its first members in one DS transaction, then `init_mls_group` + `reconcile_group_mls_impl` add every roster device. `add_secret_channel_members` (any member may add any human member of the group) reconciles the adds; new members read from their join epoch. `leave_secret_channel` forgets the local group and wakes the channel's room with a `kind: "leave"` `membership_changed`, as a DM leave does (#1081); the DS bumps the membership version so the next sender removes the leaf before sealing (#1874). The last member out deletes the channel, history and all (`secret_channels::reap_emptied`).
- **Removal cascade.** Leaving or being removed from the group takes the person out of every secret channel in it in the same DS transaction (`secret_channels::leave_all_in_group`, backed by the `group_member_leaves_secret_channels` trigger), bumps each channel's membership version, tears down any it emptied, and wakes the survivors' rooms (`secret_channels::spawn_leave_wakes`). Account deletion does the same (`mls_groups_of` includes secret channels). A removal rekeys the channel: the flows test `secret_channels.rs` shows a stolen copy of the removed member's leaf opens nothing sent after.
- **Admins.** A group admin who is not in a secret channel learns of it only as its `admin_visibility` allows (`hidden_secret_channels` on the group reads): `count` its id, so it counts and can be deleted (`channels/delete` admits an admin when the policy is not `none`, or when the admin is in it); `details` also its name and member count; `none` nothing. The policy is a DS filter, never a key, and grants no read. Renaming and arranging a secret channel take a member.
- **Older builds.** A device's build reports what it can do (`caps`, `DEVICE_CAP_SECRET_CHANNELS`) with every cert and key-package publish, stored as `user_device.caps`. A secret channel's device lists (`/v1/read/key-packages` with `pairs_for_conversation`, `/v1/read/registered-devices` with `conversation_id`) hold only capable devices, so the reconcile never adds an older build (and evicts one that reverted); the DS also refuses a Welcome to, a commit or a catch-up from, GroupInfo to, a room token for, and a push to an incapable device. Creating with or adding someone who has no capable device is a 409 `needs_update` naming them (`secret_channel_needs_update` in the apps); the DS answers it only to an actor allowed to make the change (a group member creating, a channel member adding) naming the group's own members, so it says nothing about other accounts. Their device joins on the next reconcile after it updates. No inbox ping names a secret channel (mentions are refused by `kind_fits_target`, the core sends none, reactions skip the ping), since every device of a person is on their inbox; members hear of it through the channel's room and the capability-filtered push. `/v1/ingest/fetch` leaves out the records sealed to a channel key (and counts the head without them) for a device that is not capable.
- **Arranging.** `channels/move` counts `position` among the channels the mover can see; a secret channel it is not in keeps its neighbours (`channel_order::full_position`).
- **Discord move.** A channel private on Discord proposes a new secret channel; the admin moving it starts it. A claim's relay-signed guild proof lists the move's private channels its holder could view on Discord (`GuildProof::channels`, Discord's own permission order: owner, Administrator, `@everyone`, role, then member overwrites); the DS adds them to each that is a secret channel of the group (`secret_channels::admit_from_discord`), their devices external-join, and the imported history is read again from the start. Its records are sealed to the channel's own ingest key, derived from the channel's file key ring (`discord_move::channel_key`), so the group's ring opens none of them; `/v1/read/ingest` also serves them to its members only. See `docs/discord-move.md`.

## Voice Key Export

Voice channels reuse the same MLS group as the channel's messages (a secret channel's call, its own group's). The shared per-room symmetric key is derived from the MLS exporter secret at the current epoch:

```text
voice_key = MlsGroup::export_secret(
    label   = "pollis/voice/v1",
    context = epoch.to_be_bytes(),
    length  = 32,
)
```

Both peers compute the same 32-byte key because both hold the same exporter secret at the same epoch. The key is handed to LiveKit's `FrameCryptor` (AES-128-GCM, libwebrtc-native) via `RoomOptions::encryption` so the SFU only ever sees ciphertext audio. On every commit merge in `process_pending_commits_inner` the key rotates without a reconnect: the new key is installed in ring slot `epoch % 16` and every local sender cryptor is moved onto that slot with `set_key_index` (installing alone never moves a cryptor) — see `voice_e2ee::on_mls_epoch_changed`, `voice_key_ring.rs`, and [audio-processing.md](./audio-processing.md#end-to-end-encryption).

## Message Encrypt/Decrypt

**Send** (`send_message`):
1. Poll welcomes → interleaved ingesting catch-up (`catch_up_mls_group_interleaved`) to reach the current epoch while decrypting any current-epoch inbound message first, so this device's own send can't strand it (#440)
2. For a TEXT message, pad the plaintext to a size bucket (`messages::framing::pad`) so the ciphertext length no longer leaks the message length (metadata minimization, issue #331 v2, `docs/metadata-minimization-design.md` §4.1). Attachment envelopes are left unpadded. Then `try_mls_encrypt(local_db, group_id, plaintext)` → MLS ciphertext
   - **Threads (#825):** a reply into a thread uses `messages::framing::pad_threaded`, which appends a `0xF7` trailer carrying the thread root's ULID **after** the plaintext, inside the same `0xF5` frame. `thread_id` therefore never reaches the DS or Turso — the server has no notion of a thread and cannot paginate one. A threaded send always takes the padded frame, attachment envelope or not, because the trailer has nowhere else to live; an unthreaded send is byte-for-byte what it was before threads.
   - **Link previews (#1987):** a sender-built preview of the message's first link rides as a `0xF9` trailer (`framing::pad_with_trailers`) after the text and after any thread trailer, never before it, so a pre-preview client's `thread_of` still finds `0xF7` right after the text and its `strip` returns the text alone. The payload is `link_preview::wire::LinkPreview` JSON (url, title, description, and an `image` reference with `_att` field names). `wire::decode` is the one chokepoint on receive: at most 8 KiB, https only, the URL must appear as a whole token in the text (or as a token that parses to it: a capitalised host, a missing trailing slash, a bare `www.` link read as `https://www.`), title/description cleaned (control and bidi-override characters removed) and cut to 200/300 characters, a malformed `image` dropped alone. A message with a preview always takes the padded frame. Edits carry the trailer too (an edit rebuilds the message, preview included); an edit applied from `pending_message_change` drops the preview.
   - **Origins (#1180):** a message a bot forwards from Discord carries a `0xFA` trailer, written last (after the thread and preview trailers), holding `pollis_app_manifest::MessageOrigin` JSON (snake_case: source, author_id, author_name, author_username, author_is_bot, message_id, sent_at, edited_at, reply_to, thread_parent, reactions; at most 2 KiB; an import's history carries the same trailer, #1179/#2416/#2417). A pre-origin client's `strip`, `thread_of` and `link_preview_of` read past it, so it shows the bot's text. `framing::origin_of` reads it; `MessageOrigin::from_json` validates it on send (`send_message_with_origin`, before the outbox row) and on ingest (source in the allow-list — `discord`, `slack`, `telegram`, `matrix`; ids by each source's own rule, `is_source_id`: Discord and Telegram 1..=32 digits, Slack `[A-Z0-9]` user ids and `ts` message ids, Matrix `@name:server` user ids and ids of 1..=255 printable ASCII; names ≤ 100 characters with no control characters; optional `reactions`, at most 12 `{name, count}` read-only counts with names ≤ 48 characters); a malformed one is dropped and the message stays an ordinary one. Edits carry no origin trailer: the row's origin is kept.
   - The trailer sits after the plaintext, and the header + length prefix are untouched, **so a client that predates threads reads the same length prefix and recovers exactly the same plaintext**. A thread reply degrades to an ordinary channel message on an old client rather than to mojibake — which a new marker byte would have caused, since `strip` returns unrecognised frames verbatim.
3. Store ciphertext in `message_envelope` (remote) and `message` (local) — the
   local row was written BEFORE step 1, as the outbox entry (below), so this
   step fills its ciphertext and clears its `send_state`

### The durable outbox (#1335)

A send used to write its local row only after the slow part — resolve, catch-up,
seal — and post after that. The first send in a fresh group can take a minute
while the renderer already shows the message as sent, so a process killed in
that window lost it with no trace: no row, nothing unsent, nothing to retry.

Now `send_message` writes the local `message` row first, `send_state =
'pending'` with an empty ciphertext, under the id the renderer named it with
(`new_message_id`), and only then delivers (`messages/outbox.rs` →
`send::deliver_queued`). The row IS the outbox, so every read path — pages,
previews, threads, search — shows the message across restarts with no second
copy to keep in step. A confirmed DS post clears the state. A failed attempt
sets `'failed'` when a later one may succeed (offline, 5xx, 429, an outdated
client) and `'rejected'` when none can (`outbox::is_permanent`: the resolve says
the sender is not a member, or a DS 400/403/404/410/422 — typed as
`ds_client::DsRefused`, whose text is unchanged). The renderers show both alike
with Retry / Discard. An unsent row cannot be edited (there is no envelope to
target).

**Leaving the app mid-send (#2590).** The row survives, but something has to send it:

- **iOS** asks for background time and finishes the sends in flight (#1678). One it has no time
  for waits for the next foreground.
- **Android, process alive:** `SendKeeper` sees the last activity stop and, if a send is in
  flight (`pollis_sends_in_flight`), holds the push fetch's foreground service (#1804) until it
  finishes, which keeps the network open, Data Saver included.
- **Android, process gone or retries spent:** `SendJobService`, a persisted job that needs a
  network, calls `pollis_outbox_flush`. An unlocked app in the process drains its own outbox;
  otherwise `notify::outbox` opens the database with the notification key escrow and makes one
  attempt per message. While something is left the job reschedules itself with a growing delay.
- **Desktop:** quitting hides the windows and waits up to 5 s for the sends in flight.

The background send holds no account key. The one thing a send needs it for is the deletion
capability's hash (#1086), so `message.delete_hash` stores that hash when the row is queued. Edits,
Vault saves and receipts do need the key, and wait for the app. Two cases still wait for the app
to be opened: notification content "Nothing" (no escrow), and Android's "Force stop", which
cancels jobs. Checked by the flow `a_message_left_by_a_closed_app_is_sent_without_it` and, on an
emulator by hand, `mobile/scripts/maestro-send-and-leave.sh`.

**Silent retries before "Not sent" (#2055).** A send or Retry whose attempt
fails transiently (`ds_client::is_transient`: the link, a timeout or a DS 5xx)
does not write `failed` yet. `outbox::deliver` keeps the row `pending`, so every
UI still shows it sending, and tries it again in place after each of
`outbox::RETRY_DELAYS` (2 s, 5 s, 15 s; the shape of the renderer's emoji retry,
#1562). It writes `failed` only when the delays are spent, when the OS says the
device has no network (`net::peer::platform::probe`, `online == Some(false)`;
mobile and Windows cannot tell, so they run the delays), or when the app starts
leaving for the background (`notify::lock::suspend::is_leaving` / `left()`,
which also cuts a wait short). A refusal no retry fixes is still `rejected` at
once, and any other error (an outdated client, a missing session) is `failed`
at once. Each attempt is a whole `deliver_once`: the same envelope id, the
message's own lock and its place in the conversation's line, and nothing is held
between attempts, so the conversation's later sends go through it as an ahead
pass and keep stored order. While a loop runs, its id is in
`AppState::outbox_retrying`; a drain's attempt on it leaves the row `pending`
(`Attempt::Own { hold }`), since the loop decides when it reads "Not sent".
Retry first sets a `failed` row back to `pending`. The drain itself stays one
attempt per message. Pinned by `outbox::tests::only_a_transient_failure_…` and
the flows `a_brief_network_blip_is_retried_silently_and_never_reads_failed`,
`a_send_that_keeps_failing_reads_failed_once_the_retries_are_spent`,
`a_send_while_known_offline_reads_failed_at_once`,
`a_retry_through_a_blip_reads_sending_until_it_lands` and
`a_send_waiting_to_retry_holds_nothing_and_keeps_its_place` (harness hooks
`fail_next_deliveries`, `set_retry_delays`, `set_known_offline`,
`states_written`). The renderers' `send_state` mapping is unchanged.

The row's `sent_at`: every attempt refreshes it while the row has never been
sealed (empty ciphertext), so a message queued offline for hours lands at the
time it actually went out; the first attempt that SEALS persists its stamp, and
every later attempt posts that one unchanged — a re-seal does not move it — so
after a crash-after-post, whose retry the DS answers as a replay of the first
post, the sender's copy sits where every recipient's does.

**One catch-up rule, and the critical path of a send, an edit and a delete (#2141, #2160).**
Every caller reaches a group's replay through `catch_up_interleaved` (`messages/ingest.rs`): send,
edit and delete (`send::catch_up_before_seal`), channel and DM ingest, the sweep, the realtime
membership wake and the push fetch. Its pass makes ONE `/v1/conversations/catch-up` read, inside
the per-group single-flight and after the caller's ticket (`ds_reads::catch_up_envelopes`): the
envelopes with their log head, the membership version (#1874), a DM's members and block state,
what is pending for this device (`pending`: an undelivered Welcome anywhere, the KeyPackage pool
and last-resort package), the published GroupInfo's position, and the delivery cursors this device
owes (below). Then:

- **Welcomes.** No caller drains up front any more. If the read says a Welcome or a refill is
  pending, or the DS cannot say (`invariants::may_skip_welcome_drain`, Kani-proved; the
  last-resort case always drains), the pass applies nothing and returns `DrainFirst`; the drain
  runs right there holding nothing, and a second pass reads again. So the drain still finishes
  before the replay and before any seal, and in the steady state costs no request. Where a drain
  may not run (inside a pass or a drain, `welcome_drain_may_run_here`) a pass never asks for one.
  A pass that returned `DrainFirst` covers nobody (`ReadMark::NONE`).
- **Commits.** The pass skips the `conversation-state` read only when it can change nothing:
  `invariants::may_skip_commit_fetch` (no commit at or past the local position is below the
  bound, no newer lineage, a bound present, no staged commit and no unconfirmed join branch, both
  read under the `local_db` guard that loads the group; Kani-proved). It then goes on with an
  empty batch, so the dangling-commit clear, the initial-epoch hook, the GroupInfo backstop, the
  re-wraps, the recover check and the report all run unchanged.
- **GroupInfo backstop.** It reuses the head this pass read (the batch's, or the catch-up's when
  the batch went unread; never an earlier pass's) when that head is at or past the local position
  (`invariants::group_info_backstop_may_skip`); otherwise it reads as before.
- **Metadata for a seal.** The pass hands back what its own read said (`ConversationMeta`). A
  caller answered by someone else's pass (`coalesced` returns `None`), or by a pass that applied a
  push prefetch, reads the metadata itself (`ds_reads::catch_up_for_seal`), as before. So the
  membership version a seal compares is always read after its request.

A send then gates a DM on the block state in one place, before anything is sealed (`dm_blocked`:
the read's own `blocked`, or one `/v1/directory/users` check against a DS that predates it), reads
the channel roster only when the text names someone (`send::Mentions`, parsed once and used for the
roster gate, the audience, the direct mentions and the `@all` ping), and returns once `settle` has
run: the room wake-up and the inbox pings go on in a background task holding a
`suspend::send_started` guard. A self-delete resolves its conversation once, and `pin_message` /
`list_pinned_messages` take the MLS group id from `AppState::mls_group_memo`, which every catch-up
read fills (and empties on "not a member"). What still serialises is unchanged: enqueue before any
network, settle only after the DS confirms (#1335), Welcomes and catch-up applied before the seal
(#440, #371), the sealing lock (#1079), the conversation's line order (#1636), an edit written to
the row only after its post (#1555), the redaction before the envelope removal, and the pre-seal
backstop (#1874). The DS requests each command makes are counted and asserted in
`src-tauri/tests/flows/chat_latency.rs`; receive, open, the drain-first rule, the block gate, an
older DS and the report rule in `round_trips.rs`.

**Owed delivery cursors (#2160).** A pass no longer posts `/v1/watermarks/advance` before it
returns. It records each conversation's new cursor in the local `kv` table
(`messages::owed_cursor`, per device, only ever forward), in the same database as the rows it
covers, and the next request that reaches the DS carries them: every catch-up read
(`CatchUpBody::advance`) and every push fetch. The DS applies each one with the watermark
endpoint's own `apply_advance_watermark` (membership check, `MAX` upsert, `reported_at`), before it
reads the envelopes, and answers how many it processed (`advanced`); only those are cleared. No
task outlives its pass, a lock or a kill loses nothing (the next request after the unlock carries
them), and a fetch never re-reads what was stored. A DS that predates the field answers no
`advanced`: the pass then posts what is owed itself, inline, as before. Delivery receipts keep
their own durable path (`receipt_owed`, below).

**Retention report (#2160).** `report_applied_epoch` posts `/v1/commits/since` only when the
`(generation, epoch)` moved past what the DS last took from this device for this group, or a day
after it did (`group_state::retention_report_due`). The cache (`AppState::retention_reported`,
keyed `(device_id, mls_group_id)`, kept as a max) is set only on a 2xx and cleared with the user
database (lock, logout), so the first pass after a launch or an unlock reports.

**Acting on a message still being sent (#2141).** A send's stub carries the core's id from its
first frame (the renderers keep a few `new_message_id`s ready, `utils/messageIds.ts` /
`lib/messageIds.ts`), so a pending row can be replied to, edited and deleted. A reply names it and
the line order delivers the original first. Delete is discard. An edit (`edit_message`) takes the
send's outbox lock: never sealed, the row's text is rewritten and the send carries it (no edit
envelope, nothing reads as edited); sealed (the DS may hold it), the edit is queued in
`outbox_edit` and `deliver_edit` delivers its target first. Only a `pending` row qualifies: a
failed one offers Retry and Discard, and one with attachments refuses the edit. Reactions and pins
stay off until it is delivered.

**Rapid sends: stored at once, delivered in order (#1636).** The composer
never waits on a send: on desktop and mobile every tap calls `send_message`
immediately and shows its stub (mobile stubs are `pending-<ms>-<seq>`, so two
made in one millisecond never share an id). One tap is still one send
(#2099): the composer takes its text at the tap and refuses a second submit
until it has rendered cleared (desktop `ChatInput`, mobile
`lib/composerSubmit.ts`), because submits delivered in one batch would
otherwise each mint a new id for the same draft, which no id-based guard below
can merge. The core makes the order:

- **Stored at call time.** `send_message` stamps `sent_at` and registers the
  send in `AppState::outbox_enqueuing` before its first await, then writes the
  `pending` row (attachment bytes first, then the row) before any catch-up or
  network work. A kill after that point loses nothing. A conversation's line
  order is `(sent_at, id)` over its unsent rows: the order the core received
  the calls.
- **Delivered one at a time, in stored order.** Every delivery (a send, Retry,
  the drain) goes through `outbox::deliver`, which holds the conversation's
  line lock (`outbox_locks["line:<conversation>"]`). Under it, it waits for any
  earlier send still writing its row (so a text sent right after an attachment
  never overtakes it), delivers every earlier `pending` row of the conversation
  oldest first, then its own. A send that finds its own row already delivered
  by an earlier caller returns it. The order therefore holds whichever trigger
  runs, and across restarts: the drain walks `(sent_at, id)` and takes the same
  lock.
- **`sent_at` follows seal order.** A never-sealed row still re-stamps at its
  first seal (it lands at the time it went out), but never earlier than its
  stored stamp, and every later never-sealed unsent row of the conversation
  whose stamp would then sort before it is moved just after it, in order
  (`outbox::restamp_on`). Seals run in line order, so stamps, seals and DS
  `seq` agree.
- **Failed and rejected rows do not block.** Only `pending` rows are delivered
  ahead of a send. A `failed` or `rejected` one is skipped, so it never holds up
  the messages behind it, and a new send never retries it. Retry (and, for
  `failed`, the drain) sends it later. If it was never sealed it re-stamps then
  and lands after the messages that overtook it. If it was sealed, its stamp
  stays (the DS may hold it).
- **Nor does a row waiting for its file key.** A `pending` attachment row
  whose last attempt stopped on `FileKeyUnavailable` is noted in
  `AppState::outbox_awaiting_key` (memory only) and passed over by later sends'
  ahead passes. The drain and its own Retry still try it. Every attempt checks
  the key (`r2::check_outbox_upload_key`) before reading any attachment bytes
  out of the database, so a wait costs a key lookup, not a 100 MiB read.
- **An ahead pass never changes an earlier row's state on a transient error.**
  It leaves the row `pending` and moves on. Only a refusal no retry fixes is
  recorded (`rejected`). `failed` is written only by the row's own call, Retry
  or the drain (`outbox::Attempt`), and by the first two only once their
  in-place retries are over (#2055).
- Both line queries (`AHEAD_SQL`, `BEHIND_SQL`) read the partial index
  `idx_message_unsent_line (conversation_id, sent_at, id) WHERE send_state IS
  NOT NULL`, never the whole conversation. A unit test pins the query plan.

Ties on `sent_at` (calls arriving at the core within the clock's resolution)
fall back to the id. Pinned by `outbox::tests` (the line and the re-stamp) and
the flows `a_burst_of_concurrent_sends_is_delivered_once_each_in_stored_order`,
`a_burst_killed_mid_delivery_is_delivered_once_each_in_order_after_restart`
`a_failed_message_does_not_hold_up_the_next_and_lands_when_retried`,
`a_later_send_never_marks_an_earlier_row_failed`,
`a_text_sent_right_after_an_attachment_never_overtakes_it` (the enqueue gate,
with the attachment's row write held at the `OutboxBeforeRow` rendezvous),
`a_send_that_never_writes_its_row_does_not_hold_up_the_next`, and
`file_keys::a_photo_waiting_for_the_file_key_does_not_hold_up_the_next_send`.
No wire or remote-schema change; one additive local index.

**Attachments are the outbox's too.** The row is on screen from the moment the
user sends, uploads included, so the upload is as durable as the send: the
renderers pass `send_message` the caption plus `attachments` (a picked file's
path — scope-checked by the Tauri shim like `upload_media`, `file://` stripped
on mobile — or a desktop paste's staged id). The core sizes each from what is
already known (file metadata, the staged buffer's length) and refuses anything
over the R2 cap, or a message over `MAX_OUTBOX_BYTES_PER_MESSAGE` (4× the cap),
before reading a byte; then stores each attachment in `outbox_attachment` in its
own short insert (a paste straight from the staging buffer, no copy), and only
then writes the message row — the commit point — before any network work,
releasing the staged copy. Bytes whose row was never written (a kill between the
two) are swept when the database next opens. The bytes are plaintext only inside the
SQLCipher database, under the session's `db_key` — never a file (#1000). Until
they are uploaded the row holds a provisional `_att` envelope with no `key`,
which both renderers draw as pending. Delivery (`outbox::finish_uploads`)
uploads them one at a time — each blob read just before its upload and moved
into it (a repeat after a kill uploads a NEW v1 object under a fresh random file id
and the orphaned first object is collected by the DS sweep once nothing references it;
with the #2109 switch on it seals to the SAME shared object instead, whose claim tells
the retry it is already stored) — swaps in the finished
envelope, byte for byte the renderers' encoding, and drops the bytes in one
transaction, then posts. A keep-data sign-out keeps queued attachment messages
exactly as it keeps queued text — they sit in the per-user SQLCipher database,
which a delete-data sign-out or a wipe removes whole. The outbox is per user:
`flush_outbox` reads only the open `pollis_<user>.db`, and `logout` unloads it
before another account can unlock, so user B's session never sees, let alone
sends, user A's queue. A kill during the upload loses nothing.

**Sensitive media (#1568).** An attachment marked sensitive in the composer
carries `sens: true` in its `_att` entry — inside the MLS-encrypted message, next
to `bh`, so the DS and R2 never learn which media are marked. The key is omitted
when false, so an unmarked attachment is byte-identical to one from before the
flag; a client that predates it ignores the key and shows the media unblurred.
Receivers (and the sender's own copy) draw it as its blurhash with a centred eye
until revealed; the reveal is in-memory UI state keyed by attachment id
(`frontend/src/stores/sensitiveRevealStore.ts`), shared by the message, the media
grid and the gallery, and gone on restart.

**Discard withdraws what may have left.** A row the seal never touched (empty
ciphertext) never left this device and is simply deleted. One that WAS sealed may
have landed — a crash after the post, then an attempt that failed for another
reason — so Discard first withdraws it the way a self-delete does
(`edit_delete::retract_for_everyone`: redaction for anyone who fetched it, then
the envelope removal, a no-op when nothing landed — after first asking whether
the sender may still act in that conversation) and refuses if that fails for a
reason that may pass (offline), so it never leaves recipients a copy the sender
could still have deleted. If it fails for good (no longer a member, the
conversation gone) there is nothing left they could ever withdraw, and the row
goes anyway rather than staying undiscardable. Deleting an
unsent row routes here. A redaction or admin tombstone that reaches an unsent
row (`outbox::SOFT_DELETE_SQL`) also settles it: a delete targets only an envelope
that exists, and leaving the state set would trip the CHECK and hold the ingest
cursor.

**Edits go through an outbox too (#1555).** An edit used to rewrite the
sender's local row and then post, outside the outbox — a kill in between left
the sender's copy edited and everyone else's not, with no retry. Now
`edit_message` stores the edit in `outbox_edit` first (`messages/edit_outbox.rs`)
and leaves the row as every member holds it; `edit_delete::post_edit` seals and
posts, and only after the DS has the envelope does `confirm_edit_on` write the
text to the row and drop the entry, in one transaction. Reads overlay the pending
text with `edit_state` (`pending` drawn as an ordinary edit, `failed` /
`rejected` labelled "edit not sent"). Every attempt at one edit reuses its
envelope id; the DS's edit write replaces the target's pending edit envelope,
so a retry after a post that landed unseen replaces it with the same text. One
attempt per target at a time (the outbox lock keyed `edit:<id>`); a target
deleted meanwhile drops the edit. The same drain delivers them, after the
messages (`OutboxReport.edits_delivered` / `edits_failed`), and `retry_message`
on an edited message retries its edit.

**Drained, event-driven, single-flight.** `unlock` (every cold start) spawns
`flush_outbox`; the renderers call it after launch, on a realtime reconnect, on
the browser `online` event (desktop) and on resume (mobile). Those triggers
often coincide, so a drain that arrives while one runs (`AppState::outbox_drain`)
never overlaps it — but is never dropped either: it sets `outbox_rerun`, the
running drain goes round once more before letting go, and if that drain had
already finished its last pass the waiting caller drains itself. So a reconnect
that lands while the unlock drain is failing offline attempts still gets its
pass. It delivers `pending` and `failed` rows oldest first and leaves `rejected`
ones to the user. No timer. The waiting caller is answered with the whole
drain, every pass folded together: the extra pass it asked for usually finds
nothing, and when only that pass was returned the renderer saw an empty report
and never re-read rows the drain had just delivered.

**Idempotent.** A retry reuses the message id — the envelope id. One attempt
per message runs at a time (`AppState::outbox_locks`), and an attempt re-reads
the row once it holds the lock, so a drain behind an in-flight send finds it
settled. If an earlier attempt's envelope DID land (the process died before
recording it), the DS answers the re-post as a replay —
`pollis_delivery::messages::send_envelope_once`: 200, nothing stored, no second
push. Before this the re-post hit the `message_envelope.id` primary key (a 500)
and would have marked a delivered message failed forever. The replay is:

- **author-bound** — answered only when the stored row is a `message` in the
  same conversation whose `delete_token_hash` equals the body's (an HMAC of the
  id under a key only the author's devices hold, identical on every retry).
  Anything else gets `Forbidden`, the same answer a non-member gets, so it
  reveals neither that the id exists nor where. Because the hash proves
  authorship, a replay does not consult CURRENT membership: a sender removed
  after a delivered-but-unrecorded post was a member when it landed, and the
  retry settles instead of failing forever;
- **serialized per id** — every post of an id holds that id's lock across the
  replay check and the whole insert-then-verify epoch gate, so a retry can never
  call "replay" on a first post's row that its own post-check is about to delete
  (the DS is a single instance, so a process-local lock covers every post);
- **checked before the epoch gate** — a replay sealed at an old epoch is still a
  replay, and the gate's clean-up deletes by id.

A recipient that somehow fetches the id twice keeps its one row
(`loss::has_real_row`).

**Receive** (`get_channel_messages` / `get_dm_messages`):
1. Poll welcomes
2. `catch_up_mls_group_interleaved` — enumerate every bound conversation, fetch
   its un-ingested `message_envelope` rows from Turso, and replay commits ONCE
   for the shared group, decrypting each conversation's envelopes at the epoch
   they were sealed at (via `try_mls_decrypt`) *before* advancing past it
3. Strip size padding (`messages::framing::strip`) — a no-op for legacy/unpadded
   sends and attachment envelopes, detected by the framing version byte — then
   cache decrypted content in the local `message` table; advance each
   conversation's watermark independently
4. Read the requested conversation's page from the local `message` table

Decryption is interleaved with commit replay because `max_past_epochs = 0`: a
message must be decrypted while the local group is still AT its epoch (see
`envelope_epoch`, which parses an envelope's epoch without touching group state).

### One group load per epoch, not per message (#875)

The decrypt path is `MlsDecryptor` (`mls/group_state.rs`): a group loaded ONCE
for the run of envelopes sealed at the epoch it sits at. `try_mls_decrypt` is
that type used for a run of length one, and until #875 it was the whole path —
every single envelope re-read the join config, group context, ratchet tree,
transcript hash, confirmation tag, leaf index, group state, message secrets,
resumption PSKs and proposal queue out of `mls_kv`, re-parsed the lot, decrypted
one message and threw it away. **Measured: 12 `mls_kv` SELECTs + 1 UPDATE per
message, now 12 SELECTs for the whole run + 1 UPDATE per message** — a
200-message catch-up went from 2400 statements to ~212.

Holding the group across a run is not a shortcut. Decrypting an application
message mutates exactly one thing — the secret tree inside
`message_secrets_store`, which ratchets forward so a consumed key cannot be
reused — and openmls persists that itself, inside `process_message`, before it
returns (`will_modify_secret_tree` → `write_message_secrets`), precisely so
forward secrecy survives a crash mid-batch. Nothing else about the group changes
during application-message processing. So the reload this replaced was reading
back the bytes the previous decrypt had just written, and a crash half-way
through a run leaves exactly the state a crash half-way through the old loop
left. That per-message write is forward secrecy and must never be optimised
away; `a_run_of_envelopes_loads_the_group_once` asserts it is still there.

**A decryptor must never outlive its epoch.** A commit changes the group out from
under a held copy. `epoch_store::store_epoch_run` opens one per chunk of an
`on_epoch` firing, inside the chunk's transaction, and drops it before the hook
returns, so before the replay applies the next commit — the only correct
lifetime. Anything longer decrypts against a superseded key schedule.

### Reading a stored group: `StoredGroup`, `GroupHead`, the compact tree (#2158)

**One way in.** Every production load of a stored group is `provider::StoredGroup::read`
(or `load_stored_group(_at)`, which wraps it), an exhaustive enum:

| Variant | Means | What every path does |
|---|---|---|
| `Absent` | No group, including a delete that stopped part way (openmls reads any missing row as no group) | Recovery may rebuild: the I6 join gate, Welcome, external join |
| `Loaded(MlsGroup)` | The group | As before |
| `Unreadable` | Rows present that do not decode (JSON or compact), or a failed read | **Holds everything**: no replay, no hook (so no cursor moves and no placeholder is written), no external join over it, no Welcome over it, no create over it, no delete, no generation hop. The rows stay for a build that can read them, and the held envelopes stay on the DS |

Before #2158 a load error was folded into "no group" (`.ok().flatten()`), so one row that
failed to decode turned into an external rejoin and the loss of every envelope sealed before it.
The chokepoints that act on "no group" each match `Unreadable` explicitly: the replay start and
end-of-pass gate (`process_one_generation`), `apply_one_commit` (`CommitApply::Unreadable`),
`external_join_attempt` / `build_external_commit` (which refuse while ANY lineage from the device's
current generation through the one being joined is unreadable, `StoredGroup::first_unreadable`, so
a join never moves the device off a lineage it still owes envelopes on), `join_from_welcome`,
`create_mls_group_in_suite`, `forget_local_mls_group_at` / `forget_unconfirmed_branch`,
`maybe_advance_generation` (`stored_successor`: an unreadable successor anywhere before the first
readable one stops the hop) and `adopt_undrainable_joins` (`welcomes::adoptable`: no adoption while
any lineage from the recorded generation through the joined one is unreadable), the decrypt hook (`MlsDecryptor::open` →
`NoDecryptor::Unreadable`: the epoch counts as not reached; a direct decrypt reports
`DecryptFailureKind::GroupUnreadable`, never "no local group"), and history import (an unreadable group
counts as held: the copied rows are decrypted text that touch no MLS state, so its history lands and
the transfer is never stalled by it; before #2158 they were dropped as "no group"). `has_local_group` is
`Loaded` only. Guard:
`every_stored_group_load_goes_through_stored_group_read` fails any new `MlsGroup::load` outside
`provider.rs`.

**The head read.** `GroupHead::read` decodes only the `GroupContext` and `GroupState` rows (µs,
flat in group size) and answers "what epoch, is a commit staged". It has **no existence meaning**:
rows can be present while the tree is gone or unreadable. It is used at exactly four sites, each
after or followed by the full load that decides, so "head present, load fails" is a no-op:

- `ensure_group_info_published`: the head positions the backstop (a staged commit skips it), and a
  position already confirmed costs no load; otherwise the group is loaded before any DS read (a group
  that does not load returns, as before), and the publish confirms only when it actually posted.
- the dangling-commit clear (`clear_dangling_commit`): loads only when the head shows a staged commit.
- the pin and file re-wraps (`rewrap_kek_if_behind` in `pinned_messages` / `file_keys`): compare the
  head with the cached wrap position first; only a stale wrap loads, exports and labels, all inside
  one `local_db` guard and with the LOADED group's position.
- the history-request join position (`mls::join_position`, #2224): only after the full load found the
  lineage `Unreadable` (held), and only when no join is recorded for it; it gives the current epoch,
  the bar a load would give. `Absent` still has no join position.

Everything that chooses between replaying and recovering keeps a full load: the replay start, the
held-before check in `catch_up_interleaved`, the recovery gate, and the applied-epoch report. So an
idle catch-up pass decodes the tree 4 times (was 6, or 8 with pin and file caches), pinned by
`flows::stored_group::an_idle_catch_up_decodes_the_tree_four_times`.

**The compact tree encoding.** `mls_storage::tree_codec`: a Tree row is
either JSON or `[0x00][layout byte][postcard body]`. `0x00` cannot start JSON text, and JSON rows are
read forever (an idle group's tree is only rewritten by its next commit). postcard is not
self-describing, so an openmls field change in `TreeSync` moves the layout: the layout byte
(`LAYOUT_POSTCARD_V1`) names it, the golden fixtures (`src/signal/fixtures/tree_v1.{json,compact}`,
`compact_tree_layout_is_unchanged`) fail a layout move, and
`tree_fixture_is_pinned_to_the_locked_openmls_rev` fails any openmls rev bump until it is rechecked.
An undecodable compact body, bytes left after the tree, or an unknown layout byte is `Unreadable`,
never `Absent`. Only the Tree
row (98% of a group's bytes); `MlsGroupJoinConfig` stays JSON (an untagged field postcard cannot read).
**Written compact** since #2158's follow-up, which shipped only after the reader release was what
the fleet ran and the client-policy minimum (#1611) was raised to it on every platform
(`docs/deployments.md` → "Compact tree writer"); downgrading below the reader is unsafe.
`LOCAL_SCHEMA_VERSION` is not bumped (a mismatch wipes the DB).

### The receive path's remaining round trips (#875)

Four N+1 loops on the same path were collapsed at the same time. All four are
query-SHAPE changes only — no cache, no new trust:

- **Envelope fetch** (`messages/ingest.rs`): was one Turso query PER CHANNEL, and
  `catch_up_mls_group_interleaved` is the central receive path (every outbound
  message, realtime hint, sweep and welcome runs it), so a send in a 20-channel
  group cost 20 sequential round trips first. Now one `conversation_id IN (…)`
  statement; the watermark subquery correlates on the outer row's own
  `conversation_id`, which is what keeps "strictly past THAT conversation's
  watermark" true for a shared statement.
- **Hex decode** (`messages/ingest.rs`): every `message`/`edit` envelope was
  hex-decoded twice per pass — once by the lineage pre-parse, once again inside
  `decrypt_and_persist_one` on the identical string. The pre-parse now hands the
  bytes down.
- **DM TOFU re-check** (`messages/ingest.rs`, `dm.rs`): one Turso query per peer
  on EVERY ingest pass → `safety::batch_check_and_pin_account_keys`, which
  already existed and was already used by `mls::reconcile`.
- **Round trips before the store write** (`messages/ingest.rs`, #1610): a DM
  ingest used to run membership lookup → welcome drain → TOFU re-check →
  envelope fetch one after another (about 1.2 s against the dev DS before
  anything was stored). Now two chains run side by side: lookup → TOFU re-check,
  and welcome drain → catch-up (which checks membership itself). A channel's
  group lookup runs alongside the welcome drain, and its result is kept in
  memory (`CHANNEL_GROUPS`: a channel never changes group), so a later ingest
  of that channel skips it. Watermark posts and delivery receipts go out
  together after the replay. The welcome drain still precedes the catch-up, so
  a just-joined device has its group first.
- **Added-leaf verification** (`mls/device.rs::IdentityDirectory`): the cert
  rows for every user the batch's add hints name arrive WITH the commit batch
  (`added_identities`), one directory per replay pass, instead of one query per
  added device.

**Deliberately NOT cached across passes: `account_id_pub`.** The directory is
rebuilt from the DS snapshot on every replay pass and by every reconcile, and
memoizing it across passes would save a read. It is not done, because the
invalidation story does not hold: a rotation exists precisely because the old
account key may be compromised, and a cached pre-rotation key would verify a
cert forged under it — a wrong ACCEPT, widened from one pass's verification to
every later one. A read per pass is the price of that being impossible.

### Leaf cross-signing

`device::IdentityDirectory::leaf_verdict(user, device, leaf_signature_key, scheme)`
is the ONE function that decides whether a leaf belongs to the user it claims,
on both the committing side (every claimed KeyPackage, every retained leaf) and
the replaying side (every leaf a commit added). Inputs come from the DS
(`AddedIdentity` / `DeviceCertRow`); the verdict is computed on the client,
because it is a signature check over a chain rooted in the user's own
`account_id_pub` and the DS is outside the trust boundary.

| verdict | when | committer, on a KeyPackage | committer, on a tree leaf | replaying member |
|---|---|---|---|---|
| `Certified` | device row live, `device_cert` verifies under the user's account key, **and the leaf key equals the certified key for the scheme** (`mls_signature_pub_pq` for ML-DSA-44, `mls_signature_pub` for Ed25519) | add | keep | — |
| `Unverifiable` | user not in directory, no account key, no device row, or cert columns NULL | **refuse** (burn) | keep | flag + eviction reconcile (which re-reads and keeps it if certified) |
| `Uncertified` | device revoked, cert fails, or the leaf key is not the certified key | **refuse** (burn) | **evict** | flag + eviction reconcile evicts |

The key-equality clause is the load-bearing one: the previous check
(`verify_added_devices`, removed) verified the *row* and never compared the leaf
in the tree to it, so a valid cert for the real device vouched for an attacker's
leaf carrying the same `user:device` credential. It also keyed off the
committer-written `added_user_id` / `added_device_ids` columns (NULL → skipped,
multi-user add → first user only), which now serve only as the DS's prefetch
hint. Pinned by `device::leaf_verdict_tests` (unit) and
`src-tauri/tests/flows/cross_signing.rs` (with the in-process DS's own checks
switched off, the DS substitutes a forged KeyPackage: the committer refuses; a
committer that adds it anyway is flagged and evicted by every honest member; a
device Welcomed into that tree refuses to join until the leaf is gone).

**The DS enforces the same rule (#1851, `pollis-delivery/src/leaf_cert.rs`).**
It refuses, over its own `users` / `user_device` rows, anything that would put
a leaf in a group without a cert from the claimed account — and, holding the
rows, it treats a device with no cert yet as uncertified too:

| Object | Endpoint | Refused when |
|---|---|---|
| KeyPackage | `/v1/key-packages`, `/v1/key-packages/replenish` | it does not validate; `ref_hash` is not its KeyPackageRef; its suite or `last_resort` flag is not what it is filed as; its `user:device` credential is not the publishing device; or that device is not certified. One bad package refuses the request |
| KeyPackage | `/v1/key-packages/claim` | its leaf is not the claimed target's certified device right now (checked lazily, so rows stored before #1851 are judged by the same rule). The row is skipped, neither deleted nor spent, and the next one tried, up to 16; it is served again once the device's cert verifies |
| Welcome | `/v1/commits`, `/v1/welcomes/resubmit` | a new member's KeyPackageRef is not a stored package of a certified device, or no new member is the recipient device |
| GroupInfo | `/v1/commits`, `/v1/group-info` | it does not parse, has no ratchet tree, or has a leaf the stored GroupInfo lacks that is not certified |

Commits themselves are `PrivateMessage`s the DS cannot open, so the Welcome and
the GroupInfo are where it sees an add. Diffing against the *stored* GroupInfo
(not the previous epoch's) means a commit sent without a GroupInfo is caught
by the next one. `LeafCheck::Skip` (`submit_commit_with`,
`apply_claim_key_package_with`) exists only for tests: the flows harness models
a DS that does not check (`harness::set_ds_skips_leaf_checks`), and the
serialization tests use placeholder bytes. DS tests mint real material with
`pollis-delivery/tests/common/mls.rs`.

**Why replay still merges.** A commit the DS accepted is the canonical epoch,
the DS takes envelopes only at the head epoch (#1041), and the eviction commit
can only be built from the head, so a member that declined it could neither
send nor evict. Members merge and evict; a joining device, which holds no
group yet, refuses instead (`IdentityDirectory::never_certified`: a bad cert
chain or a key the cert does not cover; revocation does not count, since
members are already removing that leaf): `welcomes.rs::welcome_admits_never_certified_leaf`
before a Welcome is applied (the Welcome is acked and an `uncertified_mls_leaf`
event recorded), and `check_lineage_provenance` over every leaf of an external
join's GroupInfo.

`MlsStore` (`signal/mls_storage.rs`) counts its own statements under
`test-harness` (`mls_storage::counters`, thread-local so concurrent tests do not
contaminate each other), which is what makes the figures above assertable rather
than anecdotal. Its three statements also go through `prepare_cached` now — there
are exactly three and they run a dozen-plus times per message, so the SQL was
being re-parsed for query plans that never change.

## Message deletion — "delete for everyone" (E2EE redaction)

Deleting your own message is **delete for everyone**: it is redacted on the
devices of members who *already fetched* it, not just hidden from pending
recipients. `delete_message` (`messages/edit_delete.rs`) has two paths:

- **Self-delete** (you deleting your own message) sends an **E2EE redaction
  control message**: an ordinary `type='message'` MLS envelope whose plaintext is
  a `0xF6` framing frame (`messages/framing.rs` `pad_redaction` / `classify`,
  a sibling of the `0xF5` text-padding frame) carrying the target message id,
  padded to the same size bucket so a redaction is length-indistinguishable from
  a short message and the **server never learns which message was redacted**. It
  rides the normal send path (`/v1/messages/send`) so it inherits MLS encryption,
  per-conversation watermarks, envelope GC, and offline delivery — **no DS route,
  schema, or migration change**. On ingest (`decrypt_and_persist_one`, the
  `message` branch) a recipient honors the redaction **only if its
  MLS-authenticated author (`cred_sender`) equals the target message's stored
  author** — so neither the server nor another member can redact a message they
  did not write (the invariant test is
  `flows/messages.rs::sealed_non_author_edit_is_ignored`, which forges both an edit and a redaction). Self-delete also
  removes the original envelope + any pending edit via `/v1/messages/delete` (so
  a not-yet-fetched member never receives it and the ciphertext does not linger
  at rest) and soft-deletes the sender's own row (`content=NULL, deleted_at`).

- **Admin-delete** (a group admin removing another member's message) keeps using
  the server-authorized plaintext `type='delete'` tombstone (`apply_delete_message`
  writes it; ingest applies it epoch-independently) — an admin generally cannot
  author an MLS message on another member's behalf, and moderation is legitimately
  server-side. Rejected for DMs.

The redaction is a **control message**: no visible `message` row is written for
it on either side.

## Credential Format

Each device's MLS credential is `{user_id}:{device_id}` encoded as a `BasicCredential`. Parsed by `parse_credential_user_id` and `parse_credential_device_id`.

## Sealed sender (#331)

Message attribution is taken from the **MLS credential inside the ciphertext**,
never from the server-writable `message_envelope.sender_id` column. On ingest
(`messages/ingest.rs`), `try_mls_decrypt` returns `(plaintext, cred_sender)` and
the local `message` row is written with `cred_sender` — the tuple's `sender_id` is
deliberately *not* read for attribution. This is **always on**: because the
sender is authenticated by MLS, a server that rewrites `sender_id` can neither
forge authorship nor learn it from that column.

On top of that, **envelope-sender blinding** makes the stored `sender_id`
non-identifying. This is **UNCONDITIONAL** (#607) — there is no flag: every
outbound `message`/redaction envelope is posted `sealed = 1` with a fixed sentinel
(`SEALED_SENDER_SENTINEL = "sealed"`) as the envelope's `sender_id` instead of the
real user id, so a Turso breach/subpoena of `message_envelope` reveals nothing
about who sent which message. There is no way to emit an unsealed envelope (the
no-opt-out invariant test in `flows/sealed_sender.rs`). The local `message` row
keeps the real `sender_id` (it's the author's own copy on a trusted device; the
send path writes self-attribution directly rather than re-deriving from the
credential). The DS drops the "send-as-yourself" equality check for these sends
but keeps the membership authz unchanged — it still verifies the *authenticated*
writer is a member (`apply_send_message` in `pollis-delivery/src/messages.rs`).
Edit envelopes and admin-delete tombstones are sealed too (#2478): the DS stores
the sentinel for every envelope kind (`insert_envelope`, migration 000065), while
still membership-gating an edit on the authenticated editor, whose id the edit
body carries as the actor claim but which is never stored.

**Edit/delete authorization is now client-side (Solution A, #607).** Because the
stored `sender_id` is always the sentinel, the DS can no longer prove who authored
a message, so it stopped trying: `apply_edit_message` and the self-delete branch of
`apply_delete_message` gate on **membership only**; admin-delete still gates on the
re-derived **admin role**. Authorship is enforced **cryptographically on ingest**
instead — an edit or redaction is applied only when its MLS-authenticated author
(the credential inside the ciphertext) equals the target message's author
(`decrypt_and_persist_one` in `messages/ingest.rs`; invariant tests
`sealed_non_author_edit_is_ignored`, which forges both). The
one accepted trade: a non-author member can remove a *not-yet-fetched* envelope
from Turso (an availability cost), but cannot forge a *delete appearance* on any
member who already holds the message — that still requires a valid redaction or an
admin tombstone. **Deploy ordering:** the DS must ship this authz change BEFORE any
sealing client, or edits/deletes 403 in prod (see `docs/deployments.md`).

**Honest scope (§2.1).** This is an **at-rest** defense. The DS authenticates
every write with an `X-Pollis-User` header and gates on membership, so a *live* DS
operator still sees the sender in real time. Closing that axis is v1.5
anonymous-membership (not shipped — tracked in #489). See
`docs/metadata-minimization-design.md` §2.

## Metadata-minimized signalling (#331 v2)

The LiveKit realtime wake-up pings (`new_message` / `edited_message` /
`deleted_message` / `membership_changed` / `roster_changed`) are only a **hint to
fetch**. LiveKit forwards them in cleartext, so they deliberately carry **no
sender/actor identity** — no `sender_id`, `sender_username`, `deleted_by`, or (for
`roster_changed`) the per-user `joined`/`left`/device-id lists. The recipient
re-derives the true sender from the MLS credential in the envelope it then fetches
(sealed sender, above). Payload builders and a test that fails if any identifying
field reappears live in `pollis-core/src/commands/livekit_signalling.rs`
(`docs/metadata-minimization-design.md` §5).

The local `RosterChanged` event carries no lists either (#1506): nothing renders
a membership line, so both are bare refetch hints. See
`.codesight/wiki/safety.md` → "Membership changes are never announced".

## GroupInfo Publishing

GroupInfo is published (upserted to `mls_group_info`) after:
- `init_mls_group` (epoch 0)
- `reconcile_group_mls_impl` (after every commit)
- `process_pending_commits_inner` (after applying commits)
- `external_join_group` (after self-joining)

The UPSERT only overwrites if the new `(generation, epoch)` is lexicographically
greater than the stored pair — and, since the head-bound hardening, only if that
pair is at or below the commit log's own head
(`writes::refuse_above_head`): `generation` must be a lineage the log has
opened, and `epoch` at or below that lineage's `MAX(epoch) + 1`, which is exactly
the epoch a caught-up member publishes from. Monotone alone was unbounded ABOVE:
one member publishing `generation = 2^62` froze the row for the life of the
conversation, so every later republish lost the CAS and every external-joining
device read a tree for a lineage that does not exist. A refusal is a 409 carrying
the head, the same shape a stale `POST /v1/commits` gets. The blob is capped at
`GROUP_INFO_MAX_BYTES` (1 MiB).

The wrapped pin key (`pin_keystate`) is ceilinged by the same rule and for a
sharper reason: a frozen keystate refuses every re-wrap, so a member removed after
the freeze keeps a KEK that still opens the stored `Kpin`.

`POST /v1/welcomes/resubmit` carries three more gates beside "the caller is a
member": the RECIPIENT must be a current member (otherwise any member could park
an invitation for an outsider), the named lineage must exist, and a resubmit may
not overwrite an UNDELIVERED Welcome published by somebody else. The publisher is
recorded in `mls_welcome.submitted_by` (commit-log-DB migration 000006, stamped by
the submit bundle and by resubmit); overriding another member's pending Welcome
takes the head commit's author — the party that actually performed the Add — or an
admin of the conversation's group.

---
_Back to [index.md](./index.md)_
