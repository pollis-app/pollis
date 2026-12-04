# Runbook: the transparency-log signing key is compromised

> What to do when the online signing key (`STH_SIGNING_KEY`) leaks, or you have
> reason to think it might have. Implements the recovery path from #754.

## Why this document exists

Before root-signed key sets, this situation had no clean answer. The client pinned
the signer's public key as a compiled-in constant, so retiring a leaked key meant
shipping a client update — and that update was verified through the binaries tree
**the leaked key signs**. An attacker holding the key could vouch for their own build
of the fix. The remedy depended on the thing that was broken.

Now the client also pins an **offline root**. The root signs nothing but key-set
statements: "these key ids may sign these trees, until this date". Since #1454 the
app (`pollis-core/src/commands/transparency.rs`) and `pollis-verify` fetch
`/v1/key-set.json` on every check, verify it against the pinned root, and trust the
signers it names for that tree **in addition to** the compiled `PINNED_LOG_PUBLIC_KEYS`.

What that buys, and what it does not, as the code stands:

- **Rotating in a new signer needs no release.** A signer that only the root-signed
  key set names is accepted by every client that pins the root.
- **Retiring a signer that only the key set authorised needs no release.** Drop it
  from the next statement and clients stop accepting it on their next fetch.
- **Retiring a signer that is compiled into `PINNED_LOG_PUBLIC_KEYS` still needs a
  release.** The key set adds to the compiled pins; it cannot revoke them. A
  compiled key stays trusted until a release drops it or its `not_after` passes.
  Today's signer (`6cbd4b2aed5c4bf1`) is compiled in, so retiring *it* is the
  release path described below.
- **A key set that does not verify falls back to the compiled pins and alarms.**
  That covers a forged, malformed or expired set, or one naming no signer for the
  tree. The in-app check reports `Alarm` (or `Mismatch` for "verify this build"),
  and `pollis-verify` fails the report. A key set that cannot be fetched at all
  (404, network) falls back silently, because an old or self-hosted log publishes
  none.

So the goal is that no step here requires shipping a binary. That holds for every
signer rotated in through the key set. For the compiled signer it does not hold yet.

## Assume compromise if any of these is true

- The `STH_SIGNING_KEY` secret was read, printed, or copied out of GitHub Actions.
- A workflow change, dependency, or third-party Action gained access to it.
- Someone with repository admin left, or an admin account was compromised.
- A tree head verifies against the key but nobody published it (an equivocation
  alarm from a monitor or the in-app check).

You do **not** need proof. Rotating costs a ceremony and a publish; not rotating
when you should have costs the log's meaning.

## Recovery

**1. Mint a new signer.** On any machine — this one is online by design.

```
cargo build -q -p verifiable-log-builder --bin builder
./target/debug/builder keygen
```

Put the new seed in `STH_SIGNING_KEY` (GitHub Actions secret). Keep the public half.

**2. Sign a key set that retires the old signer.** On the machine holding the
**offline root**, never in CI.

```
./target/debug/builder key-set \
  --issued-at   <now-ms> \
  --not-after   <now-ms + 1 year> \
  --signer "<NEW_PUBLIC_KEY>:pollis-verifiable-log:sth:v2,pollis-verifiable-log:sth:v2:account-keys,pollis-verifiable-log:sth:v2:binaries" \
  --out key-set.json
```

**Omit the compromised key entirely.** Do not give it a short `not_after` — an
attacker who can delay a client's fetch keeps it alive for exactly that long.
Omission takes effect the moment a client sees the new statement.

**3. Publish.** Commit `key-set.json` and run `transparency-publish.yml`. The publish
verifies the statement against the pinned root first, so a mistake here fails the
job rather than reaching clients.

**4. Re-sign the trees** with the new key. The next scheduled run does this; dispatch
it if you do not want to wait.

**No client update is required for a signer the key set added.** Clients fetch the
new statement, verify it against the root they already pin, and stop accepting the
retired signer.

**5. If the compromised key is compiled in, ship a release too.** That is true of
today's signer. Remove it from `PINNED_LOG_PUBLIC_KEYS` in
`pollis-core/src/commands/transparency.rs` and from `PINNED_LOG_PUBLIC_KEYS_HEX` in
`verifiable-log-serve/src/pinned.rs` (`scripts/check-pinned-log-key.py` lists every
copy), or give it a `not_after`. The key set cannot revoke a compiled pin. Until the
release reaches the fleet, a client still trusts heads that key signs.

## What an attacker can still do

Be honest about the bound. Holding the leaked signer key, before clients see the new
statement, an attacker can sign a tree head that verifies. What they cannot do is:

- **authorise themselves** — the key set is signed by a root they do not hold;
- **outlast the retirement** of a signer the key set added: omission is not a timer
  they can wait out. (A compiled-in signer is retired by the step-5 release, so the
  attacker keeps it until that release lands);
- **suppress the fix** — the recovery path does not run through the tree they can sign.

The residual exposure is the window between the leak and clients fetching the new key
set, bounded by the statement's own `not_after`. Shorter statements shrink the
window. A client that only sees an expired statement trusts nothing it names. It
falls back to its compiled pins and reports an alarm, so the set is never silently
believed. A year is the current choice.

## If the ROOT is compromised

This is the bad one, and it is why the root lives offline and signs rarely.

There is no in-band recovery: clients pin the root, so replacing it **does** require a
client release, and that release's provenance rests on the binaries tree. The
sequence is: mint a new root, ship a client pinning both (the outgoing one with the
end of its overlap window), wait out the overlap, then publish a statement signed by
the new root alone.

Which is to say: root compromise puts you back where signer compromise used to be.
That asymmetry is the argument for keeping the root offline, on a machine that never
holds a CI token, and for it signing nothing but key sets.

## A different key: the OTA code-signing key (#1250)

`OTA_CODE_SIGNING_KEY` is not a log key, but it is the key whose leak matters most
on mobile: every OTA-capable phone runs whatever JS it signs, without a store review.
Assume compromise on the same triggers as above (read out of the `ota-signing`
environment, a workflow or Action that could reach it, an admin change, or an
update in `ota/current/` of the release bucket — or a phone — that no
`mobile-ota-release.yml` run produced).

1. **Stop serving.** Publish `rollback-to-embedded` for every platform and runtime
   version (`gh workflow run mobile-ota-release.yml --ref main -f action=rollback-to-embedded
   -f platform=all -f runtime_version=all`). Phones go back to the store-reviewed
   bundle. This uses the leaked key, which is fine: the directive is the one thing
   you want every phone to accept.
2. **Find what was signed.** Every legitimate update and directive is a
   `mobile-ota-*` tag in the binaries tree (`pollis-verify release`), logged before
   it went live. Anything served that is not there was signed outside the pipeline.
3. **Rotate.** Delete the environment secret, run
   `mobile/scripts/generate-ota-signing-key.sh <keyid> <next version>` and add the
   key to `mobile/store/ota-signing-keys.json` as `mobile/CLAUDE.md` → "OTA updates"
   → "Keys" describes (#2306). The certificate is part of the native fingerprint,
   so the next store build has a new runtime version and trusts only the new key.
   Unlike a planned rollover, delete the leaked key's secret at once: the pipeline
   then refuses to sign anything more for the builds that embed it.
4. **The hard part, stated plainly:** builds already in the field pin the leaked
   certificate and cannot be told to stop trusting it — expo-updates has no
   revocation. Until those builds age out, whoever holds the leaked key can sign
   an update they would accept; only the update server — the DS Worker's
   `/updates/` routes and the release bucket's `ota/` prefix behind them, which they
   would also need to control (or a network position against TLS) — stands between
   them. Ship the
   rotated store build quickly and treat old builds as untrusted for OTA.

## Related

- `docs/sth-signing-key-custody.md` — §4 custody decision, §6 anchor split.
- `verifiable-log/src/keyset.rs` — the format and its verification rules.
- `pollis-core/src/commands/transparency.rs` — `PINNED_LOG_ROOT_KEYS`, `signers_from_key_set`.
