# Moving a group from Discord (#1180)

A community moves **off** Discord into a Pollis group, history included. Pollis runs the relay
(`pollis-discord-relay/`), which writes into the group but can never read it: it seals every
Discord message to the group's **ingest public key** and posts it through the DS. It never joins
the group's MLS tree and holds no private key.

This page is the contract between the core (`pollis-core`), the desktop renderer and the mobile
app, then the design behind it.

## Commands

Every command is a `pollis-core` function exposed to desktop (Tauri `invoke`) and mobile (the
native bridge) under the same name. Arguments are camelCase (`{ groupId }`), as every other
command takes them. Results use the snake_case field names shown here.

### `move_sources()`

```ts
[{ id: "discord", kind: "live" },
 { id: "slack", kind: "file" }, { id: "telegram", kind: "file" }, { id: "matrix", kind: "file" }]
```

`live` sources run through the relay (this page). `file` sources open the existing on-device
import flow (`import_*` commands), unchanged. `discord` is listed only while the relay answers
`GET /v1/health` with 200, and only against Pollis's own servers: on a self-hosted DS it is left
out, and `discord_move_begin` and `discord_claim_begin` fail with `DiscordMoveNotAllowed` (the
relay writes only through Pollis's DS).

### `discord_move_begin({ groupId })` (admins)

```ts
{ authorize_url: string }
```

Creates the group's ingest key ring on this device if it has none, registers it (wrapped) with
the DS, and asks the relay for Discord's **Add to server** URL, giving the relay the ring's newest
public key itself (see "Who chooses the key"). Open it with the OS (#2545): the system
browser on desktop, `Linking.openURL` on mobile (the Discord app when it takes the link,
else the default browser), never an app-owned window or auth sheet, and offer "Copy link"
too (the link works in any browser, on any device). Calling it again while the move is still
`linking` returns a fresh URL; once a server is bound it fails with `DiscordMoveInProgress`.

Discord's screen ends at the relay, on its result page (the core sends `return: "page"`), with
an "Open Pollis" link to

```
pollis://discord-move?group=<group id>&result=ok
pollis://discord-move?group=<group id>&error=<code>
```

`<code>` is one of `access_denied` (the admin cancelled), `not_allowed` (the Discord account is
not the server's owner and has neither Administrator nor Manage Server), `server_taken` (that
server is moving, or moved, into another Pollis group), `expired`, `busy` or `failed`. The
relay records a failure on the DS (the status's `link_error`) and wakes the room, so the app
needs no redirect: the link is a convenience. Builds before #2545 send no `return` and still
get a redirect to that link.

### `discord_move_begin_new_group({ provisionalName })` (any signed-in user)

```ts
{ group_id: string, authorize_url: string }
```

New group's "see how" path (#2545): makes a group named `provisionalName` (the app's
translated placeholder) with no channels, then begins as above. When a server is bound the DS
renames the group to the server's name, once, and only while it still has its provisional name
(an admin's own rename meanwhile stands): characters a group name refuses, and invisible marks,
are dropped, and
when another group's name has the same slug (join-by-slug finds the first), ` 2`, ` 3`, … is
added, as channel slugs do. The rename stays owed through an Undo and a later plain begin,
until a server is bound. If begin fails, the group is deleted again.

### `discord_move_complete({ groupId, params })` (admins)

`params` is a `pollis://discord-move` query as a `{ [key]: string }` map, or `{}`. Returns
`discord_move_status`'s shape (below): state `linking` while Discord's step has not ended,
`review` once linked. An `error` param, or the `link_error` the relay recorded, becomes the
matching error: `DiscordMoveCancelled`, `DiscordMoveNotAllowed`, `DiscordMoveServerTaken`,
`DiscordRelayUnreachable` (`busy`) or `DiscordMoveFailed`. The apps call it on the group's
`discord_move_status` event, when the window or app comes back to the front, and on the link.

### `discord_move_preview({ groupId })` (admins, state `review`)

```ts
{ server: { id: string, name: string },
  retention_warning: string | null,
  channels: [{ discord_id: string, name: string, slug: string,
               category: string | null, private: boolean,
               proposed: { action: "merge", pollis_channel_id: string }
                       | { action: "create" }
                       | { action: "skip" } }] }
```

- Text, announcement, voice-chat and stage-chat channels, in Discord's order.
- `slug` is `pollis_api::channel_slug::derive_channel_slug(name)`. A Discord channel whose slug
  matches a Pollis channel of the group proposes `merge` into it; any other proposes `create`.
- `private` is true when `@everyone` cannot view it on Discord. Private channels propose `create`:
  a new **secret channel** (#2555), which only its members see. The admin moving it starts it;
  the people who could view it on Discord join it as each claims their account (see Claiming).
  The move does not give it to roles (#2581): Discord's view permission also depends on member
  overwrites, denies and Administrator, so role sync could admit someone Discord kept out. An
  admin can give it to roles afterwards (`.codesight/wiki/roles.md`).
  A private channel never merges into a public channel (`DiscordMoveFailed`), and a public one
  proposes a merge only into a public channel.
- `retention_warning` is set when the group's message retention would delete history the server
  already holds (it is measured from each message's original Discord time). It is English
  fallback text; renderers show their own translated line when it is non-null.

### `discord_move_configure({ groupId, mapping })` (admins, state `review`)

`mapping: [{ discord_id: string, action: "merge" | "create" | "skip", pollis_channel_id?: string }]`

Creates the `create` channels (in a category named after the Discord category, when it has one),
creates the group's Discord invite link, brings the server's custom emoji into the group (see
"Custom emoji") and its roles in as the group's roles (see "Discord roles come across as roles"), sends the channel and emoji
maps to the relay and starts the copy. Returns the
status (state `copying`). A channel left out of `mapping` is skipped.

### `discord_move_status({ groupId })` (any member)

```ts
{ state: "none" | "linking" | "review" | "copying" | "live" | "finished",
  server_name: string | null,
  server_id: string | null,
  channels: { done: number, total: number },
  messages: { done: number, total: number | null },
  files:    { done: number, total: number | null },
  eta_seconds: number | null,
  people: { moved: number, total: number },
  invite_pinned: boolean,
  lock_channels: boolean | null,
  link_error: "access_denied" | "not_allowed" | "server_taken" | "expired" | "busy" | "failed" | null }
```

- `copying`: backfill is running. `live`: backfill is done and new Discord messages, edits and
  deletes are still forwarded. `finished`: forwarding stopped, the bot left; everything copied
  stays.
- `people.moved`: distinct Discord authors in the copied history that a member has claimed or an
  admin assigned. `people.total`: distinct Discord authors in the copied history (bots excluded).
- Any member may read it (the join prompt and Connected accounts need `state` and
  `server_name`); every action is admin-only.

Whenever the move changes (the relay reports progress, binds a server, finishes; an admin undoes),
the DS sends the group's room the data packet `{"type":"discord_move_status","group_id":"<id>"}`,
from no participant (as `bots_changed`). Desktop gets it on the realtime event stream as
`{ type: "discord_move_status", group_id }`; mobile reads the room packet directly. Either way
the app re-reads `discord_move_status` (mobile also on every return to the foreground).

### `discord_move_remind({ groupId })` (admins, states `copying` / `live`)

The bot posts a reminder with the invite once, in one channel ("31 of 48 have moved so far."
above the invite text; the admin's device sends the counts, since claims are only readable
inside the group). At most once an hour; earlier calls fail with `DiscordMoveRemindTooSoon`.

Every bot post goes to one channel (#2545): the server's public text channel whose slug is
`general`, else its first public text channel in Discord's order (category position, then
channel position). "Public": the `@everyone` role holds View Channel (or Administrator) and the
channel's own `@everyone` overwrite does not deny it (a channel synced with its category holds
a copy of the category's overwrites). When no channel is verifiably public, or Discord does not
answer, the bot posts nothing (the status's `invite_pinned` stays false). The invite (posted and pinned at configure) reads:

```
This community is moving to **<group>** on Pollis, with its history.

Join here: <invite link>

1. Sign in
2. Choose **Connect Discord** to bring your messages with you.
```

### `discord_move_refetch_files({ groupId })` (admins, states `copying` / `live`)

Returns `true` while a re-fetch runs (#2545). The relay notes each file worth trying again (a
failed download or upload; not one too large or without a link) by its Discord ids
(`missed:<channel>:<message>`), and a re-fetch reads each such message alone and retries only
those files. For a move from before #2545, whose older messages had every file missed, it also
reads the copied channels once and retries every file of the messages from before it began
noting. Each message with files brought gets an edit whose `files` are those files; the apps add
them, keeping the words and the edit mark (an older app takes it as a plain edit that keeps
every file's line). At most one re-fetch a day per move, and each noted message is read once
in it (the notes are walked in order; one written during the pass waits for the next day's).
Notes and counts are written only once the edit is stored, so a refused post loses nothing,
and an edit the DS sets aside for a newer one (it answers `superseded`) leaves its note. A
message Discord will not serve, or a batch the DS refuses, keeps its notes for the next day
and the walk goes on past it; a note whose message has no file left is dropped. A rate limit
is waited out (at most an hour, never past the move's own end). The legacy walk keeps its
channel cursors across days: a page Discord does not answer is read again later, and six
steps in a row that get nowhere give the day up, the next day's run going on from there. An admin's device asks once per run of the app
when it reads a copying or live move. On the DS an edit older than the one stored for its
target is dropped, and the files a replaced edit brought pass to the message.

### `discord_move_undo({ groupId })` (admins, any state before `finished`)

Stops the copy, removes every imported message, edit and file of the group from the DS and from
every member's device, revokes the Discord invite link and makes the bot leave the server. The
group's channels stay (renderers confirm first). Returns the status (state `none`).

### `discord_move_finish({ groupId, lockChannels })` (admins, states `copying` / `live`)

Stops forwarding. With `lockChannels`, the bot posts a last message pointing to Pollis once,
in the one channel above ("This community has moved to **<group>** on Pollis: <invite link>"),
and denies Send Messages to `@everyone` on each mapped Discord channel. Then the bot leaves. Returns the
status (state `finished`).

### Claiming (extends `discord_claim_*`)

- `discord_claim_begin({ groupId, conversationId?, inviteToken? })` → `{ nonce, url }` as before.
  `conversationId` may be omitted (the core picks the group's first channel). For someone who is
  not a member yet, pass the invite token they opened: finishing the claim then joins them.
  Open `url` with the OS as for the move (or copy it to any browser, on any device): Discord's
  sign-in ends on the relay's result page (#2545).
- `discord_claim_pickup({ nonce })` returns the claim, or `null` while Discord's step has not
  ended. The relay signs the OAuth state it hands Discord (with a 15-minute expiry), so a
  callback it did not start is refused, and the first result for a link stands (a sign-in may
  replace a held error, never the reverse). What a signed link cannot rule out: someone holding
  a copied link can finish Discord's sign-in first, as themselves; the claim the device then
  posts names that Discord account, and the person sees it in Connected accounts. The relay holds the attestation for at most 15 minutes and hands it, once, only to the
  device presenting the pickup secret `p = SHA-256("pollis-claim-pickup-v1\0" ‖ r)` (the start
  link carries `SHA-256(p)`; `r` never leaves the device). Call it on focus / foreground and on
  the page's `pollis://discord-claim?n=<nonce>` link. The claim now has `groupId`,
  `joined: boolean` and `admin: boolean`:
  ```ts
  { claimId, discordUserId, userId, claimedAt, accepted, groupId, joined, admin }
  ```
  - A claim made while the group's server is moving (or moved) proves the person is a member of
    that Discord server. When they were not a member of the Pollis group, the DS adds them (the
    existing invite-link redemption, gated on the proof) and they join the MLS tree as a link
    redeemer does.
  - Discord owners and holders of Administrator or Manage Server become Pollis admins
    (`admin: true`), whether they just joined or were already members, so they are in the
    group's built-in Admin role (`.codesight/wiki/roles.md`). A Discord role's name never
    decides it.
  - The guild proof also lists, as `channels`, the Pollis ids of the move's private Discord
    channels this person could view there (#2555), worked out by the relay as Discord does
    (owner, Administrator, `@everyone`, role overwrites together, then the member's own). The DS
    adds them to each one that is a secret channel of the group, on the invite redemption and on
    `/v1/ingest/claim-role` (which the app now also calls for a plain member with channels). The
    device then external-joins each channel's MLS group and reads the group's imported records
    again from the start: `/v1/read/ingest` serves a secret channel's records to its members only.
  - A secret channel's records are sealed to its OWN ingest key, not the group's: the admin
    derives it at configure from the new channel's file key ring (`HKDF(file key v,
    "pollis-ingest-channel-v1", channel id ‖ v)`), registers its public half once
    (`/v1/ingest/channel-key`), and passes `key: { key_id, public_key }` with the channel in
    `/v1/moves/configure`. The relay refuses a channel private on Discord without one, seals
    its records to it and posts each with `key_sha256`; the DS stores a secret channel's
    record only sealed to its registered key. Only the channel's members (later joiners
    through the ring's history) derive it. The relay keeps that key for the whole move, so a
    member removed from the channel can open what is imported after the removal.
  - The guild proof also lists, as `roles`, the Discord roles this person holds there (#294):
    role ids, `@everyone` and managed roles left out. The DS puts them in the group's roles made
    from those, on the invite redemption and on `/v1/ingest/claim-role` (which the app now
    calls for every member whose claim has a guild proof), and remembers which Discord account
    they claimed, so later role changes follow (see "Discord roles come across as roles").
- `preview_group_invite_link({ token })` now returns
  `{ group_name, discord: { group_id, server_name } | null }`. A non-null `discord` means the link
  admits only through **Connect Discord** (`discord_claim_begin` with `inviteToken`);
  `redeem_group_invite_link` on such a link fails with `DiscordProofRequired`.
- `discord_claims`, `discord_claim_withdraw`, `discord_claim_cancel`: unchanged.
- The guild proof also carries, as `profile`, the claimer's name and picture in the server,
  read from the same Get Guild Member call: `{ name, avatar?: { id, sha256 } }`, the name as an
  imported author's (server nickname, else global name, else username) and the picture the
  server picture, else their own, stored by the relay as an imported author's is (fetched from
  Discord's CDN once, sealed as a shared object, stored through the DS as the group's ingest
  writer, `claim_avatar` on the `Move` object; the DS's lease holds it for 30 days, long enough
  for the claimer's device to copy it). Apps never load it from Discord. The DS ignores
  `profile`. Every app in the stores refuses an attestation longer than 1024 characters
  (`MAX_ATTESTATION_LEN`), so the relay leaves out the picture, then the whole profile, when a
  claimer's roles and channels leave no room; older apps ignore the field.
- A claim also sets the claimer's group alias to their Discord name and picture in the server,
  once (see "Alias from Discord").

### `imported_authors({ groupId })` (any member)

```ts
[{ source: "discord", external_id: string, display_name: string, message_count: number,
   claimed_by: string | null, assigned_by_admin: boolean, deleted: boolean,
   avatar?: { object_key, content_hash, sha256, content_type } }]
```

Distinct authors of the group's imported messages on this device, bots excluded, most messages
first. `display_name` and `avatar` are the author's newest server profile (see "Imported
authors"); `avatar` is absent when there is none. `claimed_by` is the Pollis user the messages are attributed to (an accepted claim, else the
latest admin assignment), `assigned_by_admin` says which. `deleted`: Discord's "Deleted User".

### `assign_imported_author({ groupId, source, externalId, userId })` (admins)

Attributes `externalId`'s messages to member `userId`. It is a record posted into the group (as a
claim is), so every member sees who assigned what. An accepted claim by the author themself takes
precedence over an assignment. Pass `userId: null` to clear the assignment. The assigned member's
own device then sets their group alias from Discord, once (see "Alias from Discord").

While the bot is in the server (states `review` to `live`), the admin's device also asks the relay
for the author's roles (`/v1/moves/member-roles`) and adds `userId` to the group's roles made from
them (#294). Best-effort: the assignment stands if that fails, and clearing an assignment takes no
one out of a role (an admin does that on the role's page).

### Messages

`ChannelMessage.origin` (and `SearchResult.origin`) keeps every field it had and gains two:

```ts
origin: { source: "discord", author_id, author_name, message_id, sent_at, edited_at?, reply_to?,
          ..., claimed_user_id: string | null, on_pollis: boolean,
          author_avatar?: { object_key, content_hash, sha256, content_type } } | null
```

- `author_name`: the name Discord shows for the author in the server, from the newest server
  profile this device holds (see "Imported authors"), so a rename reaches their older messages.
- `author_avatar`: their picture in the server, a shared object stored in Pollis. Renderers open
  it as a shared attachment (`get_media_url` / `get_media_path`, `keyScope: { kind: "content" }`)
  for an unclaimed author, in place of the letter tile; absent, the letter. A claimed author is
  drawn as the member, as before.
- `claimed_user_id`: the member the author's messages are attributed to, or null.
- `on_pollis`: `claimed_user_id` is a current member of the group. Renderers label every imported
  message "from Discord", and add "not on Pollis" when `on_pollis` is false.
- Imported messages have `sender_id` `"discord-import"`; draw the origin's author (or the claimed
  member) instead.
- Imported messages sort by their original Discord time (`sent_at` is that time).
- Backfilled messages are **quiet**: no unread count, no notification, no push. Messages forwarded
  live count as new.
- **Pins.** A message pinned on Discord is pinned in Pollis, as an ordinary pin
  (`list_pinned_messages`), which shows its Discord author (#2430). A pin or unpin on Discord while
  the move is copying or live follows. An admin's device applies them, in the background, as that
  admin (`pinned_by`); a secret channel's pins are applied by its members. Once applied, a pin is
  the group's: a member who unpins it in Pollis has the last word, and no later device pins it
  again. A message deleted on Discord loses its pin. Undo removes the pins of imported messages.
  No renderer change.
- **Reactions.** A copied message shows its Discord reactions as counts, per emoji, and a reaction
  change on Discord while the move is copying or live follows. They are counts, never people
  (most Discord reactors are not on Pollis), merged with the message's Pollis reactions: one pill
  per emoji, its `count` the Pollis reactors plus the Discord ones. `Reaction` (from
  `get_reactions_for_messages` and `get_reactions`) gains `imported`:
  ```ts
  { emoji, user_ids, count, imported?: number }   // count = user_ids.length + imported
  ```
  Discord's emoji come first, in Discord's order, then the Pollis-only ones; a Pollis emoji and a
  Discord one that differ only in U+FE0F share a pill. A member reacting with the same emoji adds
  their own reaction (`add_reaction`, unchanged) and the pill counts one more; taking it back
  leaves Discord's. The server's custom emoji are the group's `<:shortcode:hash>` tokens, as in
  text ("Custom emoji"); another custom emoji reads `:name:`. Renderers keep `imported` in a pill
  when they update it optimistically, and "View reactions" (desktop's panel, mobile's sheet) adds
  a line "N reactions from Discord" to a tab that has them. Undo removes them.

### Errors

New `UserError` codes: `DiscordMoveInProgress`, `DiscordMoveNotStarted`, `DiscordMoveCancelled`,
`DiscordMoveNotAllowed`, `DiscordMoveServerTaken`, `DiscordMoveFailed`,
`DiscordMoveRemindTooSoon`, `DiscordProofRequired`. `DiscordRelayUnreachable`,
`DiscordClaimCancelled`, `DiscordClaimFailed`, `DiscordClaimTaken`, `GroupAdminOnly` as before.

### Removed

The group-run Discord bridge App (`apps/discord-bridge`) and every `discord_bridge_*` command are
gone, with the DiscordChatExporter folder import. The renderers drop their callers.

## Design

### The ingest key ring

Modelled on the attachment key ring (`file_keys.rs`), per group, and controlled by its admins:

- Each entry is a hybrid key pair, X25519 and ML-KEM-768 (secret = X25519 secret ‖ ML-KEM
  seed, as history transfer stores it), an Ed25519 seed that signs later entries, and the
  `(generation, epoch)` it was added at (144 bytes), under a key id.
- The DS keeps the entries append-only (`ingest_entry`, migration `000069`), and their wraps
  append-only too (`ingest_wrap`): AES-256-GCM of one entry under a KEK derived from an epoch's
  file KEK (`HKDF(file KEK, "pollis-ingest-kek-v1")`), so every device's kept-epoch KEK history
  opens wraps made at epochs it was a member at. A device tries every wrap it holds the epoch
  for and ignores one that does not open to the registered halves. An entry is a mismatch only
  when every wrap is at an epoch the device holds and none opens; when some are at epochs it
  lacks, it waits ("not yet"). An entry nobody can open spoils only itself: a device adopts
  every other entry, and old entries stay readable for history.
- The ring is read a page at a time (256 entries), from the first entry the device neither holds
  nor knows to be unusable, and only wraps from the oldest epoch it holds a KEK for; a device
  that holds the ring reads just the newest entry.
- Only an admin device mints or rotates; the DS refuses anyone else, reading the caller's role
  in the same transaction as the write. The admin's device
  mints entry 1 at `discord_move_begin`. Every removal, whoever commits it (a member leaving
  included), owes a rotation on each admin device that commits or processes it
  (`ingest_rotation_owed`, recorded before the ring is even read, so a failed read is retried
  at the next re-wrap). A rotation takes the id after the DS's newest, and folds in every
  removal owed since the last one.
- Any member's device adds wraps of the entries it holds at its epoch when the DS has none
  there that opens, so a later joiner reads the history with no admin online. A wrap never
  replaces another and registers nothing, so a member adding wraps nobody can open spoils
  nothing. A device adds only the entries with no good wrap at its epoch yet, at most 64 per
  request (`WRAP_ENTRIES_PER_POST`), and each member makes at most 64 such requests per group
  per hour (`WRAP_POSTS_PER_MEMBER_PER_HOUR`). Each entry keeps the wraps of its newest 64
  epochs (`WRAPS_PER_ENTRY`), so a member adding garbage wraps can push an entry's older
  honest wraps out of that window; the next epoch's re-wrap adds good ones back.
- A rotation changes both public halves; the DS registers them with the group's head read from
  its own log, and writes the entry and the group's newest key in one transaction.
- The DS allows at most 6 rotations per group per hour (`ROTATIONS_PER_HOUR`), whatever
  brought them; a removal that finds the budget spent stays owed and goes into the next
  rotation. The ring so grows with rotations, not removals: at most 6 an hour, 25,920 over 180
  days, against a cap of 65,536 entries (`MAX_KEY_VERSION`).
- At scale, for example a 5,000-member server over a 180-day move with 300 removals: at most
  300 rotations (fewer when removals land within the same hour), so about 300 entries, read
  once per device in two pages; each new epoch costs one member device 5 re-wrap requests; and
  a device that holds the ring reads one entry per check.

### Who chooses the key

The relay never takes a key from the DS alone, and never from anyone but an admin.

- At begin the admin's device sends `{ key_id, public_key, signing_public }` with the ticketed
  request, and the relay pins it with the Discord step that admin's own browser completes.
- The `(generation, epoch)` inside an entry is the writer's word only: devices trust it no
  later than the DS's head at registration, so a removal always rotates past it.
- A device that reads the ring (whenever it reads a moved group, at most every ten minutes when
  there is nothing new) checks each entry against its registration. An entry whose wraps are
  all at epochs the device holds, none opening to the registered halves, or one that claims a
  later epoch than the DS's head then, is a confirmed mismatch; when it is the newest, an admin device rotates past it
  (at most once an hour per group). A record sealed to the newest key that does not open counts
  the same.
- An admin device reports the ring's newest key to the relay: `POST /v1/moves/key` with an
  admin **key ticket** (`<group>.<user>.<exp>.key.<mac>`, from `/v1/ingest/ticket` with
  `purpose: "key"`; it opens nothing else), and `sigs: [{ key_id, sig }]`, the new key's public
  halves signed (`pollis-ingest-rotate-v1`) by its newest entries, newest first, at most 16. The
  relay moves to it, skipping any entry in between, only when it is newer than the key held, it
  is the DS's newest registered key with both halves equal to the registration
  (`/v1/relay/key`), and one signature verifies under one of the 4 entries the relay pinned
  most recently. The same
  id with another key is refused (`key_mismatch`), an older one too (`key_behind`). Every answer
  names the id the relay holds and the entries it pinned, and a refused report is signed again
  with those. The report stays owed (`ingest_relay_owed`) until the relay answers with that id.
- The DS stores records only when they are sealed to its newest registered key (the relay sends
  the key's SHA-256 with every post), so a key planted at the relay alone stores nothing.
- While no admin device is online after a removal, the relay keeps sealing to the old key, so
  the removed member could read imports that arrive meanwhile. Those are the server's Discord
  messages, which its members read on Discord until Finish.
- What a malicious DS alone could do, all of it limited to imported Discord content: make
  admin devices rotate (at most hourly, within the DS's own budget); hide a mismatch, so the
  relay keeps sealing to an entry only some members hold; and keep the relay on an old key by
  answering an honest rotation with a stale result.
- Choosing the key would take the DS acting with any current or former member: every member
  unwraps each entry, signing seed included, so with the DS registering the key and answering
  the relay, a seed of one of the 4 entries the relay pinned most recently is enough. The relay
  accepting only those narrows it to members who held one of the latest entries.
- All of these need a malicious DS, and expose only imported Discord content, which the
  server's members read on Discord until Finish. Records stay signed by the relay, so none of
  this forges or changes a record.

### Signed records

The relay signs every record with the claim key (Ed25519), under its own domain
(`pollis-ingest-record-sig-v1`): the group, record id, channel, kind, target, quiet flag, time,
key id, the group's Undo counter when the move began (the DS hands it to the relay with the
writer) and the SHA-256 of the ciphertext (`pollis_api::discord_claim::record_sig_message`).
The apps check it against the claim keys they pin, dev and prod apart, and drop a record that is
unsigned, does not verify, or belongs to a run from before an Undo. The Undo counter only
grows: a device, and the relay at begin, refuses a lower one than it holds (nothing is purged). No new secret: it is the
relay's existing `DISCORD_CLAIM_KEY` / `DISCORD_CLAIM_KID`, and the DS stores `sig` and
`sig_kid` beside each record (migration `000069_ingest_record_sig`).

An edit's time is Discord's own edit time (the relay forwards an update without one, such as a
pin, as no edit at all), so edits are ordered by a signed field: a device ignores an
edit older than the newest it has shown (`ingest_edit_seen`). A device keeps its own tombstones
(`ingest_tombstone`), so a delete that arrives before its message, or before a late edit, wins.

A record a device cannot open yet (a key its ring does not hold) is kept (`ingest_pending`) with
its later edits and deletes, so the cursor moves on and nothing is lost. It is opened again with
a backoff (30 s, doubling, at most 6 h), or at once when the ring has grown, with one ring read
per pull. At most 5,000 are kept per group, none longer than 30 days; what is dropped is counted
in diagnostics.

### Sealing (`pollis-ingest-seal-v1`)

The relay, for each record: an ephemeral X25519 share and an ML-KEM-768 encapsulation to the
newest public key; `k = HKDF-SHA256(salt = key id, ikm = ss_kem ‖ ss_x, info = domain ‖ group id ‖
eph ‖ kem ct)`; AES-256-GCM with a random nonce, the AAD binding the domain, group id, record id,
channel id and kind. Rust and TypeScript share a test vector.

### Records

`ingest_record` on the DS: `id` (the Pollis message id, a ULID derived from the group, the Discord
channel and the Discord message id, its time the original Discord time), `group_id`,
`conversation_id`, `seq`, `kind` (`message` / `edit` / `delete`), `target_id`, `key_id`,
`ciphertext`, `quiet`. Inside the ciphertext: the Discord ids, author, original and edit times,
text, reply link and attachment references. An edit replaces earlier edits of its target; a delete
removes the target and its edits and leaves a tombstone. Group retention applies by the id's time.

### Pins

The relay cannot pin in Pollis: a pin is a snapshot sealed under the conversation's pin key
(`pinned_messages.rs`), which only members hold. So it writes each Discord pin or unpin as a
record of kind `pin` (`target_id` the message's Pollis id, sealed `{ v: 1, discord_message_id,
pinned }`, signed like any record, its time the relay's when it saw the change): in the backfill
right after the message of a pinned one (Discord's `pinned`), and live from the Gateway's
`MESSAGE_UPDATE` when `pinned` changes from what the move last saw (`pin:<channel>:<message>` in
the `Move` object, forgotten at Finish and Undo). Only a copied message's pin is copied, so the
bot's own pinned invite is not.

The DS keeps pin records apart from the record stream (`ingest_pin`, migration `000074`): one row
per message, the newest by its signed time (an older one is answered `superseded`), never served by
`/v1/read/ingest` nor counted in its head, so an older app never meets a kind it does not know. A
delete of the message removes its row and its Pollis pin. The catch-up's `ingest` head says
`pins: true` when a row nobody has applied is this member's to apply: of a public channel for an
admin, of a secret channel for its members (its admins may not be in it). The device then reads
them (`POST /v1/read/ingest-pins { group_id }` → `{ reset, pins: [record] }`, at most 100, of the
same run only), verifies and opens each as any record, and pins or unpins through `/v1/pins/pin` /
`/v1/pins/unpin` with `ingest_pin_id`. The DS marks the row applied in the same transaction, and
changes the pin only when it was still unapplied, so the first device applies it and any later try
(another device, a retry, a later joiner) changes nothing. A pin whose message the device does not
hold yet stays owed, tried again at later catch-ups (30 s, doubling, at most 6 h, while none
applies). An older app neither reads nor applies pins; it sees the ones a newer admin's app applied.

### Attachments

The relay downloads each file from Discord's CDN while its link is valid, seals it exactly as a
shared object (#2109: key and nonce from `HKDF(salt "pollis-shared-file-v2", SHA-256(plaintext))`,
object id `v2-` ‖ SHA-256(ciphertext), 4 MiB chunked AES-256-GCM), and uploads it through the
DS's claim / presign / register path as the group's ingest writer. A file stored already is never
uploaded again. Each record holds a reference, so the object goes with its last reference.

### Custom emoji

The server's custom emoji, still and animated, become the group's custom emoji (#848), and the
moved text shows them as it did on Discord.

- At configure the admin's device reads the server's emoji from the preview (`GET
  /guilds/{id}` → `emojis`, at most 600), downloads each picture from Discord's CDN
  (`cdn.discordapp.com/emojis/<id>.png`, `.gif` when animated; public links, no token, at most
  1 MiB) and re-encodes it exactly as an upload is (`commands::emoji::encode_emoji`: WebP or GIF,
  at most 48 KiB). The content hash is of those bytes, so the object is the one every group with
  that picture shares (stored once, deduplicated across all groups, no upload when it is there).
  Group custom emoji are stored unencrypted by design (#848: members of other groups render
  them); the relay never handles a picture.
- Names follow the shared shortcode policy (`pollis_import::shortcode`, as the export importer):
  lower-case, other characters to `_`. A picture the group already holds keeps the shortcode it
  has there (its own name, or that name with a suffix, first) and nothing is added, so a
  configure tried again makes no copies. A name the group, or an earlier emoji of the server,
  already uses (Discord's `Pepe` and `pepe`) gets `_2`, `_3`, …; names already valid are fitted
  first, then the oldest emoji. Two server emoji with one picture share one shortcode. A name
  with no valid shortcode (one character) is left out.
- The device sends the relay `emoji: [{ id, shortcode, hash }]` with `/v1/moves/configure`. The
  relay keeps only the server's own emoji ids (from its own read of the guild), refuses a
  malformed map (`400`), and stores it with the move. Before sealing a record whose body has
  `content` (a message, an edit, a re-fetch's edit), it writes each `<:name:id>` / `<a:name:id>`
  as the group's `<:shortcode:hash>` token and any other (an emoji the map lacks: another
  server's, one added on Discord after configure, one that could not be brought) as plain
  `:name:`. Every app since #848 draws the token; nothing on the device changes.
- Best effort: an emoji Discord will not serve, that does not decode, or that the DS refuses
  (the per-member quota, `EMOJI_MAX_PER_USER`) is left out of the map and reads as `:name:`. The
  move never fails over an emoji. An app from before this change sends no map, and its move
  reads every custom emoji as `:name:`.
- Undo leaves the emoji in the group (they are the group's now; an admin removes them as any
  other). Reactions use the same map ("Reactions" below).

### Reactions

The relay cannot react in Pollis as the people who reacted on Discord, and most of them have no
Pollis account, so a message's reactions move as counts: a **snapshot** of every emoji and its
count, written as a record of kind `reactions` (`target_id` the message's Pollis id, sealed
`{ v: 1, discord_message_id, reactions: [{ emoji, count }] }`, signed like any record, its time the
relay's when it read the counts). An empty list says none are left.

- **Backfill.** Discord's message objects carry `reactions` (`count`, super reactions included;
  `emoji.id` for a custom emoji). A copied message with any gets its snapshot right after it, in
  the same post: no extra Discord call. Each emoji is written as the app draws it: Unicode as it
  is, a custom emoji in the move's emoji map as the group's `<:shortcode:hash>`, any other as
  `:name:` (counts summed when two come to the same).
- **Live.** The Gateway intent `GUILD_MESSAGE_REACTIONS` (`1 << 10`, not privileged) brings
  `MESSAGE_REACTION_ADD`, `_REMOVE`, `_REMOVE_ALL` and `_REMOVE_EMOJI`. The Gateway module passes on
  only which message (never the reactor, their member object or the emoji), and the `Move` object
  notes it (`react:<channel>:<message>` → when to read it, at most `REACT_DELAY_MS` = 2 s later;
  more changes meanwhile join it). Its alarm then reads each noted message again
  (`GET /channels/{c}/messages/{m}`, at most `REACT_PER_STEP` = 25 a step, through the shared rate
  limiter) and posts its snapshot, so a burst of reactions is one read and one record, and a
  missed or reordered event cannot leave a count wrong. A message not copied (the bot's own, a
  system message) posts nothing; one gone from Discord (404, 403) is given up; one Discord does not
  answer is tried again, at most `REACT_MAX_TRIES` = 5 times. A note that saw more changes while its
  message was read is read once more. The notes go at Finish and Undo. A Gateway session started
  before this change keeps its old intents until it next identifies (a resume keeps them), so live
  reaction changes start with the relay's next fresh session.
- **DS.** Snapshots are kept apart from the record stream (`ingest_reaction`, migration `000076`):
  one row per message, the newest by its signed time (an equal or older one is answered
  `superseded`), never served by `/v1/read/ingest` nor counted in its head, so an older app never
  meets a kind it does not know. Each row takes the next seq of the group's own reaction stream when
  it is stored, so a replaced snapshot moves past every cursor. The catch-up's `ingest` head says
  `reactions: <newest seq>` (over the rows the member may read: a secret channel's for its members
  only, and, for a device that cannot show a secret channel, none of those). `POST
  /v1/read/ingest-reactions { group_id, after_seq }` → `{ reset, records, next_seq }`, at most 200,
  oldest first; `next_seq` is the last record's seq when the answer is full, else the newest seq
  the member may read, so rows it may not read are passed over. A delete of the message removes its
  row; Undo and the group's deletion remove them all. A snapshot carries no file.
- **Devices.** After reading its records, a member's device reads the stream past its own cursor
  (`ingest_reaction_cursor`) when the head is past it, verifies and opens each snapshot as any
  record (one it cannot open yet is kept in `ingest_pending` and opened again with the records),
  and stores the counts (`imported_reaction`, one row per emoji). A snapshot older than the one
  shown (`imported_reaction_seen`), or of a message deleted on Discord, changes nothing; a delete
  record drops the message's counts. Undo (the reset counter) and joining a secret channel read the
  stream again from the start. Every member's device reads them, not only an admin's: they are
  shown, not applied once like pins.
- **What an older app does.** It reads no snapshot and shows only the Pollis reactions; the DS
  endpoints it uses are unchanged.

### Imported authors

Moved messages show their author as Discord shows them in the server: the name is the server
nickname, else the global display name, else the username; the picture is the server picture,
else the user's own (Discord's default picture is not brought). This is for every author; a
member who claimed, or was assigned, an author is still drawn as themself.

- The relay writes the author's server profile into each message record:
  `author.name` (that name), `author.profile_at` (when the relay read it) and `author.avatar`
  (a file reference, or null). An older app reads `author.name` as it always did, so it shows the
  server name for messages copied from now on, and ignores the rest.
- The REST message list carries no member, so the backfill reads each author once with Get Guild
  Member (no privileged intent), and keeps the profile for a day (`author:<id>` in the `Move`
  object). Someone no longer in the server (Discord answers 404) gets their own name and picture.
  The Gateway's `MESSAGE_CREATE` carries the member, so each live message brings its author's
  current profile, which also replaces the kept one. Without the privileged members intent there
  is no member-update event, so a rename reaches Pollis with that person's next message (or the
  backfill's next read of them, a day later).
- The picture is fetched from Discord's CDN once per picture (`<path>.png?size=128`, at most
  1 MiB), sealed as a shared object exactly as a file is, and stored through the DS as the
  group's ingest writer (`avatar:<path>` keeps its reference; each page claims it again, so it is
  stored before a record names it). The record lists it among its file references, so the
  object is held while any of that author's messages are, is deduplicated across groups, and
  goes with Undo. Apps never load anything from Discord. A message with Discord's full 10 files
  has no room for the reference (the DS's cap); it, and one whose picture could not be brought,
  carries the name but no `profile_at`, so apps keep the profile they hold.
- Each device keeps the newest profile per author and group (`ingest_author` in the local DB,
  newest `profile_at` wins, whatever order records arrive in) and draws every message of that
  author with it (`discord_move/profiles.rs`): `author_name` and `author_avatar` on the origin,
  the pin list, and `imported_authors`. A secret channel's records carry the profile under the
  channel's key, so only its members learn the profile of someone who wrote only there.

### Alias from Discord

When a member's Discord identity is linked to them in a moved group, by their own claim or by an
admin's assignment, their group alias (#2003) becomes their name and picture in the Discord
server, as their imported messages show them. It is set even when they had an alias, once per
claim or assignment; they change it afterwards in the alias settings as any alias.

- An alias is its owner's alone (the DS takes it only from them), so the member's own device sets
  it. Each claim or assignment record a device makes or receives owes one (`discord_alias_owed`,
  written as the record is stored, `discord_move/alias.rs`). After each catch-up of the group,
  and right after a claim or an assignment it posts, a device applies what it owes its own
  account: the name (characters an alias name refuses are dropped, cut to 100), and the picture,
  opened from the shared object and uploaded as one of the member's own avatar objects (the only
  pictures an alias may name), re-encoded as any upload. Then it forgets the record.
- The profile comes from the claim's own guild proof (`profile`, see Claiming): every device
  that stores the claim record keeps it as that Discord author's profile (`ingest_author`,
  newest `profile_at` wins against the records' own, the proof's time being its signed `iat`),
  so a claimer gets their alias right after the claim, though none of their messages were
  imported or the history is not read yet. The proof's profile only dresses the claimer: the
  imported authors list still counts only authors of imported messages.
- Without a profile in the proof (a relay before it, or one that left it out to fit), a member
  who just joined by claiming waits until the history is read, and an author with no imported
  messages gets no alias, as before. An admin's assignment has no proof, so it always uses the
  author's imported profile.
- Never applied twice: a later catch-up of the same record changes nothing. A record that no
  longer stands (withdrawn, or the author assigned to someone else since), or older than 7 days
  when it is read (a device long offline), is dropped unapplied. Another device of the same
  member that receives the record live sets the same alias.
- An older app sets no alias; the member keeps theirs.

### Discord roles come across as roles (#294)

The server's roles become the group's own roles (`.codesight/wiki/roles.md`). They grant nothing:
Discord's permissions are not mapped onto Pollis's. Who is a Pollis admin, and so in the group's
built-in Admin role, comes from the claim's `manage` (owner, Administrator or Manage Server), never
from a Discord role's name.

- At configure the admin's device reads the roles from the preview (`GET /guilds/{id}` →
  `roles`, as the relay passes them on) and makes one role per Discord role worth one: not
  `@everyone` (its id is the server's), not one an integration manages (`managed`, or any `tags`:
  a bot's own role, the booster role, a linked role), and not a name with nothing usable (an
  emoji-only role). Highest role first, at most 250. The name is the Discord role's under the
  channel-slug rule (`Raid Team` → `@raid-team`; one the group already uses gets `-2`, `-3`, …). A
  reserved name gets `-discord` (`Admin` → `@admin-discord`, `here` → `@here-discord`): it comes
  across as a role of its own, not merged into the built-in Admin role, because holding a role
  called Admin on Discord is not being an admin there. `mentionable` is Discord's "Allow anyone to
  @mention this role" (off: only the group's admins' mentions of it notify), and `discord_role_id`
  is the Discord role (one role per Discord role and group). A configure tried again makes no
  second role for a Discord role. Best-effort: a role the DS refuses is left out; the move never
  fails over one. Discord roles nobody holds are kept too: telling would mean listing every
  member, which needs the Server Members intent (an admin deletes an empty role like any other).
- Nobody is in a role until they move: each claim's signed proof lists the Discord roles its holder
  has (see Claiming), and the DS adds them, with `added_by` `discord`. An admin's assignment of an
  author adds the member to the roles made from the author's Discord roles (see
  `assign_imported_author`).
- While the move is copying or live, a role change on Discord (`GUILD_MEMBER_UPDATE`) reaches the
  roles of the member who claimed that account: the relay posts `/v1/relay/member-roles {
  group_id, discord_user_id, roles }` with the writer secret; the DS finds the member it
  remembered at their claim (`discord_move_member`), puts them in the roles made from `roles` and
  takes them out of the other Discord-made roles where Discord put them. A row an admin added
  stays. An account nobody claimed changes nothing, and the relay is told nothing either way. After
  Finish or Undo the DS forgets who claimed what, and nothing follows any more.
  **This needs the Server Members intent**, which Discord treats as privileged: the relay asks
  for it only with `DISCORD_MEMBER_INTENT=1`, which neither config sets. It must first be
  switched on for the application in Discord's developer portal (and, for a bot in 100 servers
  or more, approved by Discord); asking for it otherwise closes the Gateway (4014) and stops all
  live forwarding. Until then a role change on Discord does not reach the roles, and members
  claim once with the Discord roles they hold then.
- Undo leaves the roles in the group (they are the group's now, as the channels and emoji are).

### Relay ↔ DS

- An admin asks the DS for a **move ticket** (HMAC-SHA256 under a key the DS and the relay share,
  over the group id, the admin's user id and an expiry); the relay checks it before any admin
  action.
- At begin the relay registers a fresh **writer secret** with the DS for the group (with the
  ticket). Every relay write (records, attachments, progress, finish) carries it as a bearer.
- Undo deletes the group's ingest records, references and writer on the DS and bumps the group's
  ingest reset counter, which every member's device follows by deleting its imported messages.
  The admin's device asks the relay to stop first (three tries). Whenever the DS answers the
  relay 401 (its writer is gone), the relay stops for good: the alarm is cleared, the bot leaves
  and the server is unbound. A step under way when Undo lands writes nothing back.
- A move copying or live for 180 days without Finish stops by itself the same way.

### What the relay stores

Per move (a `Move` Durable Object keyed by group id): the group ↔ server binding, the channel map,
backfill cursors, the Discord ids of the messages it last saw pinned, the Discord ids of the messages
whose reactions changed and are still to be read again (never who reacted, nor with what), the newest ingest public key, its id and signing key, job state and counters, the writer
secret, the invite URL, the emoji map (Discord emoji id → the group's shortcode and the picture's
content hash), and each copied author's server name and picture path with the stored picture's
reference (forgotten at Finish). The `Guild` object holds the reverse binding. No message content, no
attachment, no member list, no client address, nothing logged. Everything is deleted 7 days after
Finish or at once on Undo.

### Joining after Finish

Once a move is finished the bot has left the server, so no claim can prove membership any more:
the Discord invite stops admitting anyone. Newcomers ask to join (the existing join request), and an
admin assigns their old messages by hand. Claims still attribute history for members.

## Relay API (`pollis-discord-relay/`)

Every call is a `POST` with `{ group_id, ticket, … }`; the ticket comes from `POST /v1/ingest/ticket`
on the DS (admins only).

| Path | Body | Answer |
|---|---|---|
| `/v1/moves/begin` | `key: { key_id, public_key, signing_public }` | `{ authorize_url }` (registers a fresh writer with the DS) |
| `/v1/moves/preview` | — | `{ guild, channels }`: Discord's `GET /guilds/{id}` and `/channels`, trimmed |
| `/v1/moves/configure` | `channels: [{ discord_id, pollis_channel_id }]`, `invite_url`, `group_name`, `emoji?: [{ id, shortcode, hash }]` (at most 600) | `{ ok, channels }`; pins the invite, starts the copy; 400 on a malformed `emoji` |
| `/v1/moves/begin` (#2545) | `return: "page"`, `name_from_server` | as above; the callback answers with the result page; the writer carries `name_from_server` to the DS |
| `/v1/moves/remind` | `moved?`, `total?` | `{ posted }` (0 or 1: one channel), or 429 `remind_too_soon` |
| `/v1/moves/refetch` | — | `{ started, running, file_outcomes }` (counts: `brought`, `too_large`, `no_link`, `download_3xx`/`4xx`/`5xx`/`network`, `upload_failed`) |
| `/v1/moves/undo` | — | `{ ok }`: the bot leaves, the relay forgets the move |
| `/v1/moves/finish` | `lock_channels` | `{ ok }`: locks, records it on the DS, the bot leaves |
| `/v1/moves/member-roles` (#294) | `discord_user_id` | `{ roles }`: the roles they hold on the server, as a claim lists them; `[]` when they are not in it; 409 `not_linked` before Add to server or after Finish |
| `/v1/moves/key` | admin key ticket, `key_id`, `public_key`, `signing_public`, `sigs: [{ key_id, sig }]` (at most 16) | `{ ok, key_id, pinned }`; 403 `bad_signature`; 409 `key_behind`, `key_mismatch`, `key_unregistered`; every answer has the `key_id` the relay holds and the 4 most recently `pinned` entry ids, which may sign |

`GET /oauth/callback` with `state=move.<group>.<nonce>` ends Discord's Add to server on the result
page (or, for an older app, redirects to `pollis://discord-move?…`). Claims
(`/claim/start?n=…&ret=page-<h>&g=<server id>`, then `POST /claim/pickup { n, p }` →
`{ attestation } | { error } | { state: "waiting" }`) are as in `pollis-discord-relay/README.md`.
What became of the files is counted, never with a name or id: per move (`/v1/moves/refetch`
answers them as `file_outcomes`, which an admin's device writes to its diagnostics) and over all
moves (the `DiscordApi` object's `file_outcomes`).

The DS endpoints the relay writes through (`Audience::Relay` in `pollis-api/src/lib.rs`, writer
secret as `Authorization: Bearer pmw_…`): `/v1/relay/writer` (ticket, no bearer), `/v1/relay/bind`,
`/v1/relay/key`, `/v1/relay/link-error`, `/v1/relay/records`, `/v1/relay/progress`, `/v1/relay/attachments/claim`,
`/v1/relay/attachments/register`, `/v1/relay/finish`, `/v1/relay/member-roles` (#294). The clients' ones: `/v1/ingest/keystate`,
`/v1/read/ingest-keystate`, `/v1/ingest/ticket`, `/v1/read/discord-move`, `/v1/ingest/undo`,
`/v1/ingest/invite`, `/v1/read/ingest`, `/v1/read/ingest-pins`, `/v1/read/ingest-reactions`, `/v1/ingest/claim-role`, and
`ingest_pin_id` on `/v1/pins/pin` and `/v1/pins/unpin`, and `discord_role_id` on `/v1/roles/create` (#294).

## Testing on a device (dev only)

The dev relay (`wrangler.dev.jsonc` sets `TEST_SIGNIN=1`; prod never does,
`worker-tests/testsignin.test.ts`) stands in for Discord for **test servers** (ids of 17 digits
starting with 1, older than Discord itself), signing only with the dev claim key:

- **Add to server.** `discord_move_begin` on dev returns a page with the button **"Add Test Server"**
  (and "Use Discord instead"). Tapping it binds a fresh test server named **Test Server** (#general,
  #announcements, a private #staff, a voice channel, a "Text Channels" category, and the roles
  **Admins** and **Raid Team**, which anyone may mention) and returns to
  `pollis://discord-move?group=<id>&result=ok`. Review, configure, the copy (3 messages in each
  text channel, one each from Alice, Bob and Carol, the first in #general with a file), progress, Remind, Undo and Finish then run for real against
  the dev DS, over a fake Discord API.
- **Claim sign-in.** For a test server, `/claim/start` shows **"Sign in as Alice"**, **"Sign in as Bob
  (admin)"** and **"Sign in as Carol"**. Tapping one signs a real attestation for the device's own
  nonce with the dev claim key and returns to `pollis://discord-claim?attestation=…`. Bob holds
  Manage Server (the Admins role), so his claim makes him a Pollis admin and puts him in
  `@admins`; Alice and Carol hold Raid Team, so their claims put them in `@raid-team`.

### The test peer: a group that has already moved

`pollis-tui/examples/discord_move_peer.rs` moves a group from a test server through the dev relay
and the dev DS, with the real commands (both deployed; the DS needs `POLLIS_DS_DISCORD_MOVE_KEY`
and `POLLIS_DS_DISCORD_CLAIMS=dev`):

```bash
POLLIS_DATA_DIR=$(mktemp -d) POLLIS_DELIVERY_URL=https://api-dev.pollis.com \
POLLIS_GROUP_NAME="Moved" POLLIS_DEV_ACCESS_KEY=… \
cargo run -p pollis-tui --example discord_move_peer -- <peer-email> <device-email>
```

It creates the group with #general, moves a fresh test server's #general into it until the move is
`live` (the relay copies, seals and signs `Alice in #general, message 1`, `Bob in #general, message
2`, `Carol in #general, message 3`), makes the Discord invite and invites the device account by
email once it exists. It prints, in order: `PEER_ID=`, `PEER_HANDLE=`, `SERVER_NAME=Test Server`,
`INVITE_TOKEN=`, `ALICE_ID=`, `BOB_ID=`, `CAROL_ID=` (the test users' Discord ids), `ALICE_TEXT=`,
`BOB_TEXT=`, `TEST_SIGNIN_ALICE=`, `TEST_SIGNIN_BOB=`, `TEST_SIGNIN_CAROL=` (the sign-in page's button
texts), then `PEER_READY`. It then stays online, reading #general every 5 seconds, for
`POLLIS_PEER_STAY_SECS` (default 900; 0 exits at once): a device that joins does so at a newer
epoch, and a member's device that processes the join adds a wrap there, so the history opens
for it.

## Deploying

Order: the DS first (migrations `000068_discord_move`, `000069_ingest_record_sig` and
`000071_discord_move_link`, `000072_discord_move_name_owed_provisional`, the move key), then the relay (its begin
registers a writer with the DS), then the apps. A DS from this change with an older relay is
harmless; an older DS with this relay fails every move. Pins (migration `000074_ingest_pin`) follow
the same order: an older DS refuses a `pin` record, which stalls a move until the DS is deployed.
Reactions (migration `000076_ingest_reaction`) too: an older DS refuses a `reactions` record. The
apps that read them can ship in any order after the DS (an older one ignores them).
Roles (migrations `000075_group_tags` and `000077_admin_role`) follow
it too: the DS before the relay, whose claims then list roles (an older DS ignores them, so
claims fill no roles until it is deployed) and whose role changes it accepts (an older DS answers
`/v1/relay/member-roles` 404, which the relay ignores). An app from this change with an older
relay makes the roles but fills none from assignments (the relay answers `/v1/moves/member-roles`
404; the assignment itself stands). `DISCORD_MEMBER_INTENT` stays unset until the intent is on in
Discord's developer portal (see "Discord roles come across as roles"). The relay goes out before (or with) the
apps that send the emoji map: an older relay ignores it, so that move's emoji come into the group
but its text keeps Discord's raw `<:name:id>`. Imported authors' profiles need no DS change (the
picture rides as an ordinary file reference) and no order: an older app ignores the new fields,
and a newer app with an older relay shows what the records carry, as before. Secrets: `docs/deployments.md` → "Secrets:
where each one lives" → "The Discord move keys".

The dev relay calls the dev DS with its access key (`x-pollis-dev-key`, from the Secrets Store
secret `DISCORD_RELAY_DEV_DS_KEY`): the dev gate answers 404 without it, so a dev relay without
that key fails every move at begin. Prod binds no such key.
