# pollis-discord-relay

A Cloudflare Worker with Durable Objects. It passes Discord messages, edits and deletes to the
Discord bridge App (#1180). It holds the official Pollis Discord application's bot token and
OAuth client secret. It never sees Pollis content and holds no Pollis key. It has no Turso, R2 or
KV binding.

## What it holds

| Durable Object | One per | Holds |
|---|---|---|
| `Installation` | App installation | SHA-256 of the installation secret; its links (Discord server id and name, PKCE challenge, status, selected channels with their Pollis channel ids, backfill choice); edits/deletes not yet acknowledged |
| `Guild` | Discord server | which installation and link the server is bound to, and the selected channel ids |
| `DiscordApi` | singleton | Discord rate-limit buckets (in memory); the global creation quota for installations |
| `Gateway` | singleton (shard 0) | one Gateway connection; its session id, resume URL and sequence number |

Retention, by alarm: a pending link 15 minutes; linked but not configured 24 hours; an
installation with no pull for 30 days is unlinked everywhere (the bot leaves) and deleted;
buffered events 7 days or 1,000 per installation, oldest first.

Never stored: message content (apart from buffered edits, which name the files a message still
has, without links), attachments or their URLs, member lists, user OAuth tokens, client IPs,
request headers, anything about a claim (#2465) beyond one global per-minute counter. A pull
passes each attachment's signed `cdn.discordapp.com` link through for the App to download the
file while it is valid (#2462); links on any other host are dropped. Nothing logs; Workers Logs and Logpush are
off in both configs.

## Endpoints

App (`Authorization: Bearer <installation secret>`; the installation id is derived from the
secret, so the header alone routes the request):

- `POST /v1/installations` (no auth) → `{ installation_id, secret }`. Global limit 60 a minute.
- `POST /v1/links` `{ challenge }` → `{ link_id, authorize_url, expires_at }`.
- `POST /v1/pull` `{ cursors, max, ack_events }` → `{ links, channels, messages, events, more, retry_after_ms }`.
- `POST /v1/unlink` `{ link_id }` → `{}`.

Admin device (auth = the PKCE verifier):

- `POST /v1/links/{link_id}/preview` `{ installation_id, verifier }`
- `POST /v1/links/{link_id}/config` `{ installation_id, verifier, channels, backfill }`
- `POST /v1/links/{link_id}/unlink` `{ installation_id, verifier }`

Discord: `GET /oauth/callback` (the application's redirect URL).

Claiming forwarded messages (#2465, `worker/claim.ts`; no auth, nothing stored):

- `GET /claim/start?n=<nonce>&ret=<app|port>` → 302 to Discord's sign-in, `scope=identify` only,
  with `state=claim.<n>.<ret>` and the same redirect URL as linking.
- `/oauth/callback` with a `claim.` state reads `/users/@me` with the user token, drops it, and
  302s to `pollis://discord-claim?attestation=…` (`ret=app`) or
  `http://127.0.0.1:<port>/discord-claim?attestation=…`; `?error=access_denied|failed|rate_limited`
  instead on failure. The attestation is `<payload b64url>.<Ed25519 signature b64url>` over
  `"pollis-discord-claim-attestation-v1\0" ‖ {"v":1,"kid","discord_user_id","n","iat"}`. The
  apps hold the public keys (`pollis-core/src/commands/discord_claim.rs`, `CLAIM_KEYS`). Limit:
  120 claim sign-ins a minute over everyone (`DiscordApi` object), nothing per client.

Errors are `{ "error": "<code>", "message": "<plain English>" }`; a `rate_limited` error also
carries `retry_after_ms`.

## Config

| Name | Kind | |
|---|---|---|
| `DISCORD_BOT_TOKEN` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_BOT_TOKEN` |
| `DISCORD_CLIENT_SECRET` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_CLIENT_SECRET` |
| `DISCORD_CLAIM_KEY` | secret (Secrets Store) | `DISCORD_RELAY_{DEV,PROD}_CLAIM_KEY`: Ed25519, PKCS#8 DER in base64 |
| `DISCORD_CLAIM_KID` | var | `dev-1` / `prod-1`, as the apps' `CLAIM_KEYS` name it |
| `DISCORD_CLIENT_ID` | var | the application's id (placeholder `__DISCORD_CLIENT_ID__` until it exists) |
| `PUBLIC_ORIGIN` | var | `https://discord-relay-dev.pollis.com` / `https://discord-relay.pollis.com` |
| `DISCORD_API` | var | `https://discord.com/api/v10` |

Discord application settings: bot permissions View Channels + Read Message History (66560);
Message Content intent on; Server Members intent off; Public Bot on; Requires OAuth2 Code Grant
on; one redirect URL per environment (`<PUBLIC_ORIGIN>/oauth/callback`).

## Local development and tests

```bash
pnpm install --filter pollis-discord-relay   # from the repo root
cd pollis-discord-relay
pnpm typecheck
pnpm test        # node --test; Discord is mocked (worker-tests/harness.ts), no network
pnpm dev         # wrangler dev --local; Discord calls need real secrets in .dev.vars
```

`smoke.test.ts` boots the Worker in workerd through wrangler's local mode and skips itself if
that cannot start.

## Deploy (not done yet)

Nothing is deployed and no Cloudflare resource exists for this Worker yet. See
`docs/deployments.md` → "Discord relay" for the steps. In short: create the Discord application,
put the two secrets in Doppler and the Secrets Store, fill in `DISCORD_CLIENT_ID`, then
`pnpm deploy:dev` (and later `pnpm deploy:prod`), and check `POST /v1/installations` answers 201.

`GET /v1/health` answers 200 once the Discord application id is configured (503 `not_configured` before). The Pollis apps show "Bring in a Discord server" only while it answers 200.
