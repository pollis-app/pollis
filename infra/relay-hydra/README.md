# The hydra — automated AWS relay-pool orchestrator (#616)

> ## ⛔ THE POOL IS SWITCHED OFF
>
> `hydra_enabled` defaults to **`false`** (`variables.tf`). No relay node is
> running, no ASG exists to launch one, and there is no reconciler Lambda or
> EventBridge schedule. Everything below describes how the pool works **when it is
> on** — read it as the manual for a machine that is currently unplugged, not as a
> description of something serving traffic right now.
>
> **What is still standing:** the signed-directory hosting (S3 + CloudFront + the
> ACM cert for `relays.pollis.com`), the SSM parameters, and the Budgets alert.
> All of it is ~$0 and deliberately kept so switching back on is one apply rather
> than a repeat of the ACM/CAA/DNS stand-up. `https://relays.pollis.com/directory.json`
> still returns the last directory the reconciler signed; it is **expired**, and
> every client rejects an expired directory.
>
> **Switching it back on** — one line, then one apply:
>
> ```bash
> # infra/relay-hydra/variables.tf → variable "hydra_enabled" → default = true
> AWS_PROFILE=pollis terraform apply
> ```
>
> The pool comes back at the `desired-state` parameter's existing value (`{"total":2}`)
> — the SSM parameters were never deleted. Then re-verify:
> `node scripts/verify-directory.mjs "$(terraform output -raw POLLIS_OVERLAY_DIRECTORY_URL)" "<POLLIS_OVERLAY_DIRECTORY_KEY>"`.
> To flip it off again from a temporarily-on state without editing the file:
> `terraform apply -var hydra_enabled=false`.
>
> **Turning it off does not break messaging.** The overlay is opt-in and off by
> default in every shipped build (no release workflow sets `POLLIS_OVERLAY`), and
> with no usable directory an `Off` or `Prefer` client dials the DS directly. Only
> a client the user explicitly put in **Strict** mode degrades — which is exactly
> Strict's documented contract ("pauses sending rather than revealing the client
> IP"). See "Switching off, and what it costs clients" below.

IaC + reconciler + signed directory for the Pollis closed-overlay relay pool.
This is the **AWS-hosting half**; the relay binary, its image, the client, and the
client's directory-fetch are the monorepo/#455 workstream. The only coupling is
the **§3 signed-directory contract** (`lib/directory-verify.mjs`), proven byte-
exact by `test/directory-contract.test.mjs` — plus its #813 sibling, the signed
**revocation list** (`lib/revocation-verify.mjs`, `test/revocation-contract.test.mjs`).

```
Terraform ──> per-region VPC + locked SG + mixed-instances ASG (t4g.nano, Spot), one per
              ALLOWED region, all standing by at desired capacity 0
          ──> S3 (private) + CloudFront (OAC)  ── serves the signed directory (~1h TTL)
                                                + the signed revocation list (~5m TTL)
          ──> reconciler Lambda (EventBridge every 2 min) ── draws random placement, scales the
                                                              ASGs, health-checks /version,
                                                              enforces revocations, signs +
                                                              publishes both artifacts
          ──> Budgets $20 alert + CloudWatch alarms
SSM (free) ── signing private key · pool QUIC identity (SecureString) · desired-state · placement
              · intended-image · revocations
```

There is **no load balancer**: clients fetch the signed directory and do their own
health/failover. Each relay is just a node with a public UDP port.

**Placement is random and rotates.** Desired-state is a pool-wide *count*, not a
per-region map: every `rotation_interval_hours` (default 24) the reconciler draws
each node's region uniformly at random from the allowed set, persists the draw to
SSM, and converges the ASGs to it. Draws sample **with replacement**, so two nodes
landing in the same region is expected, not a bug. Nothing in the client needs to
change when a node moves — the whole pool shares one pinned QUIC identity, so the
client pins the cert, never the address.

## What you hand back to the client build (§6 outputs)

| Output | Where it comes from |
| --- | --- |
| `POLLIS_OVERLAY_DIRECTORY_URL` | `terraform output POLLIS_OVERLAY_DIRECTORY_URL` (default `https://relays.pollis.com/directory.json`) |
| `POLLIS_OVERLAY_REVOCATION_URL` | `terraform output POLLIS_OVERLAY_REVOCATION_URL` (default `https://relays.pollis.com/revocations.json`) — #813; the client may also derive it from the directory's `revocation.path` |
| `POLLIS_OVERLAY_DIRECTORY_KEY` | printed by `scripts/mint-signing-key.sh` (base64 of the 32-byte Ed25519 public key) — signs **both** artifacts, so there is no third constant |
| `POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY` | #2308, optional: printed by `scripts/mint-mldsa-signing-key.sh` (base64 of the raw 1312-byte ML-DSA-44 public key). Also the terraform var `relay_directory_mldsa_key_b64`. Its private half (SSM `<prefix>/signing-key-mldsa44`) makes the reconciler add an ML-DSA-44 signature to both artifacts; builds and relays given the public half require it. Order: mint → reconciler publishes dual-signed artifacts (verify with `scripts/verify-directory.mjs <url> <ed25519> <ml-dsa>`) → set the terraform var and the GitHub secret + variable → next client release. |

---

## Prerequisites

1. **AWS auth.** `aws login` (interactive), then `aws sts get-caller-identity` must
   succeed. The account needs VPC/EC2/ASG/IAM/SSM/S3/CloudFront/Lambda/EventBridge/
   Budgets/CloudWatch.

   > **Terraform can't see an `aws login` session.** That flow stores short-lived
   > creds under `~/.aws/login/`, which the AWS CLI resolves but the Go SDK the AWS
   > provider uses does not — `terraform plan` fails with "No valid credential
   > sources found". Export them into the environment first, in the same shell:
   >
   > ```bash
   > eval "$(aws configure export-credentials --format env)"
   > ```
   >
   > These expire (check `AWS_CREDENTIAL_EXPIRATION`, typically a few hours). Re-run
   > `aws login` + the `eval` when they do. Don't start a long apply — the CloudFront
   > distribution alone takes several minutes — with only minutes left on the clock.
2. **The relay image is published and pullable by the nodes.** Run
   `.github/workflows/relay-image.yml` (needs org `packages: write`) and make
   `ghcr.io/pollis-app/pollis-relay` **public** (or add a pull secret to the
   user-data). This is a prerequisite, not part of the Terraform.

   > **Nodes launch an IMMUTABLE, recorded build — never `:latest` (#703).** The
   > nodes' user-data reads the `intended-image` SSM param (a digest pin) and runs
   > exactly that; a rolling push to a mutable tag never updates a running node
   > (Docker caches by content hash, `--restart=always` never re-pulls), which is
   > what used to split-brain the pool across two relay generations. The image
   > workflow records the digest into that param on every roll (pull-based
   > convergence — see "Roll the relay image" below); seed it once for a fresh pool.
3. **Terraform ≥ 1.10** (the R2 backend uses `use_lockfile`) and Node ≥ 20 (for the
   scripts/test).

   > **State is REMOTE, in Cloudflare R2** — `versions.tf` pins the `s3` backend at
   > the bucket `pollis-tfstate`, key `relay-hydra/terraform.tfstate`, on the
   > dedicated `r2-tfstate` AWS profile. It is **not** a local file any more, so any
   > checkout that can read that profile sees the same state and `terraform destroy`
   > from a fresh clone works. Two consequences worth holding on to: the AWS provider
   > and the backend use **different profiles** (`AWS_PROFILE=pollis` for the
   > provider, `r2-tfstate` for the state — exporting `AWS_ACCESS_KEY_ID` breaks
   > this by feeding one set of keys to both), and R2 has **no object versioning**,
   > so a bad state write has no bucket-level rollback — `scripts/snapshot-state.sh`
   > is the recovery path.
4. **Allowlist hostnames** — the defaults in `variables.tf` were pulled from
   `.env.production`; re-verify against the current file before apply.

## First-run sequence

```bash
cd infra/relay-hydra

# 1. Mint the directory signing key FIRST (§9). Prints POLLIS_OVERLAY_DIRECTORY_KEY —
#    hand it to the client build so it proceeds in parallel. Stores the private
#    key in SSM. Safe to run before apply.
scripts/mint-signing-key.sh us-west-2

# 2. Mint the ONE shared pool QUIC identity → SSM (key + cert). Prints cert_b64.
scripts/mint-relay-identity.sh us-west-2

# 3. CAA PRE-FLIGHT — do this BEFORE minting the cert (see the warning below).
dig +short CAA relays.pollis.com; dig +short CAA pollis.com
#    → if any CAA records exist and none names an Amazon CA, add one scoped to the
#      subdomain first:  relays.pollis.com  CAA  0 issue "amazon.com"

# 4. Custom domain: create the ACM cert first so you can add its DNS validation
#    record, then a full apply once the cert is issued.
cp terraform.tfvars.example terraform.tfvars    # edit as needed
terraform init
terraform apply -target=module.directory.aws_acm_certificate.directory
#    → add the CNAME from `terraform output acm_validation_records` at pollis.com's
#      DNS host (Cloudflare). Wait until ACM shows "Issued" (minutes).

# 5. Full apply.
terraform apply
#    → add a CNAME:  relays.pollis.com  →  <terraform output directory_cname_target>

# 6. Prove the contract end to end against the live URL.
node scripts/verify-directory.mjs "$(terraform output -raw POLLIS_OVERLAY_DIRECTORY_URL)" "<POLLIS_OVERLAY_DIRECTORY_KEY>"
```

> Using the raw CloudFront domain instead? Set `directory_domain = ""`, skip steps
> 3–4 (the CAA check, the `-target`, and the CNAMEs) and just `terraform apply`.

> ### ⚠️ CAA will fail the cert if you skip step 3
> ACM issues from Amazon Trust Services. If the domain publishes **any** CAA
> records, at least one must name an Amazon CA (`amazon.com` is the documented
> minimum; `amazontrust.com` / `awstrust.com` / `amazonaws.com` also count) or
> issuance is forbidden. `pollis.com` carries a CAA allowlist (Comodo, DigiCert,
> Let's Encrypt, Google, Sectigo, SSL.com) that **excludes Amazon**, so the first
> attempt here failed with `FailureReason: CAA_ERROR` — with a perfectly correct
> validation CNAME in place, which makes it look like a DNS problem when it isn't.
>
> A `FAILED` ACM certificate **cannot be retried** — fix the CAA record, then
> replace the cert:
> ```bash
> terraform apply -replace='module.directory.aws_acm_certificate.directory[0]' \
>                 -target=module.directory.aws_acm_certificate.directory
> ```
> ACM reuses the same validation token per domain+account, so the existing
> validation CNAME stays valid across the replacement — don't re-add it. The CAA
> record is scoped to `relays.pollis.com` on purpose: it lets Amazon issue for that
> one name without loosening the apex policy for the rest of pollis.com.

---

## Runbook

### Scale the pool (set desired-state)
Desired-state is a **pool-wide count**; the reconciler picks the regions. It reads
the param from SSM and converges within one cycle (~2 min). Terraform seeds it once,
then leaves it alone.
```bash
aws ssm put-parameter --region us-west-2 --overwrite \
  --name /pollis/relay-hydra/desired-state --type String \
  --value '{"total": 3}'
# force an immediate reconcile instead of waiting for the schedule:
aws lambda invoke --function-name "$(terraform output -raw reconciler_function_name)" /dev/stdout
```
Counts are clamped to `[node_floor, node_max]`. To raise the ceiling, bump
`node_max` in tfvars and re-apply (mind the $20 cap — see cost below).

> The pre-multi-region per-region shape (`{"us-west-2": 3}`) is still accepted and
> summed into a pool total, so the live param did not need editing during the
> upgrade. Write the `{"total": N}` shape for anything new.

### See / force the random placement
```bash
# where the current draw put the pool, and when it was drawn:
aws ssm get-parameter --region us-west-2 \
  --name "$(terraform output -raw placement_param)" --query Parameter.Value --output text
# → {"drawn_at":1753574400,"placement":{"us-east-2":2,"us-west-1":1}}
```
The reconciler re-draws when the interval has elapsed, when the pool size changed,
or **immediately** when a region leaves the allowed set (a tightened denylist moves
nodes now, not at the next scheduled rotation). To force a rotation early, zero the
`drawn_at` and invoke:
```bash
aws ssm put-parameter --region us-west-2 --overwrite --type String \
  --name "$(terraform output -raw placement_param)" --value '{"drawn_at":0,"placement":{}}'
aws lambda invoke --function-name "$(terraform output -raw reconciler_function_name)" /dev/stdout
```
A rotation **hands over rather than cuts over**: regions that won slots scale up
first, and a region that lost one is drained only on a later reconcile, once
enough incoming nodes answer `/version`. Expect the pool to run *over* its target
for a few minutes during a rotation, not under it. This matters because with a
small pool across four regions a draw sharing no region with the current placement
is routine (~1 in 10 at three nodes), and zeroing the losers in the same pass would
cold-start the entire pool — several minutes with nothing serving, on a 24-hour
timer. Deferring is safe because every reconcile is idempotent; if the incoming
nodes never come up, the old ones simply keep serving.

> **A deferral that can never clear is a money leak, not a wait.** Scale-UP is
> unconditional and scale-DOWN is guarded, so a guard that never passes makes the
> pool grow by a region per rotation and never give one back. That is exactly what
> happened up to 2026-09-01: `mayDrain` treated any region whose desired capacity
> was being *reduced* as a region that was *leaving*, so a region going 2 → 1 had
> the node it was about to keep subtracted from the retained count. With a 2-node
> pool at `node_floor` 2 the check then had no reachable pass state, and the log
> read `deferring scale-down of us-east-1, us-east-2, us-west-1: 1 healthy node(s)
> outside them, need 2` every two minutes for days — five running nodes against a
> drawn placement of two. Fixed: each draining region now contributes
> `min(healthy there, its post-drain target)`, so a partial reduction counts the
> nodes that survive it and only a region going to 0 contributes nothing
> (`test/placement.test.mjs`, "a PARTIAL drain is not a departure"). **If you ever
> see the same deferral line repeat across more than a few cycles, compare the sum
> of ASG desired capacities against the drawn placement — they should be equal.**

The placement parameter is validated on read, so a hand-edited draw with negative
or non-integer counts is re-drawn over rather than trusted — untrusted, it would
make every `UpdateAutoScalingGroup` call throw with no way back out.

### Add / remove a region
1. Confirm the region's US state is acceptable under `state_denylist` (currently
   empty — see Jurisdiction below) and present in `region_state_map` (variables.tf).
2. Add an **aliased provider** for the region in `providers.tf`, and a matching
   `module "relay_region_<r>"` block passing that provider (the module is fully
   region-parameterized — that's the only code edit). Terraform cannot synthesize a
   provider per `for_each` element, which is why these are static blocks.
3. Apply. The new region's ASG stands by at capacity 0 and starts receiving nodes at
   the next draw. To **remove** one, add its state to `state_denylist` and apply: the
   next reconcile re-draws immediately and drains it.

`jurisdiction.tf` **fails the plan** if a candidate region maps to a denied or
unmapped state, or if it lacks provider/module wiring — the allowed set and the set
the reconciler can actually drive are kept identical by construction.

### Revoke a relay NOW (#813)

Use this when a node is seized, believed compromised, or must stop being trusted
for any reason that will not wait for the directory's ~1 hour TTL.

```bash
PARAM="$(terraform output -raw revocations_param)"

# 1. REVOKE. `ip` is sugar for "<ip>:<relay_port>"; `addr` and `cert_sha256_b64`
#    (base64 of SHA-256 over the node's DER leaf) are the other selectors.
aws ssm put-parameter --region us-west-2 --name "$PARAM" --type String --overwrite \
  --value '{"revoked":[{"ip":"203.0.113.7","reason":"seized 2026-08-11"}]}'

# 2. Converge now instead of waiting up to 2 min for the schedule.
aws lambda invoke --function-name "$(terraform output -raw reconciler_function_name)" /dev/stdout
#    Its JSON return reports { revocation: { seq, count, nodesDestroyed } }.

# 3. VERIFY end to end — this runs the client's exact fail-closed path.
node scripts/verify-directory.mjs "$(terraform output -raw POLLIS_OVERLAY_DIRECTORY_URL)" "<POLLIS_OVERLAY_DIRECTORY_KEY>"

# 4. UN-revoke by writing an EMPTY array. Never delete the parameter (below).
aws ssm put-parameter --region us-west-2 --name "$PARAM" --type String --overwrite \
  --value '{"revoked":[]}'
```

**What actually happens, and how fast.**

1. The revoked node leaves `relays[]` on the next reconcile (≤2 min) and is
   marked Unhealthy, so its ASG terminates and replaces it — on a fresh instance
   with a fresh IP.
2. The reconciler signs `revocations.json` naming it, with a **5-minute** TTL,
   re-signed every cycle. Up-to-date clients and relays must hold an unexpired
   list to use *any* relay, so the revoked node stops being usable within that
   window regardless of what directory a client is holding.
3. While anything is revoked the **directory TTL drops to 5 minutes too**. That
   is the only lever that reaches clients built before #813, which know nothing
   about the revocation list; it bounds their exposure to minutes instead of an
   hour.

**The sequence number is the SSM parameter's `Version`.** Parameter Store bumps it
server-side on every write, so the monotonic counter clients use for rollback
protection is free and cannot be mis-set. The published directory carries
`revocation: { seq, path, count }`, which binds revocation freshness to directory
freshness — an on-path attacker cannot pair a fresh directory with a
stale-but-unexpired revocation list.

> ### ⚠️ NEVER `aws ssm delete-parameter` on the revocations param
> Recreating it resets `Version` to 1. Every client that has already seen a higher
> sequence rejects that as a rollback, and — being fail-closed — stops using the
> overlay entirely until the counter climbs back past its high-water mark. To
> clear a revocation write `{"revoked":[]}`; to clear the whole feature, unset
> `REVOCATIONS_PARAM` (see `revocations_param` in `modules/reconciler`).

**Revoking the shared pool identity is a different, slower operation.** Every
hydra node currently presents the *same* pinned QUIC leaf, so a
`cert_sha256_b64` revocation naming it would take the entire pool down at once —
which is why `addr`/`ip` is the fast path here. If the pool's identity *key* is
believed stolen, address revocation is not enough (the thief can present that leaf
from anywhere): rotate the pool QUIC identity and ship a client rebuild, per the
section below. The cert selector exists for the per-node and peer-hosted
identities of design §7/#813-D1, where the leaf really is the relay's name.

### Peer-hosted relays in the directory (#813 wave 3)

Consenting user devices can carry traffic as **middle** hops. A peer never listens
for inbound connections — it opens an outbound link to a first-party relay, which
parks it — so nothing about a peer is discoverable by scanning, and it can only
reach clients through the artifact they already pin a key for: this directory.

Each reconcile asks every node it is about to advertise for its parked peers
(`GET /peers` on the health port, alongside `/version`), aggregates them pool-wide
and publishes them as an **additive, optional** `peers` array:

```json
"peers": [ { "cert_b64": "<peer relay leaf DER>", "parked_at": ["18.227.73.93:9444"] } ]
```

`version` stays **1** and relay entries are untouched, so already-shipped clients
are unaffected (`test/directory-contract.test.mjs` pins that). The key is omitted
entirely when nothing is parked, so a pool with no volunteers publishes exactly the
bytes it published before this shipped.

- **No flag, no rollout ordering.** A relay build that predates peer parking answers
  404 and contributes no peers; a timeout or an unreadable body does the same.
  Every failure yields *fewer* peers — i.e. shorter paths, which is where the pool
  already was — so this can never fail a cycle.
- **Revoked peers are excluded here AND rejected client-side.** A peer has no
  address, so `cert_sha256_b64` is its only selector — the case that selector was
  added for. Revoke one exactly as you would a relay (above), with its leaf digest.
- **What is disclosed:** the peer's own relay leaf and the relays holding its link.
  No id, no region, no address, nothing about the clients any relay is serving.
- **Watch `PeerRelays`** in the `PollisRelayHydra` namespace. A drop to zero while
  volunteers are known to be consenting means parking is broken, which is otherwise
  invisible: paths just get shorter.
- `node scripts/verify-directory.mjs <url> <key>` prints the usable peer set,
  running the client's own admission rule over it.

### Rotate the directory signing key
Coordinated with a client rebuild (the client pins the public key).
```bash
scripts/mint-signing-key.sh us-west-2      # overwrites the SSM private key, prints the new public key
# → ship a client build with the new POLLIS_OVERLAY_DIRECTORY_KEY, then let the
#   reconciler re-sign. Old directories fail closed once they expire (≤1h).
```

### Rotate the pool QUIC identity
Also a coordinated client rebuild (the client pins the leaf cert).
```bash
scripts/mint-relay-identity.sh us-west-2   # overwrites the SSM identity key + cert
# → roll the nodes so they refetch (terminate them; the ASG relaunches), and ship
#   a client build with the new pinned cert. The reconciler puts the new cert_b64
#   in the next directory automatically.
```

### Roll the relay image (and heal a split-brain pool) — #703

**How a roll reaches the fleet.** Nodes do NOT run `:latest`; a mutable tag never
updates a running node (Docker caches by content hash, `--restart=always` never
re-pulls), so a rolling push used to leave the pool split across two relay
generations — and because the relay bumps its ALPN with `PROTOCOL_VERSION`, clients
that reached a wrong-generation node simply failed QUIC ALPN negotiation. Instead:

1. Each node's `GET /version` reports BOTH its **build** identity (`sha`) and its
   **protocol** identity (`protocol` = the ALPN, e.g. `pollis-relay/3`).
2. The reconciler uses **protocol identity for signed-directory membership** and
   **build identity for cycling**:
   - a healthy node whose `protocol` ≠ `expected_relay_protocol` is **excluded from
     the directory immediately** (instant, free, reversible — clients never learn
     its address, so the split-brain symptom is gone at once);
   - a node whose `sha` ≠ the recorded intended build is **cycled** — marked
     Unhealthy so the ASG relaunches it, at most `max_cycle_per_run` per reconcile
     and never below the pool floor. **Unreachable ≠ stale**: a node is only cycled
     on a POSITIVE build mismatch, never on a missing/garbled `/version`.
3. The intended build is recorded in the `intended-image` SSM param
   (`{"image": "<digest pin>", "sha": "<git sha>"}`). The nodes' user-data reads
   `.image` at boot and launches exactly that; the reconciler reads `.sha`. The
   image workflow (`relay-image.yml`) writes this param after it publishes, so an
   image roll converges the fleet with **no `terraform apply`**.

**Convergence is pull-based; CI holds no standing AWS credentials.** `relay-image.yml`
records the intended build with a single `ssm:PutParameter`, authenticated by a
short-lived GitHub OIDC token assuming the role in `ci-oidc.tf`. The reconciler does
the actual cycling on its 2-minute schedule. **Half-roll safety:** if the GHCR push
succeeds but the record step fails/ skips, the param keeps its previous value, so the
whole fleet stays on the previously-recorded build — nothing is cycled, the directory
is unchanged, and the roll is simply incomplete until the step is re-run or the param
is set by hand. The param flips atomically old→new; there is no state where some
nodes are told to move and others are not.

#### One-time owner setup (enables auto-convergence)

These are console/CLI steps the IaC cannot do for you. Do them once.

```bash
cd infra/relay-hydra
eval "$(aws configure export-credentials --format env)"   # see Prerequisites

# 1. Enable the CI OIDC role. Set the repo + (if the account has NO GitHub OIDC
#    provider yet) create one. Then apply.
cat >> terraform.tfvars <<'EOF'
github_repositories         = ["pollis-app/pollis"]
manage_github_oidc_provider = false   # true ONLY if the account has no GitHub OIDC provider yet
EOF
terraform apply

# 2. Hand the role ARN to CI as a repository VARIABLE (NOT a secret — it is not
#    sensitive, and it must never be committed). Region only if not us-west-2.
gh variable set RELAY_IMAGE_OIDC_ROLE_ARN --body "$(terraform output -raw relay_image_oidc_role_arn)"
gh variable set RELAY_HYDRA_REGION        --body "us-west-2"
```

Until `RELAY_IMAGE_OIDC_ROLE_ARN` is set, `relay-image.yml` still publishes the
image but SKIPS the record step (it says so in the run) — complete the roll by hand
with step 2 of the heal runbook below.

#### Heal the currently-stale pool (one-time), then verify auto-roll

Run this once to converge the existing pool off `:latest` and onto a recorded,
immutable build. **The reconciler cycles stale nodes on its own** once it can read
the intended build — you do NOT hand-terminate instances unless you want it faster.

```bash
cd infra/relay-hydra
eval "$(aws configure export-credentials --format env)"

# 1. APPLY this change. It adds the intended-image param (seeded empty), the
#    /version-consuming reconciler, and the node IAM/user-data that read the param.
#    desired_capacity stays under ignore_changes, so the running pool is untouched.
terraform apply

# 2. RECORD the build you want the fleet on. Pin a DIGEST (strongest) from the
#    published multi-arch image; the git sha is what the reconciler compares to
#    /version. (CI does this automatically on future rolls once OIDC is set up.)
PARAM="$(terraform output -raw intended_image_param)"
SHA=<the git sha relay-image.yml built>
DIGEST="$(docker buildx imagetools inspect ghcr.io/pollis-app/pollis-relay:$SHA --format '{{.Manifest.Digest}}')"
aws ssm put-parameter --region us-west-2 --name "$PARAM" --type String --overwrite \
  --value "$(printf '{"image":"ghcr.io/pollis-app/pollis-relay@%s","sha":"%s"}' "$DIGEST" "$SHA")"

# 3. WATCH the reconciler converge (or force a cycle now):
aws lambda invoke --function-name "$(terraform output -raw reconciler_function_name)" /dev/stdout
#    Its JSON return reports { intendedSha, staleBuild, cycled, excludedFromDirectory }.
#    Repeat/wait: it cycles at most max_cycle_per_run (default 1) node per ~2-min
#    cycle, always keeping the rest serving. New nodes boot on the recorded digest.
#    CloudWatch (namespace PollisRelayHydra): StaleBuildNodes should trend to 0.

# 4. (Optional, faster) Hand-terminate the known-stale instances so the ASG
#    relaunches them immediately on the recorded build. Safe to skip — the
#    reconciler gets there on its own within a few cycles.

# 5. VERIFY: every node reports the intended sha + expected protocol, and the
#    directory advertises only current-generation nodes.
for ip in $(<node ips>); do curl -s "http://$ip:9445/version"; echo; done
#    → {"service":"pollis-relay","sha":"<intended>","protocol":"pollis-relay/3","protocol_version":3}
node scripts/verify-directory.mjs "$(terraform output -raw POLLIS_OVERLAY_DIRECTORY_URL)" "<POLLIS_OVERLAY_DIRECTORY_KEY>"
```

> **Protocol bumps are still coordinated (not an image roll).** A wire-breaking
> bump ships the relay pool, the DS and the client in one cycle (see
> `docs/deployments.md`). Publish the new-protocol image so the fleet converges to
> it FIRST (build cycling), then set `expected_relay_protocol` to the new ALPN and
> `terraform apply`. Setting it before any new-protocol node exists would exclude
> every current node from the directory at once — the reconciler then refuses to
> publish an empty directory and lets the last good one expire (the overlay is off
> by default and fails closed, so this is safe, but avoid it).

### Stand up a throwaway TEST env (`env=test`)

Exercise the REAL infra end to end — a dev-enrolled client through real AWS
Graviton relays to your dev services — without touching prod and without a prod
login. `env` namespaces every named resource (S3 bucket, SSM params, Lambda, ASG,
IAM roles, SG, alarms, budget), so a second isolated pool coexists in the SAME
account+region. `env=prod` (the default) reproduces the original names exactly, so
prod is never affected. Cost is a few cents for a short session (see Cost below).

```bash
# From a SEPARATE working dir so the test state never touches prod state.
cd infra/relay-hydra          # (a fresh checkout / worktree — its own terraform.tfstate)

# Mint TEST signing key + identity into the test SSM prefix (note the param names):
scripts/mint-signing-key.sh   us-west-2 /pollis/relay-hydra-test/signing-key
scripts/mint-relay-identity.sh us-west-2   # writes /pollis/relay-hydra-test/* if you pass the test names

# Point the pool at your DEV hosts and keep it to one node.
cat > test.tfvars <<'EOF'
env                   = "test"
directory_domain      = ""          # raw *.cloudfront.net — skips ACM/DNS/CAA
relay_allowlist       = "*.turso.io,*.pollis.com,*.cloudflarestorage.com"
pool_node_count       = 1
node_floor            = 1
node_max              = 1
# Pin a test pool to one region so you know where to look; prod draws at random.
state_denylist        = ["Virginia", "Ohio", "California"]
alarm_email_addresses = []
EOF
terraform init
terraform apply -var-file=test.tfvars

# Hand the two outputs to a DEV client build (raw CloudFront URL, no DNS):
terraform output -raw POLLIS_OVERLAY_DIRECTORY_URL   # https://<id>.cloudfront.net/directory.json
# POLLIS_OVERLAY_DIRECTORY_KEY = the public key printed by mint-signing-key.sh above

# ...run the client (DEV_EMAIL auto-login) in Strict mode against those, then:
terraform destroy -var-file=test.tfvars
aws ssm delete-parameters --region us-west-2 --names \
  /pollis/relay-hydra-test/signing-key /pollis/relay-hydra-test/identity-key \
  /pollis/relay-hydra-test/identity-cert /pollis/relay-hydra-test/desired-state
```

### Switching off, and what it costs clients

`hydra_enabled = false` (the current default) is the switch. It is one variable
because everything that can launch or bill hangs off it: with `local.active_regions`
empty there is **no ASG in any region**, and with `module.reconciler` gone there is
**no Lambda and no EventBridge schedule** to draw a placement, raise a desired
capacity, or health-check anything. An apply with the switch off is the teardown.

What it deliberately does **not** touch, and why:

| Kept | Why |
| --- | --- |
| S3 + CloudFront + the ACM cert (`module.directory`) | ~$0 idle, and destroying it means redoing the ACM/CAA/DNS sequence — the worst part of a stand-up (see the CAA warning above). The last directory just expires. |
| Every SSM parameter | `desired-state` is what the pool comes back at. **`revocations` must never be deleted** — its SSM `Version` is the published sequence number, and recreating it resets that to 1, which every client that has seen a higher sequence rejects as a rollback. |
| The Budgets alert | The account keeps its cost guardrail while the pool is off. |
| `relay-image.yml` | It only builds and publishes an image; it launches nothing. Its `record-intended-image` step is gated on the CI OIDC role, which the switch also removes, so it skips — the same state it is in today with the repo variable unset. |

**Client impact: none, unless a user chose Strict.** The overlay is opt-in and off
by default at three independent layers — `config.rs` parses an unknown/absent
`POLLIS_OVERLAY` to `Off`, no release workflow sets it at all, and the synced
preference normalizes anything unrecognized to `"off"`. With the mode `Off` the
client never even fetches the directory. In `Prefer`, a missing/expired/empty
directory collapses the relay pool and every request falls back to a **direct**
dial — latency only, no failure. In `Strict` it surfaces a degraded error rather
than silently going direct, which is Strict's whole point; a user in Strict must
move to Prefer or Off while the pool is down. Nothing else depends on the overlay:
every DS/R2/transparency call takes an `Option` overlay handle and a `None` yields
a plain proxy-less client, and the directory fetch itself is always direct.

### Tear it all down

The `hydra_enabled = false` apply IS the teardown for the compute half. To remove
the pool entirely — directory hosting and secrets included — destroy the stack:

```bash
cd infra/relay-hydra
export AWS_PROFILE=pollis          # provider creds; the R2 backend uses its own [r2-tfstate] profile

# 1. Switch the pool off. This terminates every node and removes the ASGs,
#    launch templates, VPCs, the reconciler Lambda, its EventBridge schedule and
#    its alarms. Takes a few minutes — Terraform waits for the instances to go.
#    (Already the default; -var is only needed if you flipped it back on.)
terraform apply -var hydra_enabled=false

# 2. VERIFY nothing is left running, ACROSS EVERY REGION. Terraform only knows
#    what is in its state, so prove it against EC2 itself. A blank ASG column on
#    any row = an instance no ASG owns, i.e. an orphan Terraform will never touch.
for r in $(aws ec2 describe-regions --all-regions --query 'Regions[].RegionName' --output text); do
  aws ec2 describe-instances --region "$r" \
    --filters Name=tag:app,Values=pollis-relay \
              Name=instance-state-name,Values=pending,running,stopping,stopped \
    --query "Reservations[].Instances[].[\`$r\`,InstanceId,State.Name,Tags[?Key=='aws:autoscaling:groupName']|[0].Value]" \
    --output text
done
#    → no output at all is the pass condition. The Name tag is a second net:
#      swap the filter for Name=tag:Name,Values='pollis-relay-*' and re-run.

# 3. Same sweep for the ASGs themselves — an empty ASG bills nothing but proves
#    the apply did not silently skip a region.
for r in us-east-1 us-east-2 us-west-1 us-west-2; do
  aws autoscaling describe-auto-scaling-groups --region "$r" \
    --query 'AutoScalingGroups[].[AutoScalingGroupName,DesiredCapacity,length(Instances)]' --output text
done

# 4. Only if you are removing the pool FOR GOOD (this also destroys the ACM cert,
#    CloudFront distribution and S3 bucket — bringing it back then means redoing
#    the CAA/ACM/DNS dance):
terraform destroy                 # add -var-file=test.tfvars for a test env

# 5. The signing/identity SSM SecureStrings are NOT Terraform-managed (their
#    plaintext must never touch TF state) — delete them explicitly (swap the -test
#    prefix for a test env). NOTE the revocations param is NOT in this list: see
#    the warning above, deleting it resets its Version and every client that has
#    seen a higher sequence fails closed.
aws ssm delete-parameters --region us-west-2 --names \
  /pollis/relay-hydra/signing-key /pollis/relay-hydra/identity-key \
  /pollis/relay-hydra/identity-cert /pollis/relay-hydra/desired-state
```

> **Why the all-region sweep and not just `terraform state list`.** Every node in
> this design is launched by an ASG, and every ASG is a Terraform resource — so
> destroying the stack does terminate them. But the sweep costs one API call per
> region and is the only check that does not take Terraform's word for it: it
> catches a shard removed from the config while its instances still ran, a
> hand-launched node, a `-target`ed partial apply, and a second `env=` pool
> someone stood up in the same account from a different state file. Run it after
> the apply, not instead of it.
>
> Also worth one look: the CloudWatch **log group** `/aws/lambda/pollis-relay-hydra-reconciler`
> (14-day retention, pennies) is destroyed with the reconciler module — but only
> if the module is destroyed, not merely if the Lambda is removed by hand.

---

## Cost (§0 hard target: < $20/month)

Per-node, all-in (us-west-2 pricing; the other US regions are within a few cents):

| Item | On-demand node | Spot node |
| --- | --- | --- |
| `t4g.nano` compute (730 h) | ~$3.07 | ~$0.95 |
| Public IPv4 (the dominant cost) | ~$3.65 | ~$3.65 |
| 8 GiB gp3 EBS | ~$0.64 | ~$0.64 |
| **Per node** | **~$7.36** | **~$5.24** |

Default config = `pool_node_count = 3`, `node_floor = 2`, `node_max = 3`, and
`on_demand_base_per_region = 0` (all Spot):

- **Steady state (floor, 2 nodes): ~$10.5/mo.**
- **Full pool (3 nodes): ~$15.7/mo** — under the cap *whatever the draw does*.
- Lambda + S3 + CloudFront + SSM (standard tier, free) + EventBridge + a handful of
  CloudWatch alarms ($0.10 each): **< $1/mo**.

**Why all Spot now.** `on_demand_base_per_region` is per-REGION, so its cost scales
with how wide the random draw spreads: at `1`, a 3-node pool that lands in three
different regions is three on-demand nodes, **~$22/mo — over the §0 cap, breached by
a dice roll rather than by a decision**. The thing an on-demand base used to buy was
protection against single-region concentration, and random multi-region placement is
now itself that diversification: a Spot capacity event is scoped to one region, the
reconciler self-heals, and the client fails over across the directory. Set the
variable to `1` (and raise `monthly_budget_usd` with it) if you want the anchoring
back.

The public IPv4 address is the biggest line item per node, which is why the pool
is small and there is no NAT gateway (~$32/mo/region would blow the budget alone).
The **Budgets alert fires at 80% forecast ($16) and 100% actual ($20)**; `node_max`
and `on_demand_base_per_region` are the hard structural caps.

---

## Jurisdiction (§4)

The mechanism denies **by US state**, not by AWS region: a region is excluded iff
the state its AZs sit in appears in `state_denylist`. The map lives in
`region_state_map` and the denylist in `state_denylist` (variables.tf);
`jurisdiction.tf` enforces it at plan time, and the reconciler re-draws immediately
when a region drops out of the allowed set.

**The denylist is now empty — all four US regions are allowed.** It originally
denied Virginia (`us-east-1`), Ohio (`us-east-2`) and California (`us-west-1`) over
age-verification / device-level age-assurance laws, leaving Oregon as the only
candidate. That was placement **hygiene, not compliance**: those laws attach to
content services and to their users, never to server racks, so nothing was being
violated by hosting there. It was traded away deliberately — a pool that rotates
unpredictably across four regions is worth more than one pinned to a single state.
Re-denying is one line in `state_denylist`; the mechanism is unchanged.

## Testing

```bash
node --test                 # §3 directory contract (byte-exact + every reject case)
                            #   INCLUDING the backward-compatibility guarantees: an
                            #   already-shipped client still parses a directory that
                            #   carries the #813 revocation anchor
                            # + live relay revocation (#813): the producer's parameter
                            #   validation, the client's verify path, and every
                            #   fail-closed case — forged, tampered, expired, replayed,
                            #   cross-artifact confusion, unenforceable entry
                            #   (test/revocation-contract.test.mjs)
                            # + the random placement / rotation policy (seeded rng)
                            # + the stale-node detection predicate (#703): unreachable
                            #   != stale, bounded + floor-guarded cycling, protocol
                            #   membership (test/staleness.test.mjs)
terraform validate          # config validity
terraform fmt -recursive -check
```

## Security posture

- Relay nodes hold **no Turso/DS/R2 credentials** — they authenticate devices
  offline (see `docs/relay-operations.md` §2). The SG opens only the relay UDP port
  (world) and the health TCP port (CIDR-scoped); egress is open because the relay
  binary's `POLLIS_RELAY_ALLOWLIST` is the real egress boundary.
- Least-privilege IAM: nodes read only the two identity params; the reconciler
  reads only its params, scales only `app=pollis-relay` ASGs, and writes only the
  two signed objects (directory + revocation list). It can **read** the revocation
  parameter but never write it: an operator revokes, the reconciler only enforces,
  so a compromised reconciler cannot un-revoke a relay at the source.
- **Revocation is fail-closed everywhere.** A forged, unsigned, expired or
  replayed revocation list never grants access — it removes the evidence, and the
  answer to "I cannot evaluate revocation" is the same as the answer to "revoked".
  The reconciler will publish **nothing** for a cycle rather than sign a directory
  while the revocation state is unreadable.
- No SSH — shell access is SSM Session Manager only. IMDSv2 required.
- Signing/identity private material lives in SSM SecureStrings, never in TF state.
