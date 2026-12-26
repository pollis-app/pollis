# Importing from Discord, Slack, Telegram and Matrix

> **Slack (#1179), Telegram (#2416) and Matrix (#2417) import ship on desktop. Discord moves through the Pollis-run relay instead** (#1180, `docs/discord-move.md`). Desktop's
> Groups menu, Cmd+K and `/groups/import` open the one import page: pick the source, then
> structure, then the message history (see "History: one path for every source"). The `import` cargo feature is in the desktop app's
> defaults; mobile and the CLI leave it off (an export is a file on a computer; the groups and
> messages it makes are ordinary, so mobile shows them). The DiscordChatExporter folder path is
> removed. A Discord server's review uses `pollis-import`'s planner (an ordinary dependency of
> `pollis-core`) over the structure the relay reads (`discord::snapshot::export_from_api`).

Bringing a community over from another chat platform: its **structure**, read from an
export the user made, and its message history where the reader keeps it (see "History: one path for every source"). Two sources,
one pipeline:

- **Discord** (#1180): the structure of a moving server (categories, channels in order,
  private channels), planned for the move's review; history moves through the relay.
- **Slack** (#1179): channels in Slack's order with purpose and topic, custom emoji, an
  invite plan with email invites, user groups listed, and every channel's messages as
  unclaimed messages, from the workspace export an admin
  downloads. See "Slack" below.

## Moving from Discord (#1180)

Contract and design: `docs/discord-move.md`. Pollis runs the relay (`pollis-discord-relay/`),
which writes into the group through the DS, sealed to the group's ingest key ring
(`pollis-core/src/commands/discord_move/keys.rs`, modelled on the file key ring, hybrid
X25519 + ML-KEM-768), and reads nothing. Members' devices fetch the records
(`discord_move/ingest.rs`) and store them as messages from `discord-import`, with their origin,
under their original time; backfill is quiet. Claims prove server membership, admit the member
through the group's Discord-gated invite and make server managers admins. Discord pins become
Pollis pins: the relay writes each pin or unpin as a sealed `pin` record the DS keeps apart
(`ingest_pin`), and an admin's device (a secret channel's members, for its pins) applies it once
through `/v1/pins/*` with `ingest_pin_id` (`discord_move/pins.rs`; `docs/discord-move.md` →
"Pins"). Discord reactions come across as counts: the relay writes a sealed `reactions` snapshot
per message (backfill, and live after `MESSAGE_REACTION_*`), the DS keeps the newest per message on
a stream of its own (`ingest_reaction`), every member's device reads it into `imported_reaction`
(`discord_move/reactions.rs`), and `get_reactions_for_messages` adds the counts to the Pollis
reactions, one pill per emoji (`Reaction.imported`; `docs/discord-move.md` → "Reactions").
Each record carries its author's server profile (name and a picture stored as a shared
object); devices keep the newest per author (`ingest_author`, `discord_move/profiles.rs`) and draw
every message of theirs with it. A claim or an assignment owes the linked member one alias update
from that profile, which their own device applies (`discord_alias_owed`, `discord_move/alias.rs`;
`docs/discord-move.md` → "Imported authors", "Alias from Discord"). A claim's signed guild proof
carries the claimer's own server profile (`GuildProof::profile`), kept like a record's, so a
claimer with no imported messages gets the alias too.

- **Mobile** (`mobile/`, same commands over the bridge): Group settings → Bring in history
  (`app/group/history.tsx`) shows only Discord's section, while `move_sources` lists it live: Slack,
  Telegram and Matrix import an export file with the on-device importer, which only desktop has,
  so mobile does not offer them (#2545). New group's "See how" asks for no name
  (`discord_move_begin_new_group`; the DS renames the group to the server's name at link time).
  Discord opens `app/group/discord-move.tsx`, one page over `discord_move_status` (start, linking
  with Copy link, the review as paired rows of channel and switch, then a "Goes to" select that
  opens a radio target sheet, the count under "From <server>", the progress card with Finish move
  as the primary, Remind under it and "Undo the move" apart, finished). Discord's own pages (Add
  to server, Connect Discord) open with `Linking.openURL` (the Discord app if it takes the link,
  else the default browser; never a sign-in sheet), with Copy link. The move learns it is linked
  from `discord_move_complete({params: {}})`, called on each status read while `linking` (the
  room packet `discord_move_status` and every foreground return re-read it); a claim is collected
  with `discord_claim_pickup` on every foreground return, Check again, and the relay page's
  `pollis://discord-claim?n=<nonce>` link. `pollis://discord-move` still lands
  (`app/discord-move.tsx`, finished once by `lib/finishOnce.ts`) but is never the only road. Members get the Connect Discord prompt
  above a moved group's channels, Account → Connected accounts, the invite landing's Connect
  Discord / Ask an admin for a Discord-gated link, the member list's "From Discord, not claimed"
  section with an admin's Assign sheet, and the "from Discord" / "not on Pollis" tags
  (`lib/messageOrigin.ts`, `lib/discordClaim.ts`, byte copies of desktop's). Pure rules:
  `lib/discordMove.ts`, `tests/discord-move.test.ts`. Device tier: `.maestro/flows/discord-move.yaml`
  (the admin path through the dev relay's "Add Test Server" stand-in) and
  `scripts/maestro-discord-move.sh` (`discord_move_peer`: prompt, invite landing, claim through
  the test sign-in page, labels, assign, progress card).

- **Claiming** (#2465, `pollis-core/src/commands/discord_claim.rs`, relay `worker/claim.ts`): a
  member presses "Claim your messages" on a forwarded Discord message. The device picks a secret
  `r`, computes `n = SHA-256("pollis-claim-v1", len‖group, len‖user, len‖r)` and opens the
  relay's `GET /claim/start?n=…&ret=…`, which sends the browser to Discord's sign-in with
  `identify` only. The shared `/oauth/callback` (a `state` of `claim.<n>.<ret>`) reads
  `/users/@me`, drops the token, and returns `<payload>.<sig>`: Ed25519 over
  `"pollis-discord-claim-attestation-v1\0" ‖ {v, kid, discord_user_id, n, iat}`. Both apps
  (#2545) start with `ret=page-<h>`, `h = SHA-256(p)`, `p = SHA-256("pollis-claim-pickup-v1\0" ‖ r)`:
  the browser (any browser, the Discord app, another device from a copied link) ends on the
  relay's result page with an "Open Pollis" link (`pollis://discord-claim?n=<n>`), and the
  attestation waits up to 15 minutes in a `ClaimPickup` object keyed by `n`, handed once to
  `POST /claim/pickup {n, p}` (`discord_claim_pickup`, on focus / foreground / the link). Builds
  before #2545 (`ret=app`, or a loopback port) still get the redirect. The relay keeps no
  account or group, and the pickup only that briefly; its only limit is one global counter a
  minute (`CLAIMS_PER_MINUTE`). The device posts the
  attestation and `r` as a `0xFB` **claim control frame** (no message row anywhere; clients from
  before claims drop it at the UTF-8 check). Every client keeps a record only when the
  signature verifies against `CLAIM_KEYS` (prod clients accept only prod keys) and `n`
  recomputes from the group, the MLS author and `r` (`discord_claim_record`, local schema);
  on read the earliest unrevoked claim per Discord id (by the signed `iat`) is accepted.
  `discord_claim_withdraw` posts an `unclaim` (own claim) or an admin's `revoke`. Accepted
  claims show the member's name and avatar on that id's forwarded messages, with the Discord
  badge kept. A member who joins later sees a claim only if it reaches their device (claims
  are group messages like any other).
- **Opening Discord, naming, posts and files** (#2545): every Discord step opens with the OS
  (system browser, or the Discord app when it takes the link; iOS's Discord app does not take
  an authorize link with `response_type`, so that one is Safari), never an app-owned window,
  with "Copy link" beside it. Begin sends `return: "page"`: Add to server ends on the relay's
  result page, the relay reports a failure to the DS (`/v1/relay/link-error`, the status's
  `link_error`), and the app reads the outcome with `discord_move_complete(groupId, {})` on the
  status event, focus / foreground, or the `pollis://discord-move` link. New group's "see how"
  calls `discord_move_begin_new_group`: the group takes the server's name at bind
  (`discord_move_name_owed`, migration `000071`; `pollis_api::directory::unique_group_name`:
  refused characters dropped, ` 2`, ` 3`, … when another group's name has its slug). The bot
  posts once, in one channel (`worker/guild-channels.ts`: the public `general`, else the first
  public text channel in Discord's order), for the invite, each reminder and the closing post;
  the invite text has line breaks and numbered steps. Files: the relay's CDN download built its
  Request with `redirect: "error"`, which workerd refuses, so every real file was named missing;
  it is `"manual"` now (a redirect is a failed download), run in workerd by
  `worker-tests/workerd-files.test.ts`. Outcomes are counted per move (`meta.file_outcomes`) and
  over all moves (`DiscordApi` `file_outcomes`), counts only. A live move's missed files come
  in by a re-fetch (`/v1/moves/refetch`, asked once per run by an admin's device): edits whose
  `files` the app merges into the message (words and edit time kept; older apps see a plain
  edit that keeps every file's line); a later Discord edit passes those files' references on
  to the message on the DS.
- **Visibility:** backfilled messages are ordinary bot posts, so a member who joins later
  doesn't see them unless history is copied to them (deliberate; said on the page and in the
  guide).
- **Files** (#2462): the relay passes each attachment's signed `cdn.discordapp.com` link on a
  pull (never stores it); the App downloads it with `fetch-file` (egress `cdn.discordapp.com`)
  and posts with `post-forwarded-files`, which the bot runtime sends through the member upload
  path (`send_imported_message`: outbox first, then a shared deduplicated object). Over 104 MiB or
  a failed download: the old name-and-size line. A run copies at most 30 files / 416 MiB and
  holds later messages back past that. Gateway edits carry the files the message still has
  (names and sizes); the App passes them all as `keep` to `edit-forwarded-files`; the runtime
  keeps the ones the message carries, writes the line of any it never carried (a failed or
  oversized file, `origin::file_line`), and the confirmed edit releases the removed files'
  references (`edit_outbox::confirm_edit_on`). A file the DS refuses for good never loses the
  message: `messages::send_forward_with_files` (and `resend_rejected_forwards`, run when a bot
  job opens its store) discards the rejected row and sends it again under the same id without
  its files, with their lines.
- **Not forwarded:** reactions and
  replies back to Discord, threads' own history beyond what lands in a forwarded channel.

## Pipeline

```
export folder ──read──▶ model::Export ──plan──▶ plan::ImportPlan ──apply──▶ device-signed DS calls
 (pollis-import: pure, no network, no keys)                     (pollis-core::commands::import)
```

- **Read**: one reader per source, each producing the same `model::Export`
  (`pollis_import::read_export(SourceKind, path)`). Readers only read; they never plan.
  Discord has no file reader: `pollis-import/src/discord/snapshot.rs` turns Discord's REST
  responses (from the relay) into the model for a move's review. Slack (`pollis-import/src/slack/`): see
  "Slack" below.
- **Model** (`model.rs`): source-neutral. Holds what the source said; renaming and
  dropping are the plan's decisions, so the plan can report them.
- **Plan** (`plan.rs`): deterministic (same export, same target state, same plan). Its
  options describe what the target group already holds, and everything already there is
  marked `exists`; that is what makes a re-run idempotent. Everything it says to a person
  is structured (`Note`, `ChannelNote`, `EmojiNote`, `SkipReason`, `Permission`) so each
  app renders it in the reader's language.
- **Report** (`report.rs`): English text for the CLI, and the invite sheet (CSV, cells
  quoted and formula characters defused). The desktop page renders the plan natively.
- **Apply** (`pollis-core/src/commands/import.rs`): `import_preview` and `import_apply`,
  taking the source (`"discord"` / `"slack"`). Everything after the read is source-neutral.
  See "Apply" below.
- **CLI**: `cargo run -p pollis-import -- plan [--slack] <export> [--json | --sheet]
  [--include-archived]` (a `.zip` implies `--slack`). Read-only.

## Input

Discord: the relay reads `GET /guilds/{id}` and `GET /guilds/{id}/channels` with the bot and
passes them to the admin's device for the review (`discord::snapshot::export_from_api`); the
fixture `pollis-import/tests/fixtures/dragons-den/discord-guild.json` holds the same responses
(plus members) for the planner's tests (`export_from_snapshot`). Slack, Telegram and Matrix: see
their sections.

## Mapping (implemented)

| Discord | Pollis | Rule |
|---|---|---|
| Guild | group | name fitted to `pollis_api::profile::is_valid_display_name`; icon re-encoded like a profile picture into `group-icons/<group>/<sha>` (new group only) |
| Category | channel category (#2031) | in Discord's order (position, then creation); every category, empty ones too with a snapshot; names fitted like group names, duplicates suffixed ` (2)` |
| Text, announcement, forum, media | channel | announcement and forum noted; topic → description |
| Voice, stage | channel | one channel kind (#2557): an ordinary channel with the same name and place; the text posted in its chat imports like any channel's |
| Channel order | kept | uncategorised block first, then each category's; text-like before voice-like (as Discord draws a category), each by position, then creation. Without a snapshot, creation order |
| Thread | not imported | history only; counted under its parent |
| DM / group DM | not imported | reported |
| Custom emoji | group emoji | collision policy below; image through the shared `upload_group_emoji` re-encode (48 KiB, WebP or GIF) |
| Roles | member / admin | `ADMINISTRATOR` or `MANAGE_GUILD` → admin; `@everyone` → member; a bot's managed role and every other role are dropped and listed with how many hold them. Without a snapshot no permission is known, so nobody maps to admin |
| Per-channel overwrites | none | every one listed under its channel (target, allowed and denied permissions); a channel whose `@everyone` overwrite denies `VIEW_CHANNEL` is flagged **private on Discord, visible to every Pollis member** |
| Members | an invite plan | Discord exposes no emails, so no invite is sent: one invite link plus the sheet (username, display name, admin or member, Discord roles, channels they wrote in) |

**Shortcode policy** (`shortcode.rs`, shared by every source): lower-case, map other
characters to `_`, collapse and trim `_`, cut to 32; under 2 characters is skipped and
reported; a taken name (earlier in the import, or already in the group) gets the first
free `_2`, `_3`, ... within 32. Most-used emoji are fitted first, so the popular one keeps
the plain name. `shortcode_is_valid` and `is_valid_display_name` live in `pollis-api`.
`claim_existing` picks which of the group's shortcodes a source emoji takes when the group
already holds its picture (its own name or that name with a suffix first). The Discord move
(`commands::discord_move::emoji`, #1180) uses the same policy for a moving server's emoji:
`docs/discord-move.md` → "Custom emoji".

## Slack

**The workspace export is the primary path.** A workspace admin downloads it from Slack's
admin pages (Settings, Import/Export Data, Export) as a ZIP; no token and no app install.
The page takes the ZIP as downloaded or the folder it unpacks to (`slack/archive.rs`:
reads are bounded, ZIP entry names are only ever looked up, never joined onto a path we
write; images inside a ZIP are copied to a temp cache under hashed names for the upload).

```
channels.json        public channels (name, purpose, topic, is_archived, is_general, members)
groups.json          private channels (exports that include them)
users.json           name, profile.display_name/real_name/email, is_admin/is_owner, deleted, is_bot
dms.json, mpims.json reported as not imported
<channel>/<day>.json messages: text (mrkdwn converted), threads, edits, pins, reactions, files (#1179)
```

A standard export has no custom emoji, no user groups and no workspace name, so the
**workspace snapshot** sits beside it (in the folder or the ZIP):

```
slack-workspace.json { "team": team.info → team, "emoji": emoji.list → emoji,
                       "usergroups": usergroups.list → usergroups (include_users) }
emoji/<name>.png|gif|jpg|jpeg|webp   (optional)
icon.png|jpg|gif|webp                (optional)
```

Without it the group is named from the download's file name ("Northwind Studio Slack
export Jan 1 2021 - Nov 18 2026.zip" → "Northwind Studio") and the plan says so. Underscores
count as spaces and a leading 8-hex-digit `xxxxxxxx-` upload prefix is dropped
("79e62724-Northwind_Studio_Slack_export_….zip" → "Northwind Studio"); a name without
" Slack export " is used whole. `users.json` carries the team's id but never its name.

| Slack | Pollis | Rule |
|---|---|---|
| Workspace | one group | name from the snapshot, else the file name; icon from the snapshot |
| Channel | text channel | no categories; Slack's sidebar order: the default channel (`is_general`) first, then alphabetical |
| Purpose, topic | description | purpose, then the topic on a second line when it differs |
| `is_private` / `groups.json` | channel, flagged | **private on Slack, visible to every Pollis member** |
| `is_archived` | skipped by default | listed with the reason; `include_archived` brings them, marked |
| DM, group DM | not imported | listed |
| Custom emoji | group emoji | the shared shortcode policy (`party-parrot` and `party_parrot` → `:party_parrot:` and `:party_parrot_2:`, the more used one keeping the plain name; at equal use, a name that is already valid keeps it) |
| `alias:other` | its own shortcode for the target's picture | an alias of a standard emoji, or of one not imported, is skipped and reported |
| Admins, owners | "make admin" on the sheet | the primary owner is the owner |
| Members | an invite plan | per-person roster from channel `members`; emails on the sheet; with `invite_by_email`, an ordinary group invite to every email that belongs to a Pollis account |
| Deactivated accounts | left out | never invited, dropped from user groups |
| Bots, apps, Slackbot | listed apart | never invited |
| User groups | listed only | no mention tags yet (#294) |

**Email invites** go through `groups::invite_to_group` (the core of `send_group_invite`),
one per planned email; the DS resolves the email. An email with no account (or one the
DS declines to resolve) is "no account": that person joins through the invite link,
listed by name on the result. A re-run answers "already invited" or "already a member",
so nobody is invited twice. The admin's own email answers "you". Nothing is invited
unless the admin leaves the page's switch on, and nobody joins until they accept.

## History: one path for every source

After the structure, each channel's messages are posted into its Pollis channel by the admin's
device, as **unclaimed** messages: the ordinary durable send (`messages::send_imported_message`,
the outbox, MLS), with a `MessageOrigin` in the `0xFA` trailer naming the source. One poster,
`commands/import/history.rs` (`import_channel_history`), serves every source whose reader keeps
message content (`SourceKind::imports_history`: Slack, Telegram, Matrix). Readers stay per source under
`pollis-import/src/<source>/`; everything after the shared model is source-neutral.

- **Batches**: one channel, `limit` messages per call; the page loops channels and batches with
  progress and Stop. The export is read once and cached by path, size and mtime.
- **Posting order**: the channel's messages and those of its thread channels (a source that
  exports a thread as its own `ChannelKind::Thread` channel, whose id is the root's), oldest
  first by (time, source id), so a reply's original and a thread's root always come first. Only
  messages with text or files whose id is valid for the source (`is_source_id`) are posted.
- **Idempotent and resumable.** The cursor is per channel, `"<sent_at_ms>:<source id>"` of the
  last handled message, in the local `kv` table
  (`import_history_cursor:<source>:<group>:<channel>`). Each message's Pollis id is a ULID with
  the source time and 80 bits of `SHA-256(source, group, channel, source id)`, so a message posted
  just before a stop (cursor not moved), or posted by another of the admin's devices and since
  received here, is found already sent (`already_posted`), never posted twice. A failed post
  stops the batch with the cursor before it; the next call retries it.
- **Replies and threads**: `model::Message` carries `reply_to` (a reply link) and `thread_root`
  (a thread kept inline in its channel, Slack's `thread_ts`). A reply links to its original's
  derived id, a thread reply goes under its root's; both only when that message is in the
  channel's line. The origin keeps the source ids as `reply_to` / `thread_parent`.
- **Pins**: `pin_message` for every pinned message handled, posted now or earlier (pinning is
  idempotent). **Reactions**: read-only counts in the origin, drawn beside the message's Pollis
  reactions (desktop and mobile `OriginReactions`).
- **Files**: from the export when it holds them (`Media::Local`, or `Media::InArchive` for a
  ZIP entry); for a source whose exports carry links (`SourceKind::fetches_file_links`: Slack), fetched only over https from that source's own hosts
  (`allowed_file_url`: `slack.com`, `slack-edge.com`, `slack-files.com`, redirects too). Bounded
  by `R2_MEDIA_MAX_BYTES` (and four of them per message), then sent as ordinary attachments
  (sealed under the group's file key ring, #1382; deduplicated, #2109). An HTML answer (Slack's
  sign-in page for an expired link) is a failure. Each file not brought is named in the
  message's text (`[file not imported: name]`) and on the channel's report
  (`import_history_missing:`, up to 2000 listed): `not_in_export`, `link_failed`, `too_large`,
  `not_allowed_host`.
- **Origin** (`pollis-app-manifest/src/origin.rs`): one schema for every source. `source` from
  `ORIGIN_SOURCES`; `author_id` / `message_id` / `reply_to` / `thread_parent` checked by the
  source's own id rules (`is_source_id(source, IdKind, id)`; Discord digits, Slack `[A-Z0-9]`
  user ids and `ts` message ids); an author id that fails its rule becomes the source's
  "unknown" id, a missing name "<Source> user". `reactions`: at most 12 `{name, count}`, names up
  to 48 characters (a standard emoji as itself through the renderer's shortcode table, else the
  custom name), most chosen first. `fit_to_bound` sheds the least-chosen counts (then the links)
  until the trailer fits `MAX_ORIGIN_JSON_BYTES`, which a receiver enforces. A client that
  predates a source drops its origin and shows the importer's name.
- **Visibility**: ordinary messages, so members who join later see them only through a history
  copy (#1735); the page says so, and which channels the export covers.

### Slack specifics (#1179)

- **Reader** (`slack/export.rs`, `slack/mrkdwn.rs`): every message a person or bot wrote
  (`CONTENT_SUBTYPES`; joins, renames, pins and topics are notices), once per `ts` (a broadcast
  reply in two day files is kept from the first). Text from Slack's markup: `<@U…>` → `@name`,
  `<#C…>` → `#channel`, `<!here>` → `@here`, `<url|label>` → `label (url)`, `*b*` → `**b**`,
  `~s~` → `~~s~~`, entities decoded, code untouched. `edited.ts`, `thread_ts` (as
  `thread_root`), `pinned_to`, reactions (skin tones folded), files (`url_private_download`, else
  `url_private`; none for `tombstone` / `hidden_by_limit`). A bot that posts without a user
  (`bot_message`) becomes a person from `bot_profile.name` or `username`.
- **Emoji in text**: custom `:name:` becomes the group's `<:code:hash>` token, standard `:tada:`
  the emoji, a skin tone is dropped. Only Slack's text is rewritten this way.
- A reply broadcast to the channel is one message, in the thread.
- **Not imported**: DMs and group DMs, canvases, lists, huddles, workflows, Slack Connect.

### Telegram specifics (#2416)

**The Telegram Desktop export is the only path.** Any member of the group exports it in Telegram
Desktop (the group, ⋮, Export chat history, Machine-readable JSON, the media types and a size
limit); a Pollis admin picks the folder (or its `result.json`) on the import page. Pollis never
holds a Telegram credential. Schema: <https://core.telegram.org/import-export>.

```
result.json        the chat: name, type, id, messages (each read one at a time)
photos/, files/, …  the media chosen, by relative path from each message
```

- **Reader** (`pollis-import/src/telegram/`): `result.json` is walked with a serde visitor and
  `messages` read element by element, so a JSON of hundreds of MB never becomes one tree; media is
  only stat'ed. Every field is read by name and unknown ones ignored; a message without an `id` or
  `date_unixtime` is counted and skipped. A path that leaves the export folder is never followed.
  Refused: channels (broadcasts), one-to-one chats and whole-account exports.
- **Mapping:** the group becomes one Pollis group; a group with Topics gets a `general` channel
  (the General topic) and one channel per `topic_created`, in creation order (a `topic_edit`
  renames it); without Topics, `general` alone. Text entities become Pollis formatting (bold,
  italic, underline, strike, code, pre; a link with its own text keeps the address after it;
  spoilers and quotes as plain text), plain text is escaped (`pollis_import::text::escape`, shared
  with the poster). Polls, places, contacts and games become a plain-text summary, a forward says
  "Forwarded from …", a still sticker is its image and an animated one its emoji. `pin_message`
  pins its target. Every other service message is counted as a system message and not posted. A
  file the export left out (Telegram writes a bracketed sentence in place of its path) is counted
  in the history step's dry run and posted as a line naming it (`not_in_export`).
- **Ids:** the origin's `author_id` is the `from_id` digits, `message_id` the message id; both
  follow the digits rule Discord uses. Reply links (`reply_to_message_id`) stay inside the topic's
  channel; Telegram has no inline threads (`thread_root` is never set).
- **Not imported:** membership (an invite link and the people list, as for Discord), group photo,
  claiming and live forwarding (later tickets of #2415).
- **Assumptions to check against a real export of a group with Topics:** a message's topic is a
  `topic_id` / `message_thread_id` / `reply_to_top_message_id` / `thread_id` field if one exists,
  else the topic of the message it replies to (Telegram threads a topic's messages under its
  `topic_created` message), else General; reactions as a `reactions` list of `{type, emoji |
  document_id, count}`; any bracketed path value is a file left out; unpins are not exported, so a
  pin that was later removed is imported.
- Tests: `pollis-import/tests/telegram_fixture.rs` (fixtures `telegram-forum`, `telegram-plain`,
  plus a 50 000-message streamed export), `src-tauri/tests/flows/telegram_import.rs` (structure,
  then the shared poster: posted to a member, reply link, missing file, a lost cursor posts
  nothing twice), Playwright `e2e/telegram-import.spec.ts` (preview fixture from
  `e2e/fixtures/gen_telegram_import_preview.mjs`).

### Matrix specifics (#2417)

**Element's room export is the input.** Room info → Export chat → JSON, "From the
beginning", "Include attachments" (1 MB to 8 GB). One room per export, so a space is several;
the reader (`pollis-import/src/matrix/`) takes one export or a folder of them and makes one
`Export` with a channel per room (the folder's name names the group; one room names it after
itself). On the import page an admin picks one export (`.zip` or `.json`) or a folder of them;
the CLI takes several paths: `pollis-import plan --matrix <export>...`.

```
<name>.json                 no attachments
<name>.zip → <name>/export.json + images|videos|audio|files|stickers/<event id, alphanumerics only><.ext>
export.json { room_name, room_creator, topic, export_date, exported_by, messages: [Matrix events] }
```

Events are plain Matrix events as Element's `getEffectiveEvent()` writes them: decrypted
where the exporting device held the keys. ZIP entries are only ever looked up (`Media::InArchive`),
and the shared poster copies a file out of the ZIP into a temporary file only while the outbox
stores it (`matrix::copy_archived`, bounded at `R2_MEDIA_MAX_BYTES`); the reader never unpacks
anything. No Matrix SDK: `serde_json` and `zip`.

| Matrix | Pollis | Rule |
|---|---|---|
| Room | text channel | name and topic; invite-only rooms (`m.room.join_rules`) flagged private |
| `m.room.message` text, notice, emote | message with a `matrix` origin | `@name:server` author id, display name from the latest `m.room.member`, event id, time |
| `formatted_body` (HTML) | Pollis formatting | `matrix/html.rs`: b/strong, i/em, u, del/s, code, pre (fence with language), links as `text (url)` (http, https, mailto only), `matrix.to` person links as `@name`, lists, quotes, headings as bold; `mx-reply`, script and style dropped; every other tag dropped, its text kept and escaped. Plain bodies are escaped so they show as typed |
| Edit (`m.replace`) | the latest text, `edited_at` | Element writes the latest text already (edit time from the bundled `unsigned.m.relations.m.replace`); a separate `m.replace` by the original's sender applies, anyone else's is ignored |
| Reply (`m.in_reply_to`) | reply link | the fallback quote is stripped |
| Thread (`m.thread`) | Pollis thread on its root | a thread channel whose id is the root event's (the poster's thread-channel rule); an `is_falling_back` reply is not a reply |
| Reaction (`m.annotation`) | origin `reactions`, read-only counts | one per person per key; a redacted reaction is gone; the bundled aggregation where present. Element's exporter writes no `m.reaction` events (they have no tile), so most exports carry none |
| Redacted message | skipped | `unsigned.redacted_because` or an `m.room.redaction` |
| `m.room.encrypted`, `m.bad.encrypted` | skipped, counted | `Note::Undecryptable`, per channel in the report |
| Image, file, audio, video, sticker | attachment | from the export; one the export left out (its size limit) is `Note::FilesNotInExport` in the dry run and a named line (`not_in_export`) when posted |
| Poll | text | "Poll: question" and its answers |
| `m.room.pinned_events` | Pollis pins | the last one in the export, if any |
| Power level 100 | "make admin" on the sheet | |
| Membership and other state | notices, counted | never imported |

- Ids: the origin's `author_id` must be a Matrix user id (`@…:…`), `message_id`, `reply_to` and
  `thread_parent` any Matrix id of up to 255 printable bytes (`is_source_id("matrix", …)`).
- Tests: `pollis-import/tests/matrix_fixture.rs` over `tests/fixtures/matrix` (regenerate with
  `tests/fixtures/gen_matrix.py`): two Element room exports in Element's event shapes, one
  `.json` and one unpacked ZIP (also read zipped, with an entry that tries to climb out).
  `src-tauri/tests/flows/matrix_import.rs`: structure, then the shared poster in batches: a second
  member receives every message with its origin, replies, the thread, the pin and the files; the
  file the export lacks is named; skipped events stay out; with its cursors gone, a re-run
  posts nothing. Playwright `e2e/matrix-imported.spec.ts`: how an imported message is drawn, and
  the import page with Matrix picked (preview fixture from
  `e2e/fixtures/gen_matrix_import_preview.mjs`). Dev DS: `pollis-tui/examples/import_peer.rs
  matrix <email> <export>`.

## Apply

`pollis-core/src/commands/import.rs`, every write an existing device-signed command; the
DS gains no Discord awareness.

- **Preview** (`import_preview(source, path, user_id, target?, include_archived?)`): reads and plans; writes
  nothing. `target` omitted picks the one admin-held group whose name matches the server's
  (a re-run) or else a new group; `"new"` forces a new group; a group id targets it
  (admins only). Returns the plan, the invite sheet, the target and the candidates.
- **Apply** (`import_apply(source, path, user_id, target?, { include_archived, invite_by_email })`): re-plans against the target (a plan from the renderer
  is never trusted), then: `create_group` with no default channels (+ icon); categories
  not already there (matched by name, case-insensitive); channels not already there
  (matched by category name + channel name), each at the bottom of its block, so creating
  in plan order keeps the order with no moves; after a partial earlier run, `move_channel`
  puts the planned channels back in plan order; emoji not already there; one invite link
  (7 days, unlimited uses) unless the group has a live one.
- **Idempotent.** Emoji are matched **by picture**, not by name: each source image is
  re-encoded exactly as an upload would be and its content hash compared with the group's,
  so a re-run neither uploads a copy nor renames `nat20` to `nat20_3`. A second run creates
  nothing (flows test and the dev-DS check below).
- **Failures** are per item (`ImportFailure { kind, name, error }`); the rest goes ahead
  and a re-run retries them.
- The desktop shim (built only with the `import` feature) requires the folder to have been
  chosen in this device's picker (`src-tauri/src/pathscope.rs`).

## Where it is built

- **The desktop app**: `import` is in `src-tauri`'s default features, and `invoke_handler!`
  registers `import_preview`, `import_apply` and `import_channel_history`. The page is
  `/groups/import` (`frontend/src/pages/ImportPage.tsx`, `components/Import/`), from the
  Groups menu and Cmd+K: a source list (`IMPORT_SOURCES`, how each export is picked in
  `IMPORT_PICKS`), the dry run, Import, then the history step (`ImportHistoryView`). The Discord folder path has no page (its commands share the shims).
- Not mobile or the CLI: they build `pollis-core` without `import` (`scripts/feature-parity.json`
  exempts the three commands). Imported messages need nothing new there beyond rendering the
  `slack` origin (`mobile/lib/messageOrigin.ts`, a byte copy of desktop's).
- `cargo test -p pollis-core --features import`, and `test-harness` turns `import` on, so
  `cargo test --features test-harness --test flows` runs the import flows.
- `pollis-tui`'s `import-peer` feature builds the dev-DS example (`--example import_peer`).
- Clippy in `mls-tests.yml` lints with `pollis/import,pollis-tui/import-peer`.

## Tests

- `pollis-import/tests/plan_fixture.rs` over `tests/fixtures/dragons-den/discord-guild.json`
  (a server's REST responses: positions, an empty category, voice and stage, a forum, roles
  with permissions, overwrites including one private channel, members; regenerate with
  `tests/fixtures/gen_dragons_den.py`).
- `pollis-import/tests/slack_fixture.rs` over `tests/fixtures/northwind`, a Slack
  workspace export in Slack's own shapes with a workspace snapshot (regenerate with
  `tests/fixtures/gen_northwind.py`): public, private and archived channels, purpose and
  topic, users with and without email, admins, a guest, a deactivated account, bots and
  Slackbot, DMs, emoji colliding after normalising, aliases (to a custom emoji and to a
  standard one), user groups. Also read as a ZIP (flat and wrapped in a folder, with an
  entry that tries to climb out) and without its snapshot.
- `src-tauri/tests/flows/slack_import.rs`: Slack through the real commands and the
  in-process DS: order and descriptions, a re-run creating nothing, archived channels only
  when asked (slotting into place), and email invites reaching only the account that
  exists, once (then "already invited", then "already a member"); and the history (#1179):
  batches resume at the cursor, a lost cursor posts nothing twice, a second member reads every
  message with its `slack` origin (reactions, thread parent), the reply in its parent's thread,
  the pin as a pin, the unfetched file named in the text and on the report, a bot's name and
  flag. File fetches are switched off there (`history::test_hooks::OFFLINE`).
- `e2e/slack-import.spec.ts` (Playwright, both skins, the mock in `__mocks__/tauri-core.ts`,
  preview fixture regenerated by `e2e/fixtures/gen_import_previews.py`): the page end to end,
  the history step included.
- `src-tauri/tests/flows/discord_import.rs`: the real commands against the in-process DS
  (order, a second run creating nothing, a partial run repaired in place, a member refused,
  the shim refusing an unpicked folder). That DS has no object storage, so emoji and the
  icon are expected failures there.
- `pollis-tui/examples/import_peer.rs` (`--features import-peer`; `discord|slack <email> <export> [--invite-by-email]`,
  or `signup <email>` for an invitee; `@pollis.test` addresses only): the same calls against the dev DS, where
  the emoji and icon uploads are real.

## History for Discord: design, not built

History import is built (above), as ordinary messages under Pollis's normal visibility. The
Discord folder path stays structure-only; Discord history comes through forwarding (#1180).
The chunked-history design once proposed here (history packed into sealed chunks readable by
later joiners) was not taken for Slack.

## Not built yet

- **A direct bot-token reader** (the ticket's original path): fetch the three snapshot
  endpoints plus emoji images from the CDN, honouring 429 `retry-after`, and write the
  snapshot folder. Small, but it needs a Discord application and a test guild to verify,
  and it would have the app hold a Discord bot token.
- **Admin promotion after people join**: the sheet says who to make admin; nothing
  matches a joining Pollis account to a Discord username.
- **Group icons are stored but not drawn**: `groups.icon_url` is set, and no screen shows
  a group icon yet.
- **A direct Slack reader** (OAuth token: `channels:read`, `groups:read`, `users:read`,
  `users:read.email`, `emoji:read`, `usergroups:read`, held in memory on the device, calls
  straight to `slack.com/api/*`): it would write the same export files and
  `slack-workspace.json` and never plan. Not built: it needs a Slack app and a test
  workspace to verify, and many workspaces require an admin to approve app installs.
