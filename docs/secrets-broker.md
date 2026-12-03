# Authorized-secrets broker (#393)

## The problem

Two on-device operations need a **long-lived server secret**:

- Minting a **LiveKit** access token needs the LiveKit API secret.
- Reaching **Cloudflare R2** needs the R2 access key + secret.

Historically those secrets shipped **inside the client bundle**. That is the
whole problem: anyone who unpacks the desktop app (or the mobile binary) can
extract them and mint tokens / hit the bucket as they please. A secret in a
distributed binary is a leaked secret.

The broker moves both operations **server-side**, into the Delivery Service
(`pollis-delivery`). The DS holds the secrets in its environment; the client —
already device-signed — asks the DS to mint a token or presign a URL, and the
secrets never leave the server.

Implementation: `pollis-delivery/src/broker.rs`, wired into the router in
`pollis-delivery/src/lib.rs`.

## Auth model

Both endpoints reuse the **existing device-signature auth** (`crate::auth` via
`crate::writes::gate`) — no new scheme. The point of server-side minting is that
the **identity is derived from the verified signer, never from client input**:

- **Auth on** (`require_auth = true`): the acting user is the verified signer.
  Any `user_id` in the request body is **ignored**. A client cannot mint a
  LiveKit token — or act — as another user.
- **Auth off** (explicit `POLLIS_DS_REQUIRE_AUTH` opt-out only, since #921 —
  local development, never a deployment): there is no signed identity, so the
  body's `user_id` is used; missing/empty → `400`.

When a required secret is unset in the DS env, the endpoint still exists and
answers, returning **`503`** (mirrors OTP with no Resend key) rather than
failing at startup.

## Upstream failures (#913)

Every outbound call carries a per-upstream deadline (`util::Upstream` —
LiveKit 5s, Resend 10s, Turso Platform 10s), so an upstream that accepts the
connection and then never answers can no longer pin the handler, or the pooled
connection it borrowed, indefinitely. Endpoints that proxy an upstream
distinguish the two failures:

- **`502`** — the upstream answered and the answer was unusable (non-success
  status, undecodable body). Retrying is unlikely to help.
- **`504`** — the upstream did not answer inside its deadline. The body carries
  `"retryable": true` and names the upstream; the client may retry.

`POST /v1/livekit/send-data` is fire-and-forget and returns no upstream status
either way — the deadline simply stops the nudge from holding its caller open.

## Endpoints

These request/response shapes **are the contract** the frontend `bridge` and
mobile (via uniffi) call — the on-device LiveKit/R2 paths are now removed.

**Client cutover: DONE for every embeddable secret (#393).** `pollis-core` holds
no LiveKit or R2 secret:

- **R2** — `commands/r2.rs`'s `presign_r2` asks the DS to presign every
  upload/download/delete, then does a plain HTTP call against the returned URL.
- **LiveKit** — participant tokens via `ds_livekit_token` (`/v1/livekit/token`),
  server-side fan-out via `ds_livekit_send_data` (`/v1/livekit/send-data`), voice
  roster via `ds_livekit_participants` (`/v1/livekit/participants`). The on-device
  signers (`make_token` / `make_view_token` / `make_admin_token`) and
  `livekit_api_key` / `livekit_api_secret` are deleted. Connected-room pushes
  (typing, a ping on an already-joined room) still ride the participant's data
  channel and need no secret.
- **Turso** — there is no client database credential at all since #987, and no
  endpoint that mints one. `commands/turso_token.rs`, `RemoteDb`,
  `state.remote_db` / `state.log_db`, the baked `TURSO_URL` / `TURSO_TOKEN` /
  `LOG_DB_URL` / `LOG_DB_TOKEN`, and `POST /v1/turso/token` itself are all
  deleted; `pollis-core` does not depend on `libsql`. Every read is a
  `POST /v1/read/…` on the DS, on the same signed transport as the writes.

  This is the one broker cutover that ended by REMOVING the secret rather than
  by shortening its life, and the reason is worth keeping: a short-TTL read-only
  token is still a WHOLE-DATABASE read-only token for its lifetime. Scoping it
  per row was the plan (#917's stated residual) and was never going to be small.
  Removing the client's read path made the question moot — the DS decides what a
  caller may read using the same predicate it uses to decide what they may
  write.

### `POST /v1/livekit/token`

Mint a LiveKit **participant** token. Both halves of the identity come from the
**verified signer** — the `user` from the signature, the `device` from the
signature-verified `X-Pollis-Device` header — so a client cannot mint a token as
another user/device. Room authz (signed path only): the user's own inbox room
(`inbox-<user_id>`) and any `call-<ulid>` room (the ULID is an unguessable
capability; voice is MLS/E2EE) are always allowed; anything else requires
**current membership** (else `403`).

Request:

```json
{
  "room": "conv-abc",
  "kind": "realtime",
  "user_id": "u_123",
  "device_id": "d_456"
}
```

- `room` (required) — the LiveKit room to mint for.
- `kind` (optional, default `realtime`) — the identity's **capability class**,
  which is the only structure left in it (#836): `realtime` → `d-…`; `voice` →
  `v-…`; `view` → `w-…` (screenshare receive, `canPublishData=false`).
- `user_id` / `device_id` (optional) — **no-auth path only**; both ignored when
  auth is enforced (taken from the signer/header).

Response `200`: `{ "token": "<HS256 JWT>", "url": "wss://<livekit-host>" }`.

The JWT is HS256 (`typ=JWT`): `iss` = API key, `sub` = identity, `iat`/`nbf` =
now, `exp` = now + 3600, `name` = **empty**, `video` grants
`roomJoin`/`canPublish`/`canSubscribe` = true (`canPublishData` = false only for
`view`), and `canUpdateOwnMetadata` = true except for `view` (#2110: a session sets
its own `active` attribute, "0" while the app runs unused, which peers show as away;
the name and metadata it also covers stay empty).

**Identity is an opaque per-room pseudonym (#836).** `sub` used to be the raw
`{user}:{device}` and `name` the user's username, which handed the SFU the
membership of every room. It is now `{prefix}{base64url(siv ‖ ct ‖ tag)}` — the
user id encrypted under a key derived from `POLLIS_PSEUDONYM_KEY` (a DS-only
secret the LiveKit server never holds, #2311; the legacy keying from
`LIVEKIT_API_SECRET` until it is set) and the **logical** room, with the device id folded into the synthetic IV so a user's
devices stay distinct participants (#140) without either id reaching the wire.
Deriving it here, from the verified signer, is what keeps "a client cannot mint a
token as another user" true while the value becomes meaningless to LiveKit.
Display names are resolved through `/v1/livekit/identities` instead. See
`pollis-delivery/src/participant_id.rs` for the construction and for exactly what
the SFU can and cannot still correlate.

Env: `LIVEKIT_API_KEY`, `LIVEKIT_API_SECRET`, `LIVEKIT_URL` — all three required,
else `503`. `POLLIS_PSEUDONYM_KEY` (optional, DS-only, 32+ bytes) keys the room and
participant pseudonyms; `POLLIS_PSEUDONYM_KEY_PREVIOUS` and
`POLLIS_PSEUDONYM_OVERLAP_UNTIL` drive a key switch (`docs/deployments.md` →
"LiveKit pseudonym key"). The secret is never logged. Optional `LIVEKIT_API_URL` (an `https://`
base) redirects only the DS's own server-side LiveKit calls (Twirp, health check,
probe); clients always get `LIVEKIT_URL` (#1751).

### `POST /v1/livekit/send-data`

Fan out a **content-free** control payload (new-message ping, call invite,
membership-changed, enrollment approval) to a room the caller isn't joined to,
via server-side `RoomService/SendData`. Requires an authenticated device, and
the target is authorized against the signer: the signer's own inbox is always
allowed; another user's inbox needs a shared DM / group / pending invite and no
block either way (`call_invite` needs an accepted DM or a shared group); any
other room needs current membership. `payload.type` must be one a client
originates — `enrollment_requested` is DS-only and refused (`403`). Every
identity key in the payload is stripped and, for the inbox kinds that name their
actor, the **verified signer** is stamped in as `sender_id` / `sender_username`
(plus the legacy per-kind keys), so a recipient can never be shown a caller the
sending client chose. Body `{ room, payload }`. A room with no participants
is success: LiveKit's `404`, and its Twirp `503 {"code":"unavailable","msg":"no
response from servers"}` — what it answers for a room nobody has joined, e.g. a
DM whose members are all offline or on the media-off CLI (#1337; that exact code +
message only, `send_data_room_is_empty` in `broker.rs` — any other failure is
still a `502`).

### `POST /v1/livekit/participants`

Return a voice room's roster via server-side `RoomService/ListParticipants`.
Membership-gated like the token endpoint. Body `{ room }` →
`{ participants: [{ identity, user_id, name }] }`.

Since #836 the DS resolves each identity itself — it holds the per-room key — and
attaches `user_id` plus the username. The old string filtering (`ends_with(":view")`,
the internal `server` / `pollis-*` names) falls out of that: an identity that does
not decrypt under this room's key is not a roster entry, and the `view` kind is a
screenshare receiver rather than a person.

### `POST /v1/livekit/identities`

Resolve opaque participant pseudonyms back to users (#836). A client learns peer
identities from the LiveKit event stream and has no key for them; this is the
resolver. Same room authz as minting a token, so it discloses nothing the caller
could not learn by joining the room.

Body `{ room, identities: [...] }` → `{ identities: [{ identity, user_id, name, kind }] }`.
`room` is the **logical** room, not the LiveKit pseudonym. Unresolvable entries
(internal participants, another room's identities, forgeries) are **omitted**
rather than erroring the batch — one unattributed tile beats a failed roster.

The key stays server-side deliberately: a per-room key shipped in a release binary
could be extracted, and one that resolved every room would hand back the whole
social graph.

### `POST /v1/turso/token` — REMOVED (#987)

It minted a short-TTL read-only Turso token via the Turso Platform API so the
client would stop shipping a long-lived one (#393). #987 removed the client's
database access entirely, which left an endpoint whose only job was to hand out
database credentials — pure attack surface. It is gone, along with the
`TURSO_PLATFORM_TOKEN` / `TURSO_ORG` / `TURSO_DB` env vars it needed and nothing
else did. (`TURSO_URL` / `TURSO_TOKEN` / `TURSO_ADMIN_TOKEN` / `LOG_DB_*` are
UNRELATED and still required: they are the DS's own data-plane connection and the
migration runner's credential.)

### `POST /v1/r2/presign`

Return a **SigV4 query-string presigned URL** for a GET (download), PUT
(upload), or DELETE (attachment cleanup) against the configured R2 bucket.
Requires an authenticated device (when auth is on, `gate` rejects an unsigned
request with `401`). There is **no per-object READ authz** — see below — but a
write is gated on the key, the size and the owner.

Request:

```json
{
  "operation": "get",
  "key": "media/<hash>/<file>.enc",
  "content_type": "application/octet-stream",
  "user_id": "u_123"
}
```

- `operation` (required) — `"get"`, `"put"`, or `"delete"`; anything else → `400`.
- `key` (required) — the R2 object key within the bucket, and it must be one of
  the four families the product writes (`broker::parse_r2_key`):
  `media/<hex64>.enc`, `emoji/<hex64>.<ext>`, `avatars/<user_id>/<hex64>.<ext>`,
  `group-icons/<group_id>/<hex64>.<ext>`. The pre-content-addressing shapes
  (`media/<hash>/<name>`, `avatars/<user_id>`, `group-icons/<id>/<ts>-<name>`)
  still resolve for `get`/`delete` but can never be written again. Anything else
  → `400`.
- `content_type` (optional) — accepted for forward-compat; the presigned URL does
  not sign it, so the client sets Content-Type at upload time.
- `content_length` (**required for `put`**) — the exact byte count the upload
  will carry. Signed into the URL, so R2 refuses a body of any other size. Bounds:
  media `R2_MEDIA_MAX_BYTES`, emoji `EMOJI_MAX_BYTES`, avatar/group icon
  `R2_PUBLIC_IMAGE_MAX_BYTES`. Out of range or absent → `400`.
- `user_id` (optional) — no-auth path only; the acting identity there.

A `put` or `delete` is additionally refused (`403`) when:

- the key is under `avatars/<user_id>/` and the caller is not that user;
- the key is under `group-icons/<group_id>/` and the caller is not an admin of
  that group;
- the key names a `media` or `emoji` object something still references (#690,
  #848) — overwriting substitutes chosen bytes for every holder, deleting 404s it
  for them.

Response `200`:

```json
{
  "url": "https://<endpoint>/<bucket>/<key>?X-Amz-Algorithm=...&X-Amz-Signature=...",
  "method": "GET",
  "expires_in": 900
}
```

The URL is single-chunk, `UNSIGNED-PAYLOAD`, default lifetime 900 s, path-style
(`/<bucket>/<key>`). Signed headers are `host` for `get`/`delete` and
`content-length;host` for `put`.

Env: `R2_ENDPOINT`, `R2_BUCKET`, `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY` —
all required, else `503`. `R2_REGION` defaults to `auto` (Cloudflare R2). The
secret access key is never logged.

## Why R2 presign needs no per-object READ authz

Pollis media is sealed under a key the DS never holds (#2109; see pollis-core's
`shared_files.rs` and `r2.rs`): each file's AES-256-GCM key derives from the
SHA-256 of its plaintext, which travels only inside the end-to-end encrypted
message (or Vault entry), and the object is named after the SHA-256 of its
**ciphertext**, which yields no key. Files stored before #2109 derive their key
from the conversation's **file key ring** (#1382), which reaches the DS only
wrapped under an MLS exporter KEK (`file_keystate`), salted by a random file id.
Nothing in the bucket or in `attachment_object` / `attachment_ref` /
`attachment_lease` is key material. A presigned URL therefore only ever exposes
**ciphertext** — confidentiality comes from MLS key distribution, **not** from
the R2 ACL.

A `put` of a shared object (`media/v2-<hex>.enc`) additionally signs
`x-amz-checksum-sha256` (the digest the name carries) and `If-None-Match: *`,
so R2 accepts only the bytes the name is the hash of, and only once: the name
is computable by anyone holding the file, so without these anyone could store
other bytes under it first.

(Until #1382 media was convergent-encrypted with ONE derivation: the key derived
from `SHA-256(plaintext)`, which also named the object and sat in
`attachment_object`, so the bucket plus that table decrypted every attachment.
That scheme was broken and replaced; the argument above did not hold then.
#2109's convergent scheme keeps the key and the name on separate derivations,
so the name is never the key.)

So for `get` the presign gate exists solely to stop **anonymous internet
access** to the bucket; it does not — and cannot meaningfully — enforce read
authz per object. Requiring an authenticated device is the right and sufficient
gate there.

It is NOT sufficient for a write, and the argument above does not extend to one.
A write is about integrity and about who pays for the bytes, neither of which
the encryption says anything about: an authenticated device that can name
any key, of any size, is free storage and an overwrite primitive. Hence the key
allow-list, the mandatory signed `content_length`, the owner check on avatars and
group icons, and the reference check on shared media/emoji objects, all listed
under the endpoint above.

## Tests

`pollis-delivery/tests/broker.rs` — known-answer tests for the pure signing
functions (both take an injected clock so output is deterministic):

- `sign_livekit_token` — decode the JWT, assert HS256/`typ=JWT` header, claim
  shape, and re-verify the HS256 signature against the secret. Golden tokens pin
  the exact bytes (the DS signs with its own `encode_hs256_jwt` on hmac + sha2
  since #1845; the goldens are what `jsonwebtoken` produced). An ignored test,
  `live_livekit_accepts_minted_tokens`, round-trips tokens through a real
  LiveKit given `LIVEKIT_URL` / `LIVEKIT_API_KEY` / `LIVEKIT_API_SECRET`.
- `presign_r2_url` — SigV4 golden test: every input pinned, the exact URL string
  asserted (GET + PUT-with-slash/space), plus a canonical-query ordering check.
  The GET signature is cross-checked against an independent SigV4 implementation.
