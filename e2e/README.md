# E2E tests

Two suites live here, for two different jobs.

**1. WebDriver scenarios (`*.js`)** — the bulk of this directory. They drive the
**actual native desktop app**: the real WebKitGTK WebView inside the Tauri
shell, talking to the real Rust core over Tauri IPC. Use these for anything
that has to prove real delivery, MLS, or cross-client convergence.

**2. Playwright UI specs (`*.spec.js`)** — pure front-end interaction against
the browser build with `VITE_PLAYWRIGHT=true`, which vite-aliases
`@tauri-apps/api/*` to the mocks in `frontend/src/__mocks__/`. Real React tree,
real CSS tokens, real skin branching — but no delivery service, no Turso, no
MLS, so they need no backend and run in seconds. Use these for composer and
rendering behaviour, where the native stack would add minutes and prove
nothing extra.

```bash
pnpm --filter @pollis/e2e e2e:ui                 # all Playwright UI specs
pnpm --filter @pollis/e2e e2e:ui mentions        # just the mentions spec
```

**Neither suite runs automatically in CI (#2022).** CI runs unit tests and
smoke/build checks only. Before merging a change, run the specs and scenarios
that cover it locally (and the Maestro flows on-device for anything mobile
reaches) and state the results in the PR. Both suites have
`workflow_dispatch`-only workflows for a full run on a CI runner — see
[CI](#ci) below.

Both `.spec.js` and `.spec.ts` are picked up by the one config.

| spec | what it proves |
|---|---|
| `mentions.spec.js` | `@username` autocomplete + rendering in BOTH skins: terminal ghost-completes on Tab with no pop-over; Modern drives the Slack-style list with arrows/Enter/Tab/Esc; your own mention renders stronger than a peer's; an unresolvable `@name` offers nothing |
| `admin-name-chips.spec.ts` | Admin name chips in BOTH skins (#1488): every admin's chip, your own included (#2146), is filled with their own stable colour under dark ink (light background too), and a member's name stays plain coloured text |
| `name-colour.spec.ts` | Names in the chat (#2146), BOTH skins: your own name is your per-user colour (never the accent) at full opacity in the message line, a reply quote, the composer's reply bar, the thread view and the pinned list, and others keep theirs; in Terminal a reply quote's arrow starts where the names start, left to right and right to left. `NAME_COLOUR_SHOTS=<dir>` writes review screenshots |
| `discord-setup.spec.ts` | Discord forwarding setup (#1180) in BOTH skins: with no bridge bot the page explains and links to Add a bot; with one, the setup command goes to the channel picked in a radio list, the page waits for the bot's answer through the realtime wake only (no timer), opens Discord's page once by itself (`__pollisOpened`), "Waiting for Discord…" until the relay sees the server, then the channel switches (new-channel marks, the private warning), the history radio list with its date, the visibility notice and backfill speed; Start forwarding sends exactly the choices and shows the summary; Change channels, Stop forwarding confirmed in the page column (no dialog), Start over, and an expired link offering only Start over. The mock plays the bot with `__discordBotAnswers(groupId)` |
| `bookmarks.spec.ts` | Saved messages + permalinks in BOTH skins: the saved list, an honest "not on this device" placeholder, channel/DM permalink jumps, and an unresolvable permalink that leaks nothing |
| `emoji.spec.ts` | Custom emoji in BOTH skins: the picker mounts the real standard set (≥100 cells, not the old hardcoded eight), search narrows it, a pick splices in AT THE CARET rather than appending, and a `<:name:hash>` token renders as an image while a malformed one stays literal |
| `invite-links.spec.ts` | Shareable invite links in BOTH skins: a created link is shown once with its bounds, copy puts exactly it on the clipboard, no list view can hand the token back, and revoking retires the row and takes its card away; the section carries no `>`/`[…]` terminal decoration and the link wraps rather than scrolling |
| `undecryptable-copy.spec.ts` | Nothing says "[encrypted]": a message this device could not read says it could not be decrypted, a quote of one says "Couldn't decrypt", and a quote of a group message sent before the viewer joined (its ULID predates their `joined_at`) says "Sent before you joined" |
| `accent-sync.spec.ts` | One colour preference for desktop and mobile (`design/theme.ts`): a mobile-only `accent_hex` paints the desktop, `accent_color` wins over it, `background_color` syncs, a preset saves `accent_color` + the legacy `accent_hex` mirror, and an account with no colours gets the shared defaults (Modern on mobile's palette, the one red) |
| `login-prompt.spec.ts` | The sign-in heading follows the step: "Enter your email to continue", then "Enter the code we emailed you" on the code step |
| `secret-key-reset.spec.ts` | Lost Secret Key, no other device (#2466): from the enrollment gate's Secret Key step, "I've lost my Secret Key — reset my account" stays disabled with only the acknowledgement or only the email (or a wrong one), resets on the account's email in any case, then shows the new Secret Key once before PIN creation. Mobile's twin is the Maestro flow `secret-key-reset` |
| `first-run-appearance.spec.ts` | The first-run Terminal / Modern step (#1924): shown after a new account or first enrollment with no saved skin, Modern preselected and saved as `refined`, Terminal applies live and saves as `terminal`, Continue busy until the save lands and retryable on failure; skipped when the account already chose a skin, the install knows the account, or a returning user signs in |
| `clipboard-paste.spec.ts` | Composer paste fallback (#1794): a paste with no file on the event (a Steam copy on X11) reads the OS clipboard once; a zero-byte file item falls through to that read; a slow clipboard leaves the composer typable and repeat pastes don't pile up; on X11 the app owns Ctrl+V / Shift+Insert (text into the composer, a Steam file list attaches, a held read neither freezes nor piles up) |
| `update-page.spec.ts` | Software Update, managed-install branch: the package-manager command renders in the shared `CodeSnippet` and its copy button puts exactly that command on the clipboard |
| `update-release-notes.spec.ts` | Release notes on Software Update (#1916): the newest release's changelog entry sits under the status block for an update on offer, for the version already running and for a managed install; with no notes there is no section; `get_latest_release_notes` is asked once and never retried; markup in the notes is text on the page (no element, no link, nothing run) |
| `incoming-call-takeover.spec.ts` | Incoming-call takeover (#1639) in BOTH skins: a ringing DM call replaces the screen, the invite itself pre-warms the real call room (hovering Accept mints nothing more), declining or the caller cancelling returns the user with their draft intact, and the Notifications toggle turns the takeover off while the status-bar alert stays |
| `website-migrate-shots.spec.ts` | Not a test: the screenshots of website/migrate.html (#1180), in the Refined look on mocked data, dark and light. Skipped unless `MIGRATE_SHOTS=<dir>` is set; `scripts/website-migrate-shots.sh <dir>` turns them into `website/media/migrate/*.webp` |
| `reaction-notifications.spec.ts` | Reaction notifications (#2531) in BOTH skins: someone's reaction to my DM message pings, raises "bob" / "Reacted ❤️ to “good job”" and the status-bar alert, which opens the DM at the message; Preferences → Notifications's "Reactions to my messages" is a vertical radio list (Off / Direct messages only, the default / Direct messages and channels) saved to the synced `reaction_notifications`; a channel reaction is silent by default and says "bob in #general" with all; a muted channel, Off, my own reaction, someone else's message and the conversation I am reading are silent; a message not held says "your message"; toggling emoji on one message notifies once |
| `voice-resolution.spec.ts` | In-call resolution of what you send (#1902): the panel shows only while sharing or on camera, a pick changes the running stream's published ceiling (`set_*_max_height`) without a restart, and it stays in sync with Voice & Video settings |
| `voice-controls.spec.ts` | Push-to-talk + deafen in BOTH skins: the four `data-mic-state` values are drawn distinctly (push-to-talk-idle must not look muted), deafened is tellable from both, and the settings input-mode toggle reaches the preference and the gate |
| `bookmarks.spec.ts` | Saved messages + `pollis://m/` permalinks in BOTH skins: the saved list, an evicted body admitting it honestly, channel/DM permalink jump-and-highlight, and an unresolvable permalink leaking nothing |
| `receipts.spec.ts` | DM delivery/read receipts in BOTH skins: a delivered tick, a read tick, the two being visually distinct (different glyph AND different colour), a group channel showing none at all, and a multi-participant DM rendering "2/3" rather than a boolean |
| `non-admin-identity.spec.ts` | Group/channel identity for a non-admin in BOTH skins (#1281): no rename entry point for a member, and a rename page open across a demotion turns read-only — no empty Description field, no Save |
| `dm-header-actions.spec.ts` | DM header actions (#1640), BOTH skins: verified shield, pins and the call slot are evenly gapped (never touching) and centred on the bar; during a 1:1 call the call slot is "Return to call", which opens the call screen, and leaving the call restores the plain header |
| `call-dm-panel.spec.ts` | DM call panel (#2116) in BOTH skins: a 1:1 call shows that DM (history, composer) in the right panel beside the call, never a group DM containing the peer; a send from it is stored in that DM; a message arriving while it is visible is marked read with no badge or alert (and badges with the panel closed); closing/reopening sticks across a trip to the DM and back; no 1:1 DM or a group voice channel shows no DM panel; in the narrow panel a message's hover actions stay clear of its text (#2144). `CALL_DM_SHOTS=<dir>` writes review screenshots |
| `safety-number.spec.ts` | Safety number in the DM (#1563), BOTH skins: the DM right panel's "Verify safety number" opens "You & @name" with the 60 digits and a working verify toggle; a group DM offers one per other member with different digits; the profile shows none; a key change recorded while the app was closed (#1605) is ONE line between the messages around it, the header shows no verified shield, and "Verify it" opens the safety number (verifying restores the shield) |
| `vault-media-tiles.spec.ts` | Vault media tiles in BOTH skins: a grid tile has the chat card's corners and no frame, and switching Chat ↔ Media draws the picture on the very commit that mounts the view (a MutationObserver reads it) — an `<img>` with its src, never the blurhash, every switch |
| `media-recovery.spec.ts` | A failed image is never sticky (#1826): with `get_media_url` failing for one key (`failMediaKeys` / `window.__tauriFailMedia`), its row shows the failure and stays so (no timer) after the network returns, then draws the moment another row loads the same file; the spotlight's "Failed to load" clears the same way; and a remount after a failure asks again |
| `video-posters.spec.ts` | Video posters (#1837) in BOTH skins: a received video's `pv` draws at once with no fetch, an older sender's small video gets a frame decoded from the file, a large posterless one is a filled 16:9 tile with the play glyph (never blank space), and a pasted video's frame reaches `send_message` as `poster` and comes back as `pv`. `VIDEO_POSTER_SHOTS=<dir>` writes review screenshots |
| `sensitive-media.spec.ts` | Sensitive media (#1568) in BOTH skins: the composer eye marks and unmarks (covered card, 120px tall), a marked attachment is sent with `sensitive` and stored with `sens: true`, a received one is covered, one click reveals only it, the top-right eye hides it again, a video's reveal click neither opens nor plays it, and the media grid and lightbox share the reveal. `SENSITIVE_SHOTS=<dir>` also writes review screenshots |
| `dm-activity-order.spec.ts` | DM list order (#1838) in BOTH skins: the sidebar lists DMs by latest activity (newest local message, else creation time) whatever order the DS returned, sending into the oldest DM moves it to the top for the sender, a `new_message` wake that stored a message moves its DM to the top for the receiver, a receipt wake moves nothing, and none of it re-reads `list_dm_channels` |
| `presence-away.spec.ts` | Presence away (#2110) in BOTH skins: a peer whose session is not in use (`presence_changed` with `active: false`) draws the crescent in the dot's exact box, in use again the dot, gone the hollow dot, and an event with no `active` (an older client) is online; hiding the window sends `set_presence_active(false)` and showing it `true`, while a blur alone sends nothing. `POLLIS_EVIDENCE_DIR=<dir>` writes screenshots |
| `typing-indicator.spec.ts` | Typing indicator (#1635): a peer's `typing` reads "bob is typing…" / "ann and bob are typing…" over the composer and clears on stop, the user's own other device never shows, and typing in the composer publishes one throttled start and one stop when the draft is cleared |
| `account-key-audit.spec.ts` | The account-key line holds its slot (#2114): on a peer's profile, with the audit held, "Checking key…" shows at once and the menu's top and the line's height are identical before and after the audit lands as `ok`, `unavailable`, a failed audit (→ unavailable) or `alarm` with a long reason (one line, in full on hover); the Security page's own line does the same |
| `empty-states.spec.ts` | One empty-state treatment (#1969) in BOTH skins: Blocked users, Saved and DM requests with nothing in them each show one `EmptyState` sentence, centred both ways in the pane (not a top-left line of body text), in the skin's muted ink |
| `link-previews.spec.ts` | Sender-generated link previews (#1987): a pasted link shows the loading card on the same frame then the card, × keeps that link unpreviewed for the draft, a typed link previews after the pause and the sent message keeps the card, sending while it loads sends at once with none, a received card opens the body link and one whose URL is not in the body is not drawn, the edit bar previews and an edit dropping the link drops the card, the setting off fetches nothing, strict network privacy shows the switch off and disabled with its note, a DM request shows only the bare link until accepted, an image link keeps its click-to-load unfurl with no card, and the Terminal look neither draws nor fetches. `LINK_PREVIEW_SHOTS=<dir>` writes review screenshots |
| `message-formatting.spec.ts` | Message formatting (#2142) in BOTH skins: bold, italic (both markers), underline, strikethrough and bold italic are `strong` / `em` / `u` / `s` elements with the markers gone and computed styles to match; `2*3*4` and `file_name_here` stay literal; escaped markers stay literal; a code block is a block of DM Mono with its text exactly as typed and no link, mention or style inside; a mention and a link inside bold stay a token and an `a.message-link`; the channel preview drops the markers; the pinned panel draws the same elements; copying a whole formatted body copies it as typed. `FORMATTING_SHOTS=<dir>` writes review screenshots |
| `pinned-links.spec.ts` | Links in the pinned list (#2127) in BOTH skins: a message pinned from its own menu shows its link in the panel as the same `a.message-link` the log draws (href, title, `dir="ltr"`, computed colour and underline equal to the log's), its resolved `@mention` token, and a click opens the system browser without navigating; Modern also draws the sender's preview card (thumbnail, opens the body link), Terminal draws none in either place; a pin sealed before previews existed still links its URL; `javascript:` / `ftp:` in a pin stay plain text. `PINNED_LINK_SHOTS=<dir>` writes review screenshots |
| `message-actions-clear.spec.ts` | Hover actions never cover the text (#2144), in BOTH skins, wide and narrow (<30rem) columns, left to right and right to left: the actions' box never meets the first line's box, the pointer lands on the text at the line's start, middle and end, and double-clicking the line's first and last word selects it while they show; the list's first row shows them unclipped, and keyboard focus reveals them clear of the text too. `MESSAGE_ACTIONS_SHOTS=<dir>` writes review screenshots |
| `terminal-message-line.spec.ts` | Terminal skin (#2130): a message is a shell line — name, `:` and text flow inline and wrapped text continues under the name (also right to left); pictures, files and reaction pills start on their own line at the name, with or without text; the reply preview sits above, hover actions stay clear of the text, a copied line reads `name: text` |
| `discord-forwarded.spec.ts` | Forwarded messages (#1180) in BOTH skins: messages a bridge bot forwards from Discord show the Discord author's name with the Discord tag (`[discord]` in Terminal) and a letter avatar, never the bot; the original time (with its date for a backfill from another day); hover text "Forwarded from Discord by <bot>" and the Discord handle; two Discord authors never share a run while one author's consecutive messages do; a Discord bot author also wears the Bot badge; a source edit shows "(edited)"; a reply quote and the composer's reply bar name the Discord author |
| `group-roles.spec.ts` | Group roles (#294), Modern: an admin's Roles page (a member gets no row), the built-in Admin role first; New role (the core normalizes the name and refuses `admin`, who may mention it is a radio list, its first people), a role's page (people with Remove and Add people, who may mention it saved on change, rename, Delete confirmed in place, no dialog); the Admin role's page (no name, no Delete, no Remove on yourself, its Add and Remove the members' role change, who may mention it changeable); the mention picker offers a role with its people count, and a role only admins may mention (`@admin` included) only to admins; a `@role` the viewer is in draws as their mention; New channel's secret picker chooses a role's people at once. Writes review screenshots beside the screens they mirror to `artifacts/group-roles/` |
| `slack-import.spec.ts` | Slack import (#1179) in BOTH skins: the page from Groups, the dry run of the fixture workspace (one block with no categories, purpose and topic as descriptions, each channel's message count, dates and files, the private channel called out, archived channels and DMs listed as not imported, emoji collisions and aliases, user groups listed only, people with emails, admins and rosters), nothing written by reading, Import builds the group in Slack's order and invites only the account that exists, a second run adds nothing and invites nobody twice, the message history imported channel by channel (totals, storage, visibility and coverage first; progress; unfetched files listed) and drawn as Slack authors with the Slack badge and reaction counts, archived channels on request, invites switched off, an unpacked folder and a failed import, the CSV sheet with emails. `POLLIS_SHOTS=<dir>` writes review screenshots |

First run needs the browsers once: `pnpm --filter @pollis/e2e exec playwright install chromium webkit` (WebKit runs only the specs its project in `playwright.config.js` names).

The rest of this document covers the WebDriver scenarios.

---

## WebDriver scenarios (real Tauri app)

Drives the **actual native desktop app** — the real WebKitGTK WebView inside the
Tauri shell, talking to the real Rust core over Tauri IPC — not the browser
build of the frontend.

Each scenario is a standalone script, sharing `lib/harness.js` for the
tauri-driver/WebKitWebDriver plumbing and run through one `pnpm e2e <scenario>`
entry point (see below):

| script | what it proves | needs DS? | needs Turso? |
|---|---|---|---|
| `smoke.js` | app launches, login screen renders | no | no |
| `clipboard-x11.js` | #1794: real app under `GDK_BACKEND=x11` on a private Xvfb, fake clipboard owner that never answers targets it doesn't offer (Steam); Ctrl+V leaves the page live, pastes text, and pastes 300 KB over INCR. Needs `Xvfb` | no | no |
| `taskbar-icon-linux.js` | #2262: the renderer's unread badge sync swaps the window icon on Linux: under `GDK_BACKEND=x11` the window's `_NET_WM_ICON` (what Cinnamon/MATE/Xfce panels draw) gains the red dot at unread and loses it at zero (read with `xprop`); `TASKBAR_ICON_BACKEND=wayland` runs the same calls under a headless Weston and checks they are harmless. Needs `xvfb-run`, `x11-utils`, `weston` | no | no |
| `window-repaint-linux.js` | the Linux window keeps its content while only a small box repaints (WebKitGTK 2.54 dropped the rest of a transparent webview) and its corners stay rounded; reads pixels off the X display. Run under `xvfb-run`; needs ImageMagick | no | no |
| `e2e.js` | full signup: email → OTP → secret key → PIN → app-ready | yes | yes (writable) |
| `invalid-otp.js` | a wrong OTP code is rejected with an inline error, doesn't advance | yes | yes (writable) |
| `restart-persistence.js` | single client; account survives a full app restart on the same data dir (no blank re-signup) | yes | yes (writable) |
| `two-client.js` | two isolated app instances; a message from A converges into B's UI | yes | yes (writable) |
| `two-client-dm-reply.js` | bidirectional 1:1 DM — B replies and A sees it (reverse leg of two-client) | yes | yes (writable) |
| `two-client-delete.js` | delete-for-everyone — after A's DM converges into B, A deletes it and B's already-delivered copy flips to "Message deleted" (E2EE redaction) | yes | yes (writable) |
| `two-client-link-preview.js` | link previews (#1987) — A's core builds a preview (real fetch) and B draws the card from the message; an edit to another link shows the new card in both windows; delete-for-everyone takes it in both; then B → A. Image-less pages, since this backend has no object storage | yes | yes (writable) |
| `two-client-channel.js` | A creates a group + text channel, invites B, B accepts, A posts, B receives | yes | yes (writable) |
| `two-client-secret-channel.js` | Secret channels (#2555), three clients: A makes a secret channel with B; B reads A's message; C, in the group but not the channel, never sees it; A adds C from the member page and C reads the next message; B leaves and the channel is gone for B. Linux only, like every scenario here (tauri-driver has no macOS WebDriver); runs in `e2e-two-client-channel.yml` after the public-channel scenario | yes | yes (writable) |
| `bots-real.js` | Bots (#1182) with the real `pollis-bot` binary as hosts: pair, install and approve the alerts App (#2007), webhook (bearer + HMAC), second host + revoke, reboot (`run --once`, `run`), group teardown deletes the bot. Needs `cargo build -p pollis-bot` | yes | yes (writable) |
| `bots-milestone.js` | The bots milestone (#2006): `pollis app new` → edit → `test` → `dev` (developer key approved, a member's `/ping` answered, live rebuild on save) → `build` → `run` (admin approves the hash), a widening update waits for re-approval, a non-widening one from the same source runs with no admin. Needs `cargo build -p pollis -p pollis-bot -p pollis-app-dev` and the SDK built (`sdk/ts`) | yes | yes (writable) |
| `voice-ptt-deafen.js` | push-to-talk + self-deafen (#849): deafen implies mute and undeafen restores the *prior* mute state; PTT-idle renders distinctly from muted | yes | yes (writable) + LiveKit + audio |
| `two-client-voice-channel.js` | A + B join a group voice channel, both see 2 participants, A leaves, B sees the drop | yes | yes (writable) + LiveKit + audio |
| `voice-removal-frame-keys.js` | A, B, C in a group voice call; A removes C mid-call. A and B rotate to the removal epoch's key, C's ring holds no current key, and C re-entering the room with its join-time token and keys gets only `MissingKey`/`DecryptionFailed` verdicts (#1850). Needs the app built with `--features pollis/e2e-hooks` | yes | yes (writable) + LiveKit + audio |
| `two-client-call.js` | two instances place + accept a real 1:1 call (B answers from the #1639 takeover); each sees the other in the call | yes | yes (writable) + LiveKit + audio |
| `two-client-camera.js` | two instances in a call; A turns its webcam on, B sees A's remote camera tile | yes | yes (writable) + LiveKit + audio + virtual camera |
| `two-client-screenshare.js` | two instances in a call; A shares its screen (X11/Xvfb capture), B sees A's remote screenshare tile | yes | yes (writable) + LiveKit + audio |

Every scenario runs through one entry point — `pnpm e2e <scenario>` (or `node
e2e/<scenario>.js` directly). There is deliberately **one** package.json script,
not one per scenario; the scenario list lives on disk (the `e2e/*.js` files).
`pnpm e2e` with no argument prints the available scenarios.

```bash
pnpm --filter @pollis/e2e e2e smoke        # or: node e2e/smoke.js       (fast, no deps)
pnpm --filter @pollis/e2e e2e e2e          # or: node e2e/e2e.js         (full signup flow)
pnpm --filter @pollis/e2e e2e invalid-otp  # or: node e2e/invalid-otp.js
pnpm --filter @pollis/e2e e2e restart-persistence       # account persists across restart (needs backend)
pnpm --filter @pollis/e2e e2e two-client   # or: node e2e/two-client.js  (needs backend up first)
pnpm --filter @pollis/e2e e2e two-client-dm-reply       # bidirectional DM (needs backend)
pnpm --filter @pollis/e2e e2e two-client-delete         # delete-for-everyone redaction (needs backend)
pnpm --filter @pollis/e2e e2e two-client-link-preview   # link-preview cards: send, edit, delete in both windows (needs backend)
pnpm --filter @pollis/e2e e2e two-client-channel        # group text-channel convergence (needs backend)
pnpm --filter @pollis/e2e e2e two-client-voice-channel  # group voice join/leave (needs backend + LiveKit + audio)
pnpm --filter @pollis/e2e e2e voice-removal-frame-keys  # removed member's frame keys (needs backend + LiveKit + audio; app built with --features pollis/e2e-hooks)
pnpm --filter @pollis/e2e e2e voice-ptt-deafen          # push-to-talk + deafen states (needs backend + LiveKit + audio)
pnpm --filter @pollis/e2e e2e two-client-call  # or: node e2e/two-client-call.js  (needs backend + LiveKit + audio up first)
pnpm --filter @pollis/e2e e2e two-client-camera  # or: node e2e/two-client-camera.js  (needs backend + LiveKit + audio + virtual camera up first)
pnpm --filter @pollis/e2e e2e two-client-screenshare  # or: node e2e/two-client-screenshare.js  (needs backend + LiveKit + audio up first)
```

`smoke.js` is the one to reach for in CI or as a quick "did I break launch"
check — `checkStoredSession()` (`frontend/src/App.tsx`) resolves the
logged-out path entirely from local Tauri commands (`getSession` /
`listKnownAccounts`), so it never touches the delivery service or Turso. The
other two need the local delivery service + a writable disposable Turso DB
(see Prerequisites below).

Proof screenshots land in `e2e/artifacts/` (`smoke-auth-screen.png`,
`01-auth-screen.png`, `99-app-ready.png`, `invalid-otp-error.png`); on failure
any script writes `FAIL.png` + `FAIL.html` and prints the testids that were
actually on screen.

## How it works

Each script stands up its own local stack (`smoke.js` skips the delivery
service entirely), then drives the app with raw `webdriverio` `remote()`
calls via helpers in `lib/harness.js` (`reap`, `waitPort`, `waitTestId`,
`clickTestId`, `typeCode`, `makeShot`, ...):

1. **Vite dev server** on `:5173`. The debug Tauri binary loads its UI from
   `devUrl` (Tauri only embeds the frontend in release builds — and even this
   repo's release profile keeps `devUrl`). Running the real dev server also sets
   `import.meta.env.DEV`, which skips the launch-time auto-updater gate in
   `App.tsx`. The script pre-warms Vite's lazy module transforms with `curl`
   (a plain Node request gets 404 from Vite 3) so the app's one-shot page load
   never hits a cold server.
2. **Local delivery service** (`pollis-delivery`) on `:8788` with
   `DEV_OTP=000000` and no `RESEND_API_KEY` — OTP email is skipped and the
   fixed code `000000` always verifies. Writes go to the disposable test DB.
3. **tauri-driver** (`:4444`) → **WebKitWebDriver** (`:4445`) → launches
   `target/debug/pollis` with: dev creds for R2/LiveKit, the **writable test
   DB** (`.env.test`) for Turso, `POLLIS_DELIVERY_URL` → the local DS, and —
   critically — `WEBKIT_DISABLE_COMPOSITING_MODE=1 GDK_BACKEND=x11`, same as
   `pnpm dev`. Without those, WebKitGTK compositing wedges the WebView on this
   setup: pages half-render and the screenshot endpoint hangs forever.

Nothing talks to prod. No OTP email is ever sent.

## Prerequisites (one-time)

- **System**: `WebKitWebDriver` (ships with webkit2gtk), a display, and
  `cargo install tauri-driver`.
- **Node**: `pnpm install` at the repo root. (webdriverio v8 — v9's undici
  client can't talk to tauri-driver.)
- **Binaries, built with a CLEAN environment**:

  ```bash
  env -u POLLIS_DELIVERY_URL -u TURSO_URL -u TURSO_TOKEN cargo build -p pollis -p pollis-delivery
  ```

  `smoke.js` only launches `target/debug/pollis` (no DS calls before the
  login screen renders), so `-p pollis` alone is enough for it. `e2e.js` and
  `invalid-otp.js` need `pollis-delivery` too.

  This matters: `pollis-core/src/config.rs` reads env with `option_env!`,
  which **bakes values in at compile time** and beats the runtime environment.
  A binary built with `.env.development` sourced has `api-dev.pollis.com`
  baked in and will silently ignore the local-DS override.

- **`.env.test`** — only needed for `e2e.js` / `invalid-otp.js` (`smoke.js`
  reads neither TURSO_URL nor POLLIS_DELIVERY_URL). Must point at a
  **writable, disposable** Turso DB with the
  schema applied. `.env.development`'s Turso token is read-only — signup fails
  on it — which is why all Turso access is redirected to the test DB.

  > **Schema bootstrap is a manual, one-time step** (see "Known limitation"
  > below). Note the Rust `flows` integration harness does **not** help here
  > as of `1a5199d` (2026-05-05) — it runs against an embedded local libsql
  > file, not `.env.test`'s real Turso, so running it does nothing for this
  > DB's schema. Use the CI migration runner directly instead:
  >
  > ```bash
  > set -a; . .env.test; set +a
  > bash scripts/db-apply.sh
  > ```
  >
  > It's idempotent (tracks applied versions in `schema_migrations`) and is
  > exactly what CI runs before tests. If a run fails with "duplicate column"
  > or similar on a migration `db-apply.sh` thinks is pending, the DB's
  > `schema_migrations` bookkeeping has drifted from its actual schema
  > (columns/tables applied by hand outside the script at some point) —
  > diagnose with a manual `SELECT sql FROM sqlite_master WHERE name = '…'`
  > against the DB before assuming the migration file itself is wrong.

The scripts still fall back to `.env.test` for a purely local run (see
Prerequisites), but the backend fixtures below are the supported path — they
apply the schema for you and run the DS, so you don't hand-provision anything.

## Automatic backend fixtures (`start-backend.sh` / `stop-backend.sh`)

`e2e/scripts/start-backend.sh` (M1 of #570) stands up the whole backend the
authenticated scripts need — no hand-provisioned Turso, no manual schema step:

1. a real **libsql server** (Turso `libsql-server` / sqld) on `127.0.0.1:8080`,
   in no-auth local mode (so `TURSO_TOKEN` is an ignored placeholder);
2. the **schema**, applied by the repo's real migration runner
   (`scripts/db-apply.sh` over `/v2/pipeline`) — the same thing prod CI runs, so
   there's no second copy of the migration logic to drift;
3. the **real `pollis-delivery` binary** on `127.0.0.1:8788` with
   `DEV_OTP=000000` and Resend disabled (same knobs as the in-process DS in
   `src-tauri/tests/flows/harness.rs`, just the shipped binary).

It then exports `TURSO_URL` / `TURSO_TOKEN` / `POLLIS_DELIVERY_URL` /
`R2_S3_ENDPOINT` / `R2_PUBLIC_URL` / `DEV_OTP` — to `$GITHUB_ENV` in CI and as
`export …` lines on stdout locally. When `POLLIS_DELIVERY_URL` is already set,
`e2e.js` / `invalid-otp.js` use that external DS instead of spawning their own.

Needs Docker (for the libsql image) + `jq`/`curl` (in `scripts/db-apply.sh`).
The R2 values are unreachable **placeholders**: signup never dials R2, but
`Config::from_env()` requires the vars to be present. Real object storage
(MinIO/R2) and LiveKit/media come in later milestones (M3), when a
media/attachment test actually needs them.

### Run the full authenticated flow locally

```bash
# Build both binaries with a CLEAN env (see Prerequisites — option_env! bakes
# compile-time values that would beat the runtime overrides otherwise):
env -u POLLIS_DELIVERY_URL -u TURSO_URL -u TURSO_TOKEN cargo build -p pollis -p pollis-delivery

# Bring up libsql + schema + the real DS, and pull its exported env into your shell:
eval "$(e2e/scripts/start-backend.sh)"

# Drive the app against that backend:
node e2e/e2e.js          # full signup -> app-ready
node e2e/invalid-otp.js  # wrong OTP is rejected

# Tear it all down (idempotent):
e2e/scripts/stop-backend.sh
```

## Two-client convergence (M2)

`two-client.js` (issue #570, M2) is the first **cross-client** test: it launches
**two** isolated real app instances against the **same** backend and proves a
message sent by client A shows up in client B's UI — MLS delivery through the
real renderer, not a unit test of the core.

Isolation is per client: each gets its own `tauri-driver` / `WebKitWebDriver`
port pair (A: `4444`/`4445`, B: `4446`/`4447` — `harness.clientPorts()`) and its
own `POLLIS_DATA_DIR` (separate local SQLite + MLS state + keystore). **One**
shared Vite dev server serves both webviews. The generalized
`harness.startClient({ index, appEnv })` spawns a client's driver + WebDriver
session; `harness.reap()` already pkills every `tauri-driver` / `WebKitWebDriver`
/ `pollis` regardless of port, so both clients are cleaned up.

Conversation path — **1:1 DM request → accept** (the fewest-step stable path):

1. A and B each sign up through the real UI (the same steps `e2e.js` proves).
2. A opens **New Message** and DMs B **by B's email** (`search_user_by_username`
   matches `username OR email`, and signup sets no username) → lands on the DM
   page, adding B to the DM's MLS group.
3. B polls its DMs list for the incoming request (a remote metadata read, not
   MLS-gated) and accepts it → lands on the DM page as a group member.
4. A sends a message carrying a distinctive random token.
5. B polls its message list until A's token text appears, re-opening the DM each
   round to re-fire the (5s-debounced) `ingest_dm_envelopes` pull — there's no
   LiveKit realtime hint in this fixture. Asserted; no fixed sleeps for
   correctness.

Unlike the single-client scripts, `two-client.js` **requires an external
delivery service** (`POLLIS_DELIVERY_URL` must be set) — it never self-spawns
one, because both clients must share exactly one backend. So bring the fixtures
up first:

```bash
# Build both binaries with a CLEAN env (option_env! bakes compile-time values):
env -u POLLIS_DELIVERY_URL -u TURSO_URL -u TURSO_TOKEN cargo build -p pollis -p pollis-delivery

# Bring up libsql + schema + the real DS, and pull its exported env into your shell:
eval "$(e2e/scripts/start-backend.sh)"

# Drive the two clients against that shared backend:
node e2e/two-client.js

# Tear it all down (idempotent):
e2e/scripts/stop-backend.sh
```

Proof screenshots: `two-client-A-ready.png`, `two-client-B-ready.png`,
`two-client-A-sent.png`, `two-client-B-received.png`. On failure it dumps
per-client `A-FAIL.png` / `A-FAIL.html` **and** `B-FAIL.png` / `B-FAIL.html`
(plus each side's on-screen testids) so CI artifacts show both clients.

CI: `.github/workflows/e2e-two-client.yml` (`workflow_dispatch`) wires it end to
end through the same M0/M1 pieces as `e2e-full.yml` — install deps → build
`pollis` + `pollis-delivery` → `start-backend.sh` → `pnpm e2e two-client` via the
`desktop-e2e` composite action → `stop-backend.sh` (`if: always()`).

## Two-client call — audio + LiveKit (M3a)

`two-client-call.js` (issue #570, M3a) is the first **media** test: it places a
real 1:1 **call** on top of an established DM and asserts both clients see each
other in the call. It reuses `two-client.js`'s signup + DM-establish
choreography verbatim, then:

1. A waits until it sees B online **and** accepted — the DM-header phone button
   (`dm-header-call`) only renders when `canCall` (1:1 && `otherAcceptedAt` &&
   `isOtherOnline`) is true. Presence flows from the shared DM LiveKit realtime
   room, so this doubles as proof the realtime path is up.
2. A clicks the phone → the Call page auto-joins the `call-<id>` LiveKit room and
   publishes the mic.
3. B accepts the incoming-call alert in its status bar
   (`status-bar-incoming-call-accept`, delivered over B's inbox realtime room).
4. Each side polls until it renders a `voice-tile-voice-<id>` for the **other**
   user (StageTile.tsx) — i.e. two distinct participants in a 1:1 call. Then A
   hangs up (`call-hang-up`).

Two extra fixtures make a real join possible headless, both idempotent and torn
down by `stop-backend.sh`:

- **`start-audio.sh`** — on a PulseAudio host (the CI runner): a headless
  PulseAudio daemon with a null sink (fake speaker) + a virtual source (fake
  mic), made the server defaults. **cpal**'s PulseAudio host (#1989) reaches it
  through `PULSE_SERVER` and opens them; an `/etc/asound.conf` also points
  ALSA's default PCM at it for cpal's ALSA fallback host. Without it
  `join_voice_channel` has no mic to open. It exports `PULSE_SERVER` /
  `PULSE_SINK` / `PULSE_SOURCE`. Needs `pulseaudio`, `pulseaudio-utils`,
  `libasound2-plugins` (in `install-system-deps.sh`).
  On a **PipeWire host** (a developer box) a test client must not open the
  host's *real* mic and speaker (that also flips a Bluetooth headset into its
  headset profile). There the script loads virtual nodes on the host PipeWire
  (`pollis_vspk_a/b`, `pollis_vmic_a/b` + `_src` remaps) and pins each client
  to its own: `POLLIS_E2E_PULSE_SINK_A/B` / `POLLIS_E2E_PULSE_SOURCE_A/B`
  (cpal's PulseAudio host honours `PULSE_SINK` / `PULSE_SOURCE` as the client's
  defaults, like libpulse) and a per-client `$XDG_CONFIG_HOME/alsa/asoundrc`
  pinning the `pipewire` PCM for the ALSA fallback (`POLLIS_E2E_XDG_A/B`).
  `startClient` in `lib/harness.js` gives client 0 / 1 the `_A` / `_B` values.
  Host defaults are never changed. While clients run, `pactl list
  source-outputs` must show no stream on a `bluez_input*` / `alsa_input*`
  source. `stop-backend.sh` unloads the nodes.
- **`start-livekit.sh`** — an ephemeral `livekit/livekit-server:v1.13.9` in
  `--dev` mode (dev key `devkey` / secret `secret`) on loopback under Docker
  `--network host`. It exports `LIVEKIT_URL` (the app dials it —
  `pollis-core/src/config.rs`) and `LIVEKIT_API_KEY` / `LIVEKIT_API_SECRET`
  (the DS mints room tokens with them — `pollis-delivery/src/broker.rs`).
  `start-backend.sh` forwards those to the `pollis-delivery` process.

Run it locally (build binaries with a **clean** env — see Prerequisites):

```bash
# Bring up virtual audio, LiveKit, and the backend, pulling their env into your shell:
eval "$(e2e/scripts/start-audio.sh)"
eval "$(e2e/scripts/start-livekit.sh)"
eval "$(e2e/scripts/start-backend.sh)"

# Drive the two clients placing + accepting a call:
node e2e/two-client-call.js

# Tear it all down (idempotent — stops the DS, both containers, and PulseAudio):
e2e/scripts/stop-backend.sh
```

Proof screenshots: `two-client-call-A-ready.png`, `two-client-call-B-ready.png`,
`two-client-call-A-can-call.png`, `two-client-call-B-incoming.png`,
`two-client-call-A-in-call.png`, `two-client-call-B-in-call.png`. On failure it
dumps per-client `A-FAIL.*` / `B-FAIL.*` (plus on-screen testids), same as
`two-client.js`.

CI: `.github/workflows/e2e-two-client-call.yml` (`workflow_dispatch`) — install
deps → build → `start-audio.sh` → `start-livekit.sh` → `start-backend.sh` →
`pnpm e2e two-client-call` via the `desktop-e2e` action → `stop-backend.sh`
(`if: always()`).

## Two-client camera — virtual webcam (M3b)

`two-client-camera.js` (issue #570, M3b) is the camera slice of the media
milestone, and directly validates the #568 camera-parity work end to end: it
reuses the M3a call choreography verbatim to get A + B into a connected call,
then A turns its **webcam** on and B asserts A's **remote camera tile** renders.

1. A + B sign up, A DMs B, B accepts, A places the call, B accepts — identical
   to `two-client-call.js`; both converge on two participants.
2. A clicks the camera toggle (`voice-bar-camera-button`, or the stage tray's
   `voice-tray-camera`). With exactly one camera on the runner (`/dev/video0` is
   the only node), `toggleCamera()` starts it directly — no picker — capturing
   the loopback device and publishing a `TrackSource::Camera` track into the
   call room.
3. Sanity on A: A's own local self-preview tile
   (`remote-video-tile-__local_camera_preview__`) mounts — proof A's
   capture+publish engaged, isolating an A-side capture failure from a B-side
   delivery one.
4. **ASSERT on B**: poll until A's remote camera tile renders — a
   `remote-video-tile-<trackKey>` element nested inside A's participant tile
   (`voice-tile-voice-<A>`), excluding the local-preview keys and excluding
   screenshare feeds (a screenshare tile also carries a `voice-tile-stream-stats-`
   badge; a camera face never does). On B a remote webcam lands in
   `appStore.cameraRemotes[identity]` → VoiceStage's `cameraTrackKey` →
   StageTile's `RemoteVideoTile` (`remote-video-tile-<trackKey>`, a `<canvas>` on
   the Tauri/WebKitGTK path), so the tile's presence proves A's camera track was
   published, subscribed by B, and mounted. Generous eventual timeout; no fixed
   sleeps for correctness. Then A turns the camera off and hangs up.

One extra fixture over M3a, idempotent and torn down by `stop-backend.sh`:

- **`start-camera.sh`** — loads the `v4l2loopback` kernel module to create a
  fixed capture node (`/dev/video0`) and feeds it a **moving** 1280x720 YUYV422
  test pattern (`ffmpeg`'s `testsrc`) at 30fps — a real, changing signal in a
  format the app's V4L2 path accepts directly (feeding YUYV means the loopback
  offers only YUYV, so the app deterministically takes its YUYV branch). It
  **verifies** `/dev/video0` exists after `modprobe` and that the capture side
  advertises a format, and **fails loudly** with the modprobe/dmesg error
  otherwise. Needs `v4l-utils` + `ffmpeg` (userspace) and the `v4l2loopback-dkms`
  module + kernel headers (all in `install-system-deps.sh`; the kernel-specific
  bits are best-effort there and retried at runtime by `start-camera.sh`).

  > **Known risk — v4l2loopback on hosted runners.** Loading a kernel module
  > (`modprobe`) requires the DKMS build to find `linux-headers-$(uname -r)` and
  > the runner to permit module loading. A GitHub-hosted `ubuntu-24.04` runner
  > **may not** allow this. When it can't, `start-camera.sh` fails at the
  > `modprobe`/`/dev/video0` check with a clear message rather than hanging — a
  > legitimate signal that this flow needs a **self-hosted runner**.

Run it locally (build binaries with a **clean** env — see Prerequisites):

```bash
# Bring up the virtual camera, virtual audio, LiveKit, and the backend:
eval "$(e2e/scripts/start-camera.sh)"
eval "$(e2e/scripts/start-audio.sh)"
eval "$(e2e/scripts/start-livekit.sh)"
eval "$(e2e/scripts/start-backend.sh)"

# Drive the two clients placing a call + turning the camera on:
node e2e/two-client-camera.js

# Tear it all down (idempotent — also kills the ffmpeg feeder + unloads v4l2loopback):
e2e/scripts/stop-backend.sh
```

Proof screenshots: `two-client-camera-A-ready.png`,
`two-client-camera-B-ready.png`, `two-client-camera-A-in-call.png`,
`two-client-camera-B-in-call.png`, `two-client-camera-A-camera-on.png`,
`two-client-camera-B-sees-camera.png`. On failure it dumps per-client `A-FAIL.*`
/ `B-FAIL.*` (plus on-screen testids), same as the other two-client scripts.

CI: `.github/workflows/e2e-two-client-camera.yml` — install deps → build →
`start-camera.sh` → `start-audio.sh` → `start-livekit.sh` → `start-backend.sh` →
`pnpm e2e two-client-camera` via the `desktop-e2e` action → `stop-backend.sh`
(`if: always()`). It carries a **temporary** `push:` trigger on the
`auto/e2e-two-client-camera` branch (marked REMOVE-before-merge) so the module
load can be validated in CI, since v4l2loopback can't run in the dev sandbox.

## Two-client screenshare — X11/Xvfb capture (M3c)

`two-client-screenshare.js` (issue #570, M3c) is the screenshare slice of the
media milestone — the **last** media slice, completing the #568
voice/video/screenshare surface. It reuses the M3a call choreography verbatim to
get A + B into a connected call, then A shares its **screen** and B asserts A's
**remote screenshare tile** renders.

1. A + B sign up, A DMs B, B accepts, A places the call, B accepts — identical
   to `two-client-call.js`; both converge on two participants.
2. A clicks the screenshare toggle (`voice-bar-screenshare-button`, or the stage
   tray's `voice-tray-screenshare`). On Linux `enumerate_screen_sources` returns
   an **empty** list (`start_unix.rs`), so the frontend's `toggleScreenShare`
   skips its in-app picker and calls `screenShareSession.start()` directly — the
   capture helper spawns, probes the session, and starts streaming.
   (The test keeps a defensive branch that selects the first display source if a
   picker ever does appear, but on Linux/X11 it never does.)
3. Sanity on A: A's own local self-preview tile
   (`remote-video-tile-__local_preview__`) mounts — proof A's capture+publish
   engaged, isolating an A-side capture failure from a B-side delivery one. This
   is where the test **fails loudly** if the share never starts.
4. **ASSERT on B**: poll until A's remote screenshare tile renders — a
   `remote-video-tile-<trackKey>` element nested inside A's participant tile
   (`voice-tile-voice-<A>`) that **also** carries a `voice-tile-stream-stats-<A>`
   res·fps badge. That badge is present on a **screenshare** tile
   (`StageTile.tsx`, `hasFeed && !preview`) and **absent** on a camera tile — the
   exact mirror-inverse of the M3b camera assertion (which excludes tiles with
   that badge), so the two stay unambiguous even now that both exist. On B a
   remote screenshare lands as `screenshareOf(p.video)` → VoiceStage's
   `streamTrackKey` → StageTile's `RemoteVideoTile`
   (`remote-video-tile-<trackKey>`, a `<canvas>` on the Tauri/WebKitGTK path), so
   the tile's presence with the badge proves A's screenshare track was published,
   subscribed by B, and mounted. Generous eventual timeout; no fixed sleeps for
   correctness. Then A stops the share and hangs up.

**No extra fixture over M3a.** Unlike the camera slice (which needs a
v4l2loopback `/dev/video0`), screenshare needs nothing but the Xvfb display the
`desktop-e2e` composite action already provides:

> **Linux screen capture is X11, not Wayland.** `pollis-capture-linux` has two
> backends (`src/linux.rs` `probe_backend`): **Wayland** →
> xdg-desktop-portal ScreenCast + PipeWire (needs a live compositor + portal
> backend — **not feasible headless**), and **X11** → xcb + MIT-SHM `XGetImage`
> on the **root window** (`src/x11.rs`, works under Xvfb). The probe routes on
> **session type**: an X11 session (or, headless, `$DISPLAY` set with no
> `$WAYLAND_DISPLAY`) selects `Backend::X11` and never touches the portal or the
> D-Bus session bus. Under `xvfb-run` there's a real X server and no Wayland, so
> the X11 branch is taken; the test additionally pins `XDG_SESSION_TYPE=x11` +
> `GDK_BACKEND=x11` on each app process (`appEnvFor`) to make that explicit. The
> app's own WebKitGTK window sits on that same Xvfb display, so the root grab is
> non-blank — there's real content to publish. The xcb libs (`libxcb1-dev`,
> `libxcb-shm0-dev`, `libxcb-randr0-dev`) are already in `install-system-deps.sh`
> for exactly this capture path.

Run it locally (build binaries with a **clean** env — see Prerequisites). Note a
local X11 desktop takes the same X11 root-capture path; on a Wayland desktop the
app would use the portal instead (a picker dialog appears), which the test's
defensive picker branch handles:

```bash
# Bring up virtual audio, LiveKit, and the backend (no camera fixture needed):
eval "$(e2e/scripts/start-audio.sh)"
eval "$(e2e/scripts/start-livekit.sh)"
eval "$(e2e/scripts/start-backend.sh)"

# Drive the two clients placing a call + A sharing its screen:
node e2e/two-client-screenshare.js

# Tear it all down (idempotent — stops the DS, both containers, and PulseAudio):
e2e/scripts/stop-backend.sh
```

Proof screenshots: `two-client-screenshare-A-ready.png`,
`two-client-screenshare-B-ready.png`, `two-client-screenshare-A-in-call.png`,
`two-client-screenshare-B-in-call.png`, `two-client-screenshare-A-sharing.png`,
`two-client-screenshare-B-sees-share.png`. On failure it dumps per-client
`A-FAIL.*` / `B-FAIL.*` (plus on-screen testids), same as the other two-client
scripts.

CI: `.github/workflows/e2e-two-client-screenshare.yml` — install deps → build →
`start-audio.sh` → `start-livekit.sh` → `start-backend.sh` →
`pnpm e2e two-client-screenshare` via the `desktop-e2e` action → `stop-backend.sh`
(`if: always()`). It carries a **temporary** `push:` trigger on the
`auto/e2e-two-client-screenshare` branch (marked REMOVE-before-merge) so the
headless X11 capture path can be validated in CI, since it can't run in the dev
sandbox.

## CI history — schema bootstrap used to be manual

Before M1, `e2e.js` / `invalid-otp.js` did **not** bring the test DB's schema up
themselves — they assumed a hand-applied schema, which is why only `smoke.js`
(no schema dependency) ran in CI. `start-backend.sh` closes that gap by running
`scripts/db-apply.sh` against a fresh libsql server, so both scripts now run in
CI via `.github/workflows/e2e-full.yml` (below). `smoke.js` remains the fast,
backend-free launch check.

## Gotchas encoded in these scripts (learned the hard way)

- **`.env.development` must not override the local fixture (local-only bug).**
  `appEnvFor` builds the app's env as `{ ...devEnv, ...process.env, <explicit
  overrides> }`. It **must** be that order (fixture wins) and it explicitly
  clears `LOG_DB_*`. `.env.development` sets `LIVEKIT_URL=wss://rtc.pollis.com`
  and a prod `LOG_DB_URL`; if those leak into the app it dials **prod** LiveKit
  (401 → realtime dead → the membership hint that triggers the Welcome poll never
  arrives) and reads Welcomes from the **prod** log DB (empty) — so nothing
  converges. This never bites CI (no `.env.development` there), which is why the
  two-client suite passed in CI but hung locally. If you add a new two-client
  script, copy `appEnvFor` verbatim.
- **The DS shares one libsql DB here** (`LOG_DB_*` unset → single-DB fallback),
  so `start-backend.sh` also applies `migrations-log/` (via
  `apply-log-migrations.py`) — without it the DS's Welcome upsert fails on a
  missing `ON CONFLICT` target and Welcomes silently never persist.

- **Clicks**: WebKitWebDriver's native `element.click()` doesn't reliably fire
  React handlers/form submits here; `clickTestId()` dispatches a DOM click via
  `execute()`. Text inputs work fine with `setValue` (real keystrokes).
- **OTP / PIN**: N separate `<input maxlength=1>` boxes with
  `aria-label="OTP digit K"`; the widget auto-advances and auto-submits.
- **Settle before first command**: the script pauses ~6s after session create
  so the initial Vite page load finishes before the first WebDriver query.
- **Screenshots are time-boxed** (25s race) — a wedged compositor hangs the
  endpoint; the run continues without the shot rather than dying.
- **Orphan reaping**: a run killed mid-session leaves tauri-driver /
  WebKitWebDriver / `pollis` / `pollis-delivery` / vite behind; the next
  session then fails with "Maximum number of active sessions" or a 4445 bind
  error. `e2e.js` reaps all of these on start and on teardown.
- Vite 3 binds IPv6 loopback only (`[::1]:5173`); port checks probe both
  families.
- **`smoke.js` still needs placeholder env vars**: `Config::from_env()`
  (`pollis-core/src/config.rs`) hard-requires `R2_S3_ENDPOINT` /
  `R2_PUBLIC_URL` to be present — baked in at compile time or set at runtime —
  or the app panics in its Tauri setup hook before any window opens. `smoke.js`
  supplies unreachable placeholders for these (`REQUIRED_PLACEHOLDERS`), since
  the login screen never dials either. `TURSO_URL` / `TURSO_TOKEN` were on this
  list until #987 removed them from the client's config entirely; the harnesses
  still export them for the DS's own use, and the app now ignores them.
  If `Config::from_env()` grows a new required field, `smoke.js` needs a
  matching placeholder or it starts failing for an unrelated reason.

## Run the environment locally

The whole system environment this suite needs (WebKitGTK, the media/audio libs
pollis-core links, the pinned Rust toolchain, `tauri-driver`, `meson`, `xvfb`)
is packaged as a reusable Docker image — `e2e/Dockerfile` — so you can run the
smoke on any plain Docker host without hand-installing WebKitGTK. This is the
**single definition of the environment**; CI (`e2e-smoke.yml`) and later
milestones (backend fixtures, two-client, media) extend the same image and the
same shared setup rather than redefining it.

It is a **build-environment** image: the source is *not* baked in — you mount
your checkout at run time, so one image works across branches without a rebuild.

```bash
# Build the image once (from the repo root):
docker build -f e2e/Dockerfile -t pollis-e2e .

# Run the smoke inside it, mounting the current checkout:
docker run --rm -v "$PWD":/work -w /work pollis-e2e bash -lc '
  pnpm install --frozen-lockfile &&
  cargo build -p pollis &&
  dbus-run-session -- xvfb-run --auto-servernum pnpm --filter @pollis/e2e e2e smoke
'
```

The image bakes the WebKit env gotchas (`WEBKIT_DISABLE_COMPOSITING_MODE=1`,
`GDK_BACKEND=x11`, `XDG_SESSION_TYPE=x11`), so a bare `docker run` inherits
them. The `dbus-run-session -- xvfb-run --auto-servernum …` prefix mirrors
exactly what CI does — it's the same wrapping the `desktop-e2e` composite
action applies (see below), so local and CI runs are byte-for-byte the same
environment.

Where the pieces live (all shared between the image and CI, so nothing is
duplicated):

| piece | file | used by |
|---|---|---|
| system deps (the apt list) | `e2e/scripts/install-system-deps.sh` | `e2e/Dockerfile` **and** the CI workflow |
| the whole build environment | `e2e/Dockerfile` | local Docker runs (and later milestones) |
| run-time wrapping (dbus + xvfb + orphan reaping) | `.github/actions/desktop-e2e/action.yml` | `e2e-smoke.yml` |

## CI

Every workflow here is `workflow_dispatch`-only: nothing in this directory runs
on a PR, push or schedule (#2022). `.github/workflows/e2e-browser.yml` runs the
Playwright UI specs, sharded four ways; the rest drive the WebDriver scenarios.

`.github/workflows/e2e-smoke.yml` runs `smoke.js` on Linux, triggered
manually (`workflow_dispatch`) — not on every push, since it needs a real
(virtual) display and a full `cargo build`, both slower than the rest of CI.
Trigger it from the Actions tab when you want a smoke check that the app
still launches. It installs the system deps via the shared
`e2e/scripts/install-system-deps.sh` (`webkit2gtk` + `webkit2gtk-driver` and
the media libs) and `tauri-driver`, then runs the smoke through the
`.github/actions/desktop-e2e` composite action, which wraps it in a dbus
session + `xvfb-run` and reaps orphan processes before and after.

`.github/workflows/e2e-full.yml` (issue #570, M1) runs the authenticated
scripts — `e2e.js` and `invalid-otp.js` — also `workflow_dispatch`-only. It
builds `pollis` **and** `pollis-delivery`, brings the backend up with
`e2e/scripts/start-backend.sh` (libsql + schema + real DS), runs both scripts
through the same `desktop-e2e` composite action, and tears the backend down in
an `if: always()` step. No nightly schedule (cost); trigger it from the Actions
tab when you want the full signup path exercised end-to-end.

Every two-client / single-client script has its own `workflow_dispatch`-only
workflow, all following one of two shapes above — backend-only (mirrors
`e2e-two-client.yml`) or media (adds `start-audio` + `start-livekit`, mirrors
`e2e-two-client-call.yml`):

| script | workflow | extra fixtures |
|---|---|---|
| `restart-persistence.js` | `e2e-restart-persistence.yml` | — |
| `two-client.js` | `e2e-two-client.yml` | — |
| `two-client-dm-reply.js` | `e2e-two-client-dm-reply.yml` | — |
| `two-client-delete.js` | `e2e-two-client-delete.yml` | — |
| `two-client-link-preview.js` | `e2e-two-client-link-preview.yml` | network to example.com/.org/.net |
| `two-client-channel.js` | `e2e-two-client-channel.yml` | — |
| `two-client-voice-channel.js` | `e2e-two-client-voice-channel.yml` | LiveKit + audio |
| `voice-removal-frame-keys.js` | `e2e-two-client-voice-channel.yml` (second step) | LiveKit + audio, `pollis/e2e-hooks` build |
| `two-client-call.js` | `e2e-two-client-call.yml` | LiveKit + audio |
| `two-client-camera.js` | `e2e-two-client-camera.yml` | LiveKit + audio + virtual camera |
| `two-client-screenshare.js` | `e2e-two-client-screenshare.yml` | LiveKit + audio (X11 capture) |
| `voice-channel-no-mic.js` | `e2e-voice-channel-no-mic.yml` | LiveKit + audio (`POLLIS_DISABLE_MIC=1`) |
| `vault-search-style.spec.ts` | Vault, search and chrome style in BOTH skins, asserted on COMPUTED styles rather than class strings: the vault composer draws one border and adds no padding of its own, the Chat/Media toggle is rounded, the empty state takes the skin's own face (and therefore differs between skins), both vault placeholders resolve to the same face/size/weight, hover highlights carry no non-zero background transition, a search hit renders custom emoji as an image instead of its `<:name:hash>` source, the search box is the shared `TextInput`, the sidebar has no Search Messages row, and the voice bar names nobody when the only identities present are your own devices |

None run automatically, by design (#2022): run the scenarios a change touches
locally before merging it, or dispatch them from the Actions tab, after
touching MLS delivery, DMs, the DS, or media.
