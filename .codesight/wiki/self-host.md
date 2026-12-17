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
| `identity_key` | The server's ML-DSA-44 identity key, standard base64 (`IdentityKey`: exactly 1312 bytes), #2400 | public half of `POLLIS_SERVER_IDENTITY_SEED` |

A configured value that does not parse is left out and logged as an error; it is never served. The document only grows: new fields are optional or defaulted, readers ignore unknown fields, so any app reads any server. `Origin` and `ServerName` refuse invalid values on deserialize too, so a client never holds a malformed one. `origin_of` (the one origin rule) is shared with the client's `PresignedUrl` check in `pollis-core/src/commands/r2.rs`.

The three new vars are `optional_container_vars` in `pollis-delivery/ds-config-manifest.json`; the cloud sets none of them today, and cloud apps keep their compiled-in LiveKit, storage and transparency values. `POLLIS_SERVER_IDENTITY_SEED` is in the manifest's `self_host_only` list: `check-ds-config-chain.py` fails if the sync script, a wrangler config or the Worker ever hands it to the cloud. The log's pins (#2407) and the version-skew rules (#2402) arrive as additive changes.

## Choosing the server (#2399)

`pollis-core/src/server.rs`. One server per install; Pollis cloud is the compiled-in default and needs nothing on disk.

| File | Where | What |
|---|---|---|
| `server.json` | the install's base data dir (`db::local::base_dirs_path()`) | `{"v":1,"url":"https://chat.acme.lan"}`, plus the optional pins `cert_sha256` and `identity_key` (#2400). Absent (or unparseable) is Pollis cloud. |
| `deployment.json` | the server's own data dir | its last `GET /v1/deployment` document |

- **Startup.** Every host calls `server::activate(&mut config)` right after building its config and before reading any data path: desktop (`src-tauri/src/lib.rs` setup), mobile (`bridge.rs` `init_pollis`), the CLI (`pollis-tui/src/main.rs`). The notification and share extensions call `server::activate_dirs()` and read the app's saved config from the moved dir. Pollis cloud changes nothing: no path, keystore name or config value moves.
- **A self-hosted server** moves `db::local::dirs_path()` to `<base>/servers/<slug>` (accounts, databases, keystore file, logs, client-policy cache, media cache) and prefixes every keystore name with `srv.<slug>:` (`keystore::namespace_prefix`), so its identity never meets the cloud's. `server::apply` points the config at it: the DS URL is the server's, LiveKit and the storage origins (`r2_endpoint` = first origin, `r2_public_url` = second, else the first, which is what `PresignedUrl::parse` allows) come from the cached document, and the cloud-only settings go: the dev gate key (never sent to a server we do not run), the policy-URL override and the relay overlay. Mobile skips the "both R2 origins" startup refusal for a self-hosted server, which may run without storage.
- **`ServerUrl`** is an origin only: `https://host[:port]`, lowercase; a bare host means `https://`; plain `http://` only on loopback; no path, query, fragment or credentials. `slug()` is the origin without `://` with anything outside `[a-z0-9.-]` as `_` (`https_chat.acme.lan`).
- **Switching = signing out.** `choose_server({ url, certSha256? })` and `use_pollis_cloud()` refuse with `server_switch_signed_in` while an account is open or would be restored at the next start (accounts index has a `last_active_user`). `choose_server` fetches the document first (10 s), so an address that is not a Pollis server is never recorded (`server_address_invalid`, `server_unreachable`, `server_not_pollis`; translated in every locale's `errors.core`). Both write the choice and return `ServerInfo { kind: "cloud" | "self_hosted", url, name, restart_required }`; the change applies at the next start, and each server's data stays in place for a switch back. Choosing `api.pollis.com` is `use_pollis_cloud`.
- **Refresh.** After startup each host spawns `server::refresh_deployment_cache()`, which re-fetches the document and rewrites the cache when it changed; a new LiveKit or storage address applies from the next start.
- **CLI.** `pollis server` shows the server, `pollis server <address> [--cert-sha256 <fingerprint>]` chooses one, `pollis server --cloud` goes back.
- **Related.** The app screens (#2410), join links (#2401, below) and the per-server transparency log (#2407, which will read `transparency_url` from the cached document).

## Trusting the server (#2400)

Applied only to a self-hosted server; Pollis cloud keeps the bundled Mozilla roots and never asks for an identity.

**Certificates** (`pollis-core/src/server_trust/`). `ServerVerifier` accepts the leaf whose SHA-256 matches the pin a join link carried (`CertFingerprint`, `server.json` `cert_sha256`; an exact pin, so the name and dates on that one certificate are not checked, as with an SSH host key), and otherwise whatever the OS trusts, an organisation's CA included: `rustls-platform-verifier` on macOS, iOS, Windows and Linux; on Android `server_trust/android.rs`, which asks `AndroidCAStore` (system and user-installed CAs) through JNI system classes and checks the name itself. A pin adds one certificate and never narrows the OS's trust, so a server moving to a public or company certificate keeps working. `server::activate_dirs` installs it once per process for every first-party connection:
- the shared reqwest client (`pollis_relay::http::set_server_tls`, set before any client exists): DS requests over TCP, storage, the deployment document and identity proof;
- HTTP/3 (`net/quic`, `Options::verifier`);
- LiveKit signalling on desktop (`commands/livekit/transport.rs` registers a `livekit_net` WebSocket and HTTP transport; media itself is DTLS and untouched).

`choose_server` checks a candidate with its own verifier (the pin passed in), so a refused certificate there is `server_certificate_untrusted` and a malformed pin `server_certificate_fingerprint_invalid`.

**Identity.** The DS holds an ML-DSA-44 key (`POLLIS_SERVER_IDENTITY_SEED`, 32-byte seed in base64; `ServerIdentity` in `pollis-delivery/src/deployment.rs`) and signs `"pollis-server-identity-v1\0" || nonce` at `GET /v1/deployment/identity?nonce=<32 bytes, base64url>` (open; 404 without a key, 400 for a bad nonce). The app:
- **at `choose_server`**, when the document names a key, asks for a proof over a fresh nonce and pins the key only if it proves it (else `server_not_pollis`);
- **before the first DS request of each process** (`server::ensure_identity`, called by both `ds_client` senders), asks again. Same key: verified for the process. Pinned key not proved (another key, a bad signature, or no key any more): every DS request from then on fails with `server_identity_changed`, a hard stop. Nothing pinned yet and it proves one: that key is pinned (trust on first use). No answer: that request fails as it would anyway and the next one asks again; nothing is remembered;
- **clears the stop** only by choosing the server again while signed out, which re-pins what it proves then. The deployment-document refresh runs only after the identity check passes.

The proof is not bound to the TLS session, so it tells a different server at the address apart (a reinstall, a DNS takeover, a look-alike with a trusted certificate) but not a live relay to the real one; message content stays end-to-end encrypted either way, and the key directory is the transparency log's job (#2407).

## Join links (#2401)

`https://<server>/join#<secret>` is the one way into a self-hosted server: the server's join page, a QR code, a paste into the app, or `pollis join <link>`. The secret rides in the fragment, which a browser never sends to the server.

**Format** (`pollis-api/src/join_link.rs`, shared by the server that makes links and the apps that read them). The secret is unpadded base64url of: format byte `1`; flags (`0b01` certificate pin, `0b10` sign-up pass; any other bit refuses the link); the 32-byte `IdentityDigest` (SHA-256 of `"pollis-server-identity-digest-v1\0"` and the server's ML-DSA-44 identity key); the 32-byte SHA-256 of the TLS leaf certificate when flagged; and the sign-up pass when flagged (`InvitePass`, 16–64 bytes, the rest of the secret, never printed). A short read, bytes no flag accounts for, or another format refuse it. With every part it is ~130 characters, small enough for a QR code. The app-link form is `pollis://join/<host[:port]>#<secret>` (HTTPS only), what an "Open in Pollis" button opens: no app can claim universal links on every organization's own domain.

**Reading one** (`pollis-core/src/join_link.rs`, `JoinLink::parse`). The server is the link's origin and nothing more: `https://` (or `http://` on loopback), path exactly `/join` (one trailing `/` allowed), no query, no credentials; for the app link, a bare `host[:port]`. Anything else is `join_link_invalid`, never trimmed into something that parses, so what the user was shown is what is joined.

**Joining** (`server::join`, the `join_server` command). Signed out only, like `choose_server`; it is `choose_server` with two differences:
- the server's document must name the identity key the link's digest names (`check_link_identity`), and that key must then prove itself over a fresh nonce. Another key, or none, is `join_link_server_mismatch`. So a server joined by link is pinned to the right key from the first request, not trust on first use;
- the link's certificate pin is the one recorded (`CertFingerprint::from_bytes`).
An invite's pass is kept in the server's data dir as `invite.json` (`private_fs`, this user only) until signing up spends it (`server::pending_invite` / `spend_invite`, #2403); a link without one clears any kept from an earlier link.

**Reaching the app.**
- **CLI:** `pollis join <link>` prints the server it is checking, then the same result as `pollis server`.
- **Desktop:** the bundler registers the `pollis` scheme from `plugins > deep-link > desktop` in `tauri.conf.json` (no plugin crate): `CFBundleURLTypes` on macOS, the registry on Windows, `x-scheme-handler/pollis` plus `Exec=… %u` (`src-tauri/pollis.desktop`, the deb/rpm `desktopTemplate`) on Linux; `website/install.sh` writes the same into the AppImage's launcher. A link arrives as a launch argument (first instance, or handed over by a second launch through `single_instance`) or, on macOS, as `RunEvent::Opened`. `src-tauri/src/join_links.rs` keeps only what the core parses as a join app link, raises the window, emits `join-link:received`, and the renderer takes it once with `take_join_link` into `joinLinkStore` (`frontend/src/utils/joinLinkIntake.ts`, wired in `main.tsx`). Group invite links (`pollis://invite/<token>`, the Open in Pollis button on pollis.com/invite/…) take the same path: `join_links.rs` keeps the token in `PendingInviteLink`, emits `invite-link:received`, the renderer takes it with `take_invite_link` into `inviteLinkStore`, and `useInviteLinkArrivals` (mounted in `AppShell`, so after sign-in) opens `/invite/$token`.
- **Mobile:** Expo's `pollis` scheme already reaches the app; the root layout hands every opened URL (`Linking.getInitialURL`, the `url` event) to `lib/joinLinks.ts`, which asks the core (`parse_join_link`) and keeps a good one in `stores/joinLinkStore.ts`. The route `app/join/[...authority].tsx` only lands the router and redirects to `/`.
- Holding a link joins nothing. The screens that show it and call `join_server` are #2410.

