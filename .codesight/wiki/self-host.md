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

## Choosing the server (#2399)

`pollis-core/src/server.rs`. One server per install; Pollis cloud is the compiled-in default and needs nothing on disk.

| File | Where | What |
|---|---|---|
| `server.json` | the install's base data dir (`db::local::base_dirs_path()`) | `{"v":1,"url":"https://chat.acme.lan"}`. Absent (or unparseable) is Pollis cloud. |
| `deployment.json` | the server's own data dir | its last `GET /v1/deployment` document |

- **Startup.** Every host calls `server::activate(&mut config)` right after building its config and before reading any data path: desktop (`src-tauri/src/lib.rs` setup), mobile (`bridge.rs` `init_pollis`), the CLI (`pollis-tui/src/main.rs`). The notification and share extensions call `server::activate_dirs()` and read the app's saved config from the moved dir. Pollis cloud changes nothing: no path, keystore name or config value moves.
- **A self-hosted server** moves `db::local::dirs_path()` to `<base>/servers/<slug>` (accounts, databases, keystore file, logs, client-policy cache, media cache) and prefixes every keystore name with `srv.<slug>:` (`keystore::namespace_prefix`), so its identity never meets the cloud's. `server::apply` points the config at it: the DS URL is the server's, LiveKit and the storage origins (`r2_endpoint` = first origin, `r2_public_url` = second, else the first, which is what `PresignedUrl::parse` allows) come from the cached document, and the cloud-only settings go: the dev gate key (never sent to a server we do not run), the policy-URL override and the relay overlay. Mobile skips the "both R2 origins" startup refusal for a self-hosted server, which may run without storage.
- **`ServerUrl`** is an origin only: `https://host[:port]`, lowercase; a bare host means `https://`; plain `http://` only on loopback; no path, query, fragment or credentials. `slug()` is the origin without `://` with anything outside `[a-z0-9.-]` as `_` (`https_chat.acme.lan`).
- **Switching = signing out.** `choose_server({ url })` and `use_pollis_cloud()` refuse with `server_switch_signed_in` while an account is open or would be restored at the next start (accounts index has a `last_active_user`). `choose_server` fetches the document first (10 s), so an address that is not a Pollis server is never recorded (`server_address_invalid`, `server_unreachable`, `server_not_pollis`; translated in every locale's `errors.core`). Both write the choice and return `ServerInfo { kind: "cloud" | "self_hosted", url, name, restart_required }`; the change applies at the next start, and each server's data stays in place for a switch back. Choosing `api.pollis.com` is `use_pollis_cloud`.
- **Refresh.** After startup each host spawns `server::refresh_deployment_cache()`, which re-fetches the document and rewrites the cache when it changed; a new LiveKit or storage address applies from the next start.
- **CLI.** `pollis server` shows the server, `pollis server <address>` chooses one, `pollis server --cloud` goes back.
- **Related.** The app screens (#2410), trusting the server's identity (#2400), join links (#2401) and the per-server transparency log (#2407, which will read `transparency_url` from the cached document).
