# pollis-discord-relay

A Cloudflare Worker with Durable Objects. It moves a Discord server's history into a Pollis group
(#1180, `docs/discord-move.md`). Pollis runs it; it **writes** into the group through the Delivery
Service, sealing every message to the group's ingest public key (`worker/seal.ts`) and signing
it with the claim key (`signRecord` in `worker/claim.ts`), and can read nothing it wrote. It takes
the key only from members' devices, never from the DS (`docs/discord-move.md` → "Who chooses the
key"). It holds the official Pollis Discord application's bot token, OAuth client
secret, claim key and move ticket key; never a Pollis key. It has no Turso, R2 or KV binding.

## What it holds

| Durable Object | One per | Holds |
|---|---|---|
| `Move` | Pollis group | the group ↔ server binding, the channel map and one cursor per channel, the Discord ids of the messages it last saw pinned, the Discord ids of the messages whose reactions changed and are still to be read again, the newest ingest public key, its id and signing key (as an admin's device gave them), and every pinned entry's signing key, job state and counters, the writer secret, the invite URL, each copied author's server name and picture path with the stored picture's reference (`worker/authors.ts`) |
| `Guild` | Discord server | which group's move the server is bound to, and the mapped channel ids |
| `DiscordApi` | singleton | Discord rate-limit buckets (in memory); the global quota for claim sign-ins |
| `Gateway` | singleton (shard 0) | one Gateway connection; its session id, resume URL and sequence number |

Retention, by alarm (`worker/move.ts`): a move waiting for Discord's Add to server 15 minutes; a
bound server with no channels chosen 7 days (then the bot leaves); a finished move 7 days after
Finish; Undo deletes everything at once; a move copying or live 180 days without Finish stops (the
bot leaves). Whenever the DS answers 401 (the writer is gone) the move stops the same way.

Never stored: message content, attachments or their URLs, member lists, user OAuth tokens, client
IPs, request headers, anything about a claim beyond one global per-minute counter. Nothing logs;
Workers Logs and Logpush are off in both configs.

## How a move runs

1. An admin's app gets a ticket from the DS (`POST /v1/ingest/ticket`, admins only) and calls
   `POST /v1/moves/begin` with the group's newest ingest key `{ key_id, public_key,
   signing_public }`. The relay checks the ticket (HMAC under `MOVE_TICKET_KEY`, which the DS
   shares), pins the key, registers a fresh writer secret with the DS and answers Discord's Add to
   server URL. A rotation arrives as `POST /v1/moves/key` from an admin's device: an admin key
   ticket and the new key signed by older entries (at most 16); the relay takes it (skipping entries) only
   when it is the DS's newest registered key with the registered halves (`/v1/relay/key`) and
   one signature is by an entry the relay pinned before. The pinned key and the pinned signers
   have their own storage keys, which only begin and an accepted rotation write.
2. `/oauth/callback` (state `move.<group>.<nonce>`): the bot is in the server; the authorizing user
   must own it or hold Administrator or Manage Server. The server is bound to the group in the
   `Guild` object and on the DS (one server per group, both ways), which renames a group made
   for the move (`name_from_server` at begin) to the server's name. An app that began with
   `return: "page"` (#2545) gets the result page, with an "Open Pollis" link to
   `pollis://discord-move?group=<id>&result=ok` (or `&error=…`), and a failure is reported to
   the DS (`/v1/relay/link-error`) so the app reads it from the move's status; an older app is
   redirected to that link.
3. `preview` gives the app the server's structure; `configure` takes the channel map and the
   group's Discord invite, which the bot posts and pins in the one channel it posts in
   (`worker/guild-channels.ts`: the public `general`, else the first public text channel;
   none verifiably public, no post). With it comes the emoji map (`worker/emoji.ts`): the
   admin's device has brought the server's custom emoji into the group, and every
   `<:name:id>` / `<a:name:id>` in the moved text is sealed as the group's `<:shortcode:hash>`
   token, or plain `:name:` when it is not in the map (`docs/discord-move.md` → "Custom emoji").
4. The alarm backfills each channel oldest first, as fast as Discord's rate limits allow (the
   `DiscordApi` object), sealing each message and posting it through the DS. Each file is
   downloaded from Discord's CDN (`redirect: "manual"`: workerd refuses `"error"`, #2545;
   `worker-tests/workerd-files.test.ts` runs it in workerd), sealed as a shared object (#2109,
   `worker/files.ts`) and uploaded only when the DS has none. What became of each file is
   counted (per move and over all moves; counts only). Record ids are derived from the Discord ids
   (`worker/ids.ts`), so a message seen twice is stored once and an edit names its target.
   Each record names its author as Discord shows them in the server (nickname, global name,
   username) and carries their server (else own) picture, fetched from the CDN once, sealed and
   stored like a file (`worker/authors.ts`; `docs/discord-move.md` → "Imported authors"). The
   backfill reads each author once with Get Guild Member; a live message's `member` refreshes it.
5. Live: the Gateway's new messages, edits and deletes are forwarded the same way. A message
   pinned on Discord gets a `pin` record after it in the backfill, and a pin or unpin seen live
   (`MESSAGE_UPDATE`'s `pinned`, when it changes from what the `Move` object last saw) gets one
   too; a member's device makes it a Pollis pin (`docs/discord-move.md` → "Pins"). A message's
   reaction counts follow as a `reactions` snapshot: after it in the backfill (Discord's
   `reactions`), and live from the Gateway's `MESSAGE_REACTION_*` events (intent
   `GUILD_MESSAGE_REACTIONS`), which name only the message: the `Move` object reads it again
   shortly after, once per burst (`docs/discord-move.md` → "Reactions").
   With `DISCORD_MEMBER_INTENT=1` (off in both configs: the Server Members intent is
   privileged and must be on in Discord's developer portal first), a member's role change
   (`GUILD_MEMBER_UPDATE`) goes to the DS as `/v1/relay/member-roles`, which updates the roles of
   whoever claimed that account (`docs/discord-move.md` → "Discord roles come across as roles"). Nothing of it is kept.
6. `remind` posts the invite again, once, in that channel (at most hourly); `refetch` (at
   most daily) retries the files a move noted as missed, by Discord ids, and posts edits adding
   them; `finish` locks the
   channels (optional: one pointer post, then denies Send Messages to `@everyone` on each),
   records the finish on the DS (the writer is revoked) and leaves; `undo` leaves and forgets.

## Endpoints

App (`{ group_id, ticket, … }`, all `POST`): `/v1/moves/begin`, `/v1/moves/preview`,
`/v1/moves/configure`, `/v1/moves/remind`, `/v1/moves/refetch`, `/v1/moves/undo`, `/v1/moves/finish`, `/v1/moves/member-roles` (#294), `/v1/moves/key`
(admin key ticket). Shapes:
`docs/discord-move.md` → "Relay API".

Discord: `GET /oauth/callback` (the application's one redirect URL, shared by moves and claims).

Claims (#2465, `worker/claim.ts`; no auth):

- `GET /claim/start?n=<nonce>&ret=<page-h|app|port>[&g=<server id>]` → 302 to Discord's sign-in,
  `scope=identify` only, with `state=claim.<n>.<ret>[.<g>]`.
- `/oauth/callback` with a `claim.` state reads `/users/@me` with the user token, drops it, and,
  for `ret=page-<h>` (#2545, both apps), keeps the attestation (or the error) in a
  `ClaimPickup` object keyed by `n` for at most 15 minutes and shows the result page (an
  "Open Pollis" link to `pollis://discord-claim?n=<n>`, never the attestation); for older apps
  it 302s to `pollis://discord-claim?attestation=…` (`ret=app`) or
  `http://127.0.0.1:<port>/discord-claim?attestation=…`.
- `POST /claim/pickup { n, p }` → `{ attestation }` or `{ error }` once, to whoever presents
  `p` with `SHA-256(p) = h` (only the device holding the claim's secret derives it), else
  `{ state: "waiting" }`; then the object forgets it. The attestation is
  `<payload b64url>.<Ed25519 signature b64url>` over
  `"pollis-discord-claim-attestation-v1\0" ‖ {"v":1,"kid","discord_user_id","n","iat"[,"guild"]}`.
  With `g` (a server moving into Pollis), `guild: {id, manage}` says the person is a member and
  whether they own it or hold Administrator or Manage Server: the proof that admits them to the
  moved group (as an admin when `manage`). It also lists `channels` (#2555), `roles` (#294) and
  `profile: {name, avatar?}`, the person's name and picture in the server for their alias (the
  picture stored as an imported author's is). A token never passes 1024 characters, the bound
  every app checks: the picture, then the profile, is left out to fit. The apps and the DS hold
  the public keys (`pollis-api/src/discord_claim.rs`, `CLAIM_KEYS`).

The dev relay's stand-ins for Discord (`TEST_SIGNIN`, dev only, `worker/testsignin.ts`):
`/test-signin/add`, `/test-signin/add/confirm`, `/test-signin/claim`.

Errors are `{ "error": "<code>", "message": "<plain English>" }`; a `rate_limited` error also
carries `retry_after_ms`.

## Config

| Name | Kind | |
|---|---|---|
| `DISCORD_BOT_TOKEN` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_BOT_TOKEN` |
| `DISCORD_CLIENT_SECRET` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_CLIENT_SECRET` |
| `DISCORD_CLAIM_KEY` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_CLAIM_KEY`: Ed25519, PKCS#8 DER in base64; signs claims and every imported record (separate domains) |
| `MOVE_TICKET_KEY` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_MOVE_KEY`: base64 of 32 bytes, the DS's `POLLIS_DS_DISCORD_MOVE_KEY` |
| `DS_DEV_KEY` | secret (Secrets Store), dev only | `DISCORD_RELAY_DEV_DS_KEY`: the dev DS's access key, sent as `x-pollis-dev-key` on every DS call (the first of `old,new` during a rotation); prod never binds it |
| `DISCORD_CLAIM_KID` | var | `dev-1` / `prod-1`, as `CLAIM_KEYS` names it |
| `DISCORD_CLIENT_ID` | var | the application's id |
| `PUBLIC_ORIGIN` | var | `https://discord-relay-dev.pollis.com` / `https://discord-relay.pollis.com` |
| `DISCORD_API` | var | `https://discord.com/api/v10` |
| `DS_URL` | var | `https://api-dev.pollis.com` / `https://api.pollis.com` |
| `TEST_SIGNIN` | var | `1` on dev only |

## Discord application settings

- **Bot permissions** `2251800082213904`: View Channels, Send Messages (the invite, reminders, the
  pointer when a channel locks), Manage Messages and Pin Messages (pinning the invite), Embed
  Links, Read Message History (the copy), Manage Channels and Manage Roles (the lock's permission
  overwrite).
- **Privileged Gateway Intents:** Message Content on; Server Members off; Presence off.
- **Installation / Bot:** Public Bot on; Requires OAuth2 Code Grant on.
- **OAuth2 redirect:** `<PUBLIC_ORIGIN>/oauth/callback`, one per environment.

## Local development and tests

```bash
pnpm install --filter pollis-discord-relay   # from the repo root
cd pollis-discord-relay
pnpm typecheck
pnpm test        # node --test; Discord and the DS are mocked (worker-tests/harness.ts), no network
pnpm dev         # wrangler dev --local; Discord calls need real secrets in .dev.vars
```

`smoke.test.ts` boots the Worker in workerd through wrangler's local mode and skips itself if that
cannot start. `e2e-server.ts` serves the relay over a mocked Discord for the flows suite
(`src-tauri/tests/flows/discord_move.rs`), against the in-process DS.

## Deploy

`docs/deployments.md` → "Discord relay". The DS deploys first: the relay registers its writer there.

`GET /v1/health` answers 200 once the Discord application id is configured (503 `not_configured`
before). The Pollis apps list Discord in Bring in history only while it answers 200.
