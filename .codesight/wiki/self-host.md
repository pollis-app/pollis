# Self-Hosted Servers (#1451)

Self-host v1 lets an organization run its own Pollis server, air-gapped if it wants. The spec is the body of #1451; each sub-issue lands as its own PR and adds a section here. Pollis cloud users see no change from any of it, and no app has to update for a change it does not use.

## The deployment document (`GET /v1/deployment`, #2398)

A Delivery Service describes itself, so an app needs only the server's address to find everything else. The wire format is `pollis-api/src/deployment.rs`; the DS side is `pollis-delivery/src/deployment.rs`, which builds the document once at startup and serves it (`no-store`, like every DS reply). It is open (no auth, no client-policy 426), like `/version`: an app below its minimum version still needs it to explain why it has to update.

| Field | Meaning | DS source |
|---|---|---|
| `v` | Document format (1) | compiled |
| `api_level` | API level the server speaks (`DS_API_LEVEL`) | compiled |
| `name` | Display name, e.g. "Acme" (`ServerName`: trimmed, 1–64 chars, none of the characters a display name refuses, bidi overrides included) | `POLLIS_SERVER_NAME` |
| `livekit_url` | `ws://`/`wss://` address apps connect to; only when the token endpoint can sign | `LIVEKIT_URL` |
| `storage_origins` | Origins a presigned storage URL may point at (`Origin`: lowercase `scheme://host[:port]`) | `R2_S3_ENDPOINT`/`R2_ENDPOINT` (only when presign can sign), `R2_PUBLIC_URL` |
| `transparency_url` | Base URL of the server's account-key transparency log | `POLLIS_TRANSPARENCY_URL` |

A configured value that does not parse is left out and logged as an error; it is never served. The document only grows: new fields are optional or defaulted, readers ignore unknown fields, so any app reads any server. `Origin` and `ServerName` refuse invalid values on deserialize too, so a client never holds a malformed one. `origin_of` (the one origin rule) is shared with the client's `PresignedUrl` check in `pollis-core/src/commands/r2.rs`.

The three new vars are `optional_container_vars` in `pollis-delivery/ds-config-manifest.json`; the cloud sets none of them today, and cloud apps keep their compiled-in LiveKit, storage and transparency values. The server identity (signature over this document, #2400), the log's pins (#2407) and the version-skew rules (#2402) arrive as additive changes.
