# Notifications & Sound

How sound effects, OS notifications, unread badges, status-bar alerts, and overlay prompts are routed in Pollis.

## TL;DR

Every user-facing alert goes through one function: `notify(category, payload)` in `frontend/src/utils/notify.ts`. The function looks up a flat config table to decide which outputs to fire (sound, OS notification, badge, status-bar alert, overlay), applies cooldown + user prefs + OS permission, and dispatches.

To change behavior, edit one row in `CATEGORIES`. To add a new alert type, add one row.

## Architecture

```
RealtimeEvent (Rust → JS Channel)         Local action (e.g. self voice join)
            │                                          │
            ▼                                          ▼
   useLiveKitRealtime.ts                     voice/voiceBridge.ts
   classify event → call notify()       call notify('voice_self_join')
                              │                │
                              ▼                ▼
                      ┌──────────────────────────────┐
                      │      notify(category, payload)│  ← frontend/src/utils/notify.ts
                      │  • lookup CATEGORIES[cat]    │
                      │  • check pref + OS permission│
                      │  • check cooldown            │
                      │  • fire each output          │
                      └──────────────────────────────┘
                              │       │       │       │       │
                              ▼       ▼       ▼       ▼       ▼
                          play_sfx  notify  badge   alert   overlay
                          (Rust)   (Rust)   (MobX)    (MobX)    (MobX)
```

There is **no parallel dispatcher in Rust**. All decisions happen in JS. Rust is just the transport for LiveKit events (pushed through the `EventSink`/`ChannelSink` over a `tauri::ipc::Channel` to the renderer's `channelOn` subscriber) and the executor for sound (`play_sfx` rodio command). OS notifications fire through the bridge — the renderer calls `sendNotification({ title, body, icon })`, which routes to `tauri-plugin-notification`. That bridge call **escapes `&`, `<` and `>` in both the title and the body** (`utils/notificationText.ts`, #1095): a notification body is not plain text on Linux — the freedesktop spec allows a small HTML subset and `notify-rust` passes it verbatim — and every name interpolated into one (sender username, group name, inviter preferred name) is remote-controlled, so a group called `<img src=…>` would otherwise turn message receipt into a request from the victim's machine. Escaping at the bridge rather than at each i18n site is deliberate: it covers the next caller too. The DS also refuses to store such a name (`profile::is_valid_display_name` — bounded length, no control characters, no bidi overrides, no `<`/`>`, but `&` and non-Latin scripts allowed), so the escaping is defence in depth.

## The category table

The single source of truth (`frontend/src/utils/notify.ts`):

```ts
const CATEGORIES: Record<Category, CategoryConfig> = {
  direct_message:    { sound: 'ping',  osNotif: true,  badge: true, alert: true, cooldownMs: 2500 },
  channel_message:   { sound: 'ping',  osNotif: true,  badge: true,              cooldownMs: 2500, mutable: true, cooldownGroup: 'channel' },
  voice_other_join:  { sound: 'join'                                                              },
  voice_other_leave: { sound: 'leave'                                                             },
  voice_self_join:   { sound: 'join'                                                              },
  voice_self_leave:  { sound: 'leave'                                                             },
  dm_request:        { sound: 'ping',  osNotif: true,               alert: true                   },
  group_invite:      { sound: 'ping',  osNotif: true,               alert: true                   },
  enrollment:        { sound: 'ping',  osNotif: true,                            overlay: true    },
  incoming_call:     {                  osNotif: true,                            honorsRingtonePref: true },
  // @all in a group. Silenced by a mute like chatter (it is addressed to the
  // room, not to you). Badge is left to the accompanying new_message event so
  // a connected client doesn't double-count unread.
  all_mention:       { sound: 'ping',  osNotif: true,                            cooldownMs: 2500, mutable: true, cooldownGroup: 'channel' },
  // @username in a group (#843) — someone spoke to YOU by name, which is a
  // personal event, so it is treated like a DM rather than like channel
  // chatter: ping, OS notification, AND the status-bar alert that names the
  // sender. Deliberately louder than `all_mention` (addressed to a room, not
  // to you) — that alert is the difference. NOT mutable: a direct mention
  // reaches you in a muted channel (#1431).
  user_mention:      { sound: 'ping',  osNotif: true,               alert: true, cooldownMs: 2500, cooldownGroup: 'channel' },
  // #2531: a reaction to your message; cooldown per message (`cooldownKey`), silenced by a mute.
  reaction:          { sound: 'ping',  osNotif: true,               alert: true, cooldownMs: 10000, mutable: true },
};
```

### Output fields

| Field | What it does | Pref gate | Notes |
|---|---|---|---|
| `sound` | Plays a sfx (`'ping'`/`'join'`/`'leave'`, and the self-gate cues `'mute'`/`'unmute'`/`'deafen'`/`'undeafen'`) via the `play_sfx` Rust command | `allow_sound_effects` | Cooldownable |
| `osNotif` | Fires an OS notification banner via the bridge's `sendNotification` (→ `tauri-plugin-notification`) | `allow_desktop_notifications` + OS permission | Cooldownable |
| `alert` | Sets the blinking status-bar alert (`appStore.setStatusBarAlert`) | none | Cleared on navigation; a message alert (`direct_message`, `user_mention`, `reaction`) also clears when a cursor sync shows its conversation read on another device (#1628). A click opens the conversation (a channel's route for a channel id, else the DM), and a `reaction` alert's `messageId` at that message (`AppShell` → `useMessagePermalink().openPermalink`) |
| `overlay` | Sets `pendingEnrollmentApproval` so the UI takes over | none | Used only by enrollment |
| `honorsRingtonePref` | Gates the ringtone on the **device-local** call-ringtone toggle, independent of the account-level `allow_sound_effects` | `allowCallRingtone` | Used only by `incoming_call` |
| `cooldownMs` | Suppresses repeat sound + OS-notif within the window | — | Keyed by `(cooldownGroup ?? category, cooldownKey ?? roomId)`; `reaction` passes the message id as `cooldownKey` |
| `mutable` | Silenced (sound + OS notif) while `payload.roomId` is a muted channel (#1431); the badge still counts | `setMutedChannels` | `channel_message`, `all_mention` |

There is no `badge` field any more (#1628). Unread counts are Rust's (`get_unread_counts`, derived from the read cursor), refetched after every ingest, read and cursor sync and copied into `appStore.unreadCounts` whole; a local `incrementUnread` drifted from them and was never corrected, so it is gone (a guard in `frontend/tests/message-wake.test.ts` keeps it gone).
| `cooldownGroup` | Categories sharing a group share one cooldown per room | — | `channel`: the `new_message` and the mention ping one @mention raises make one sound and one banner |

### Conventions

1. **Anything with `osNotif: true` should also have `sound: 'ping'`.** Users always hear every system notification. Don't ship a silent OS banner. The one exception is `incoming_call`, which has no `sound` because it plays a *ringtone* on its own device-local gate (`honorsRingtonePref`) rather than a one-shot sfx — muting ringing on one device must not silence every other alert on it.
2. **Channel chatter pings by default; a noisy room is muted, not ignored (#1431).** Every channel message also pushes every other member's phones, so desktop matches: `channel_message` pings and raises an OS notification. A user who finds a channel too loud mutes it (per channel, per account, stored on the DS — see "Per-channel mute" below); a muted channel's chatter and `@all` only update the badge, while a direct `@username` still gets through. The account-wide `allow_desktop_notifications` preference still silences every OS banner on the device.
3. **`alert` is never cooldown-gated.** Only sound and OS notifications dedupe.

## Categorization (the call site)

The "which category does this event belong to" decision lives at the call site, not in the table. This keeps the table flat and event-shaped predicates (`isSelected`, `isOwnVoiceChannel`, own-message) out of the config.

In `useLiveKitRealtime.ts`, the `new_message` handler categorizes. The wake-up names no sender (§5) and is not always a message: a delivered or read receipt (#857) publishes the same `new_message` wake on purpose, because realtime data packets are not end-to-end encrypted (`RoomOptions::default()`), so a distinct type would tell the LiveKit server which wakes are receipts. So the handler announces only what the ingest itself reports as news (#1628): `ingest_*_envelopes` returns, per conversation, the newest message it stored for the first time that is someone else's, not deleted and past the read cursor. `runMessageWake` / `wakeAlerts` (`frontend/src/utils/messageWake.ts`, tested in `frontend/tests/message-wake.test.ts`) drop the conversation on screen and announce the rest; a channel ingest covers the whole group, so a sibling channel can be announced too. Before #1628 the handler read the newest local row back and alerted unless it was ours, so every receipt — and every device launch emits delivered receipts for its catch-up — re-announced an old message, even one already read on another device, and bumped a badge that never came back down.

```ts
await runMessageWake({
  ingest: () => ingestAndInvalidate(channelId, conversationId), // also refetches unread counts
  refreshUnread: () => {},
  selfId,
  isSelected: (id) => id === selectedChannelId || id === selectedConversationId,
  // `title` / `body` fall back to `chat:notify.newMessageTitle` / `.newMessageBody`
  // when the room name or preview is unavailable — see the localization note below.
  announce: (m) => notify(conversationId ? 'direct_message' : 'channel_message', { roomId: m.conversation_id, title, body, senderUsername }),
});
```

**After an outage (desktop).** Wake-ups are not replayed, so `realtime_reconnected` runs the same wake for its room (`wakeMessages`), after the read cursors are refreshed, so a message already read on the phone stays silent. Every room reconnects at once, so these alerts share one cooldown bucket: one sound and banner per category, and the badges show the rest. The sender's half: a sent message's wake-up goes through the DS when the sender's own room connection is down (`publish_sent_message_to_room`), and a signal through the DS is tried once more after a transient failure (`ds_livekit_send_data_twice`). A missed @mention alerts as an ordinary message, because its inbox ping is not replayed.

Mobile's wake (`useInboxRealtime`) only ingests: the ingest re-reads `get_unread_counts` (#1422, `mobile/hooks/queries/useUnread.ts`), and nothing is bumped locally, so a receipt or a message read elsewhere never badges; alerts on a phone are push notifications.

**Reads made on another device (#1628).** A running app learns them on window focus (desktop) / return to the foreground (mobile), on `realtime_reconnected`, and on the DS's `read_cursors_changed` nudge, which follows every cursor push: all run `refresh_read_cursors` (see `commands.md` → "Read state"), refetch the counts, and for each conversation that moved clear a status-bar message alert whose conversation is now read (desktop, `appStore.clearAlertIfRead`) or call `dismissConversationNotifications` (mobile). Playwright: `e2e/cross-device-unread.spec.ts`.

The voice handler categorizes:

```ts
if (event.user_id === currentUserIdRef.current) return;          // own join → handled in voiceBridge
if (event.channel_id !== activeVoiceChannelIdRef.current) return; // different room → noise
notify(event.type === 'voice_joined' ? 'voice_other_join' : 'voice_other_leave');
```

The membership handler reads the `kind` discriminator (see below):

```ts
if (event.kind === 'invite') {
  notify('group_invite', {
    roomId: event.conversation_id,
    title: i18n.t('channels:notify.inviteTitle'),
    body: inviteBody,
    senderUsername: event.inviter_username ?? i18n.t('nav:statusBar.someone'),
  });
}
```

**Notification copy is localized (#855).** Titles and bodies come from the
translation catalogues via `i18n.t()` rather than string literals — the direct
`i18n` instance, not `useTranslation`, because a notification is produced once
and never re-rendered (see `frontend/src/i18n/README.md`). The invite body in
particular is no longer a template literal: `${inviter} invited you${groupPart}`
became three complete-sentence keys chosen by an explicit branch
(`channels:notify.inviteBody` / `inviteBodyToGroup` / `inviteBodyUnknown`),
because a sentence assembled from fragments cannot be translated into a
language that orders those fragments differently.

`group_invite`'s `alert` needs a `senderUsername` to fire the status-bar alert (the gate is `alert && roomId && senderUsername`). Both the invite and DM-request pings carry the counterparty's public username on the wire — see the payload note below. Before #396 the DM-request alert showed a `'New DM'` placeholder and group invites raised no status-bar alert at all.

### Startup / offline reconcile (#396)

`notify()` is the *only* thing that sets the status-bar alert, and it fires exclusively off a live realtime event. So a pending DM-request / group-invite that landed while the app was closed — or before `connect_rooms` subscribed the inbox room — shows up in the bottom-bar badges (`StatusBarSummary` mounts `useDMRequests` / `usePendingInvites`, both `refetchOnWindowFocus`) but never lights the alert.

`StatusBarSummary` closes this gap with a small reconcile effect that mirrors "has a pending DM-request / group-invite" into `setStatusBarAlert(...)`, naming the real requester / inviter. It reuses the already-mounted, focus/reconnect-refetching queries — no extra focus/reconnect plumbing — so it re-evaluates at cold launch and whenever a refetch surfaces a new item. It only seeds when no alert is already showing, so a fresher event-driven alert is never clobbered and a dismissed alert isn't re-raised until the next refetch brings genuinely new pending data.

## Pref + permission flow

`useLiveKitRealtime.ts` owns the React-side state and pushes it into `notify.ts` via `setNotifyPrefs(...)`. The effect re-runs whenever `allow_sound_effects` or `allow_desktop_notifications` changes:

1. Read current prefs from `usePreferences()`.
2. Call the bridge's `isPermissionGranted` (→ `tauri-plugin-notification`) — if not granted *and* the user has notifications enabled, request permission via `requestPermission`.
3. Push `{ allowSound, allowOsNotif, osPermissionGranted }` into the dispatcher.

Result: toggling notifications "on" in Preferences → granting the OS prompt → next event uses the new state, no restart needed.

## Membership-changed `kind` discriminator

`MembershipChanged` is overloaded — it covers four wire-equivalent cases:

| Publisher | Audience | `kind` value | Notification |
|---|---|---|---|
| `send_group_invite` (`groups.rs:876`) | Invitee's personal inbox | `"invite"` | ping + OS notif |
| `approve_join_request` (`groups.rs:1177`) | Requester's personal inbox | `"approval"` | silent |
| `approve_join_request` (`groups.rs:1183`) | Group room | none | silent (refetch) |
| `accept_group_invite` (`groups.rs:951`) | Group room | none | silent (refetch) |
| `remove_member_from_group` (`groups.rs:444`) | Group room | none | silent (refetch) |
| `leave_group` (`groups.rs:515`) | Group room | none | silent (refetch) |

The Rust enum (`pollis-core/src/realtime.rs`):

```rust
MembershipChanged {
    conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    // Present on the `invite` kind (issue #396): who invited you, to where.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inviter_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_name: Option<String>,
},
```

Wire dispatch (`pollis-core/src/commands/livekit/mod.rs`) reads `kind` from the JSON payload. The two **private-inbox** pings are built by dedicated helpers in `livekit_signalling.rs` — `group_invite_inbox_payload` and `dm_created_inbox_payload` — rather than inline JSON, so their identity-bearing shape is unit-tested next to the `assert_no_identity` §5 tests.

**§5 exception — private inbox may carry identity.** The metadata-minimization rule (no sender/actor in a realtime ping) governs *shared-room* broadcasts. `dm_created` and the `invite` kind are sent to the recipient's single-subscriber inbox room (`inbox-{userId}`), so they deliberately carry the counterparty's **public** username (`sender_username` / `inviter_username`) + `group_name` — the same directory metadata `get_pending_invites` and the DM-request query already return. `membership_changed_payload` (the group-room broadcast) stays routing-only.

**Who the identity comes from — never the sending client.** Every inbox ping goes through `POST /v1/livekit/send-data`, where the DS strips every identity key the client sent (`sender_id`, `sender_username`, `caller_id`, `caller_username`, `inviter_username`, `group_name`, …) and, for the inbox kinds that name their actor (`dm_created`, `membership_changed`, `all_mention`, `user_mention`, `call_invite`), stamps the **verified signer** back in as `sender_id` + `sender_username` (from `users`; `group_name` from `groups`), plus the same values under the legacy per-kind keys. The DS also refuses a target the signer may not reach — another user's inbox needs a shared DM / group / pending invite and no block either way; `call_invite` needs an accepted DM or a shared group — and refuses `enrollment_requested` from any client (it is DS-originated, `bootstrap::enrollment_request`). `dispatch_data` then attributes `call_invite` / `dm_created` / the `invite` kind from that stamp when the packet has no participant, or from the publishing participant when it has one, and drops a `call_invite` with neither. `all_mention`, `user_mention` and `device_revoked` are accepted from the DS only (a participant copy is dropped: any member can publish into a shared room). "From the DS" means the packet had NO participant (`PacketSource::Server`); a participant whose identity did not resolve is still a client (`PacketSource::Participant(None)`), so no DS-only kind is taken from it and no actor-naming kind reads its body's sender. The DS takes a mention only to an inbox, naming a channel whose group both the signer and the recipient are in and that group's id, and `device_revoked` only to the signer's own inbox (`broker::kind_fits_target`); the desktop also drops a mention for a channel it does not list after one fresh read of the list (it may not have loaded yet, or the channel is new), and re-checks a revocation at most once per 5 s (`performance.now()`, the call bounded at 15 s so a hung one cannot pin it; `utils/realtimeGuards.ts`). Before, the mentions and `device_revoked` had no dispatch arm and never reached the desktop renderer; `livekit::tests::every_sent_kind_has_a_dispatch_arm` now fails for any kind the core or the DS sends that the dispatch drops; it drops `enrollment_requested` from any participant, and passes on its `link_id` (set on a QR-link request, which the UI must not answer with the typed-code takeover) but never its `verification_code` (#1096). See `secrets-broker.md`.

The frontend type narrows it:

```ts
| {
    type: 'membership_changed';
    conversation_id?: string | null;
    kind?: 'invite' | 'approval' | null;
    inviter_username?: string | null;
    group_name?: string | null;
  }
```

When adding a new use of `MembershipChanged`, decide whether the receiver wants a notification. If yes, define a new `kind` value, set it on the publisher, and add the corresponding `notify(...)` call in the membership handler. If no, omit `kind` and the receiver will silently invalidate queries.

## Incoming-call takeover (#1639)

A ringing 1:1 call (`call_invite` → `appStore.incomingCall`) also replaces the
screen with a full-page caller ID: the route `/incoming-call/$callId`
(`frontend/src/pages/IncomingCallPage.tsx`), never an overlay. It is pushed onto
the memory history by `useIncomingCallTakeover` (mounted in `AppShell`), so app
state (stores, query cache, composer drafts, a terminal session) is untouched and
returning is one `history.back()` to exactly where the user was. Accept /
Decline are the same functions the status-bar alert calls
(`frontend/src/voice/incomingCall.ts`); Accept *replaces* the takeover entry with
`/call/$callId`, so Back from the call skips it.

- **Warm-up:** hovering (pointer-enter) or focusing Accept calls
  `warmVoiceChannel(call.roomName)` → `prepare_voice_connection`, the same #176
  warm-up group voice rows and the DM call button use: the DS token is pre-minted
  and DNS/TLS primed, and `join_voice_channel` consumes it for the same room.
- **Exit:** when the call stops ringing (declined here or in the status bar, the
  caller's `call_canceled`, or answered on another device via
  `dismiss_call_on_my_devices`) the takeover steps back; a stale entry reached
  by Back does the same. A different call ringing replaces it in place.
- **Never forced twice:** a call whose takeover was shown once does not re-take
  the screen if the user navigates away from it; the status-bar alert stays.
  No takeover while already in that call's room or on its `/call` page.
- **Setting:** `incoming_call_takeover` in the synced preferences blob, default
  on; Preferences → Notifications → "Full-screen incoming calls". The hook waits
  for the preference to load so "off" never flashes a takeover. Off changes
  nothing else: the status-bar alert, ringtone (`honorsRingtonePref`) and OS
  notification behave exactly as before. Mobile does not render calls (voice is
  desktop-only by product decision); its preference writes merge, so the key
  survives them.

Pure decisions (`shouldTakeOver`, `takeoverExit`) live in
`frontend/src/utils/incomingCallTakeover.ts`, pinned by
`frontend/tests/incoming-call-takeover.test.ts`; the UI by
`e2e/incoming-call-takeover.spec.ts`, and the real two-client path by
`e2e/two-client-call.js` (B answers from the takeover).

## Caller ringback (#1901)

While a 1:1 DM call rings the other side, the caller hears the same looping
ringtone the callee hears (`assets/sfx/call.wav`).

- **Playback** is Rust's, beside the incoming ringtone: `start_ringback` /
  `stop_ringback` in `pollis-core/src/commands/sfx.rs` loop that clip, in a slot of its own, on the same
  rodio output handle as every other sound effect. Each looping tone
  (`LoopingTone`) has its own slot, so ringing and ringback never stop each other.
- **When:** `ringbackWanted` (`frontend/src/voice/ringback.ts`) is true while
  `appStore.outgoingCall` is set (only the DM call button sets it, so group and
  channel voice never ring back), this device is joining or in that call's
  `call-<id>` room, nobody else has joined it, and `allow_sound_effects` is on.
  The device-local ringtone toggle is for incoming calls only and does not apply.
  `useCallRingback` (mounted in `AppShell`) feeds it through a MobX `autorun` into
  `Ringback`, which issues exactly one start per ring and one stop when it ends.
- **Ends:** answered (the callee joins the room), declined or cancelled
  (`call_canceled` clears `outgoingCall`), timed out (`Call.tsx` leaves after 30 s
  alone), hung up (leaving the room), or the call screen closed (its backstop
  `cancel_call`). Logging out unmounts the shell, which stops it too.
- **Desktop only.** Voice and video are excluded on mobile by product decision.

Pinned by `frontend/tests/call-ringback.test.ts` (the decision and the start/stop
machine), `e2e/call-ringback.spec.ts` (start on ring; stop on answer, decline,
cancel, timeout and hang-up; silent for group voice and with sound effects off),
and the Rust slot tests in `sfx.rs`.

## Adding a new alert

1. **Add a row to `CATEGORIES`** in `frontend/src/utils/notify.ts`:
   ```ts
   friend_online: { sound: 'ping', osNotif: true, cooldownMs: 60000 },
   ```
2. **Add the literal to the `Category` union** in the same file.
3. **Call `notify('friend_online', { ... })`** at the appropriate event handler.

That's it. No new branches, no new refs, no new pref handling. If you need a new output type (e.g., a system-tray flash), add a column to `CategoryConfig`, handle it in the dispatcher, then opt categories in.

## Cooldown semantics

Cooldown is keyed by `${cooldownGroup ?? category}:${roomId ?? '_global'}`; `channel_message`, `all_mention` and `user_mention` share the `channel` group, so one @mention (which arrives as both a `new_message` and a mention ping) sounds once. It applies only to sound and OS notification — never to badge, alert, or overlay. The cooldown timestamp is recorded only when *something actually fired* (i.e., pref + permission allowed it). This means:

- A 10-message burst from one DM pings once, OS-notifies once, but badges 10 times.
- A burst across two DM rooms pings twice (different cooldown buckets).
- If sound is disabled but OS notif is enabled, the OS notification still fires and starts the cooldown.

## Mentions (#843) and who gets pushed (#1431)

Mentions are decided **in Rust**, in `pollis-core/src/commands/messages/send.rs`:

- `mention_audience(is_channel, content, members)` returns `Everyone` (a DM, or
  a channel `@all`), `Only(user_ids)` (a channel naming specific members), or
  `Nobody` (ordinary channel chatter). It drives the inbox ping: `all_mention`
  to every member, or `user_mention` to just the named ones. A member named
  directly inside an `@all` gets the `user_mention` instead of the
  `all_mention`, because that is the ping that gets through a mute.
- `direct_mentions(content, members)` is the list of members named by
  `@username` (whether or not the message also says `@all`).

**Every channel message pushes every other member (#1431).** The send carries
`push_to: Some([])` (everyone) and `push_mentions: Some(direct_mentions)`; the
DS (`pollis_delivery::push::PushAudience::from_send` → `push_recipients`)
takes every member but the sender, intersects with any `push_to` subset (so it
can only ever remove recipients), then drops each member who muted the channel
unless `push_mentions` names them. A DM sends no mention list; nobody can mute
one.

**Backward compatibility.** A client from before #1431 sends `None` for
ordinary chatter (still: no push), `Some([])` for `@all` (the mute applies), and
`Some([ids])` with no `push_mentions` for `@username` — read as "only these, and
they are the mention list", so they get through a mute exactly as before.

## Per-channel mute (#1431)

A row in `channel_mute (user_id, channel_id)` (migration 000038) — the row's
existence is the mute. Per account, not per device: `set_channel_muted` writes
it through `POST /v1/channel-mutes/set` (only for a group channel the caller is
a member of; a DM or group id is refused), `list_muted_channels` reads it back
through `POST /v1/read/channel-mutes`, and after every write the DS sends
`channel_mutes_changed` to the owner's `inbox-<user>` room (DS-originated; a
participant-published copy is dropped) so the account's other devices refetch.
Rows go when the member leaves or is removed, with the channel, and with the
account (`teardown.rs`).

- **Desktop:** the bell in the channel header (`channel-mute-toggle`) toggles
  it; the sidebar and the group's channel list draw a muted channel in the
  muted tier with a bell-off mark (`sidebar-channel-muted-<id>`).
  `useLiveKitRealtime` mirrors `useMutedChannels` into `notify.ts`
  (`setMutedChannels`), which silences `mutable` categories for that room.
- **Mobile:** the channel's "More" sheet carries the switch
  (`toggle-channel-mute`); the group panel dims the row and marks it with a
  bell-off glyph (its id becomes `row-channel-<id>-muted`). Pushes — the only
  OS notifications mobile raises, backgrounded or foreground — are already
  filtered by the DS.

**Mentions cannot leak.** `members` is the roster of the conversation the
sender already belongs to, so an `@name` matching nobody in the room resolves
to nothing on both the server and the client. The composer's suggestion list
is derived from the same roster (`useMentionCandidates`) — there is
deliberately no username lookup behind it, because a directory search would let
anyone enumerate users outside their own groups and DMs just by typing.

Client side, `MessageBody` tokenizes only mentions that resolve, so a
highlighted token always means a real person was actually notified. Your own
mention (and `@all`, which addresses you too) renders as a filled accent block;
someone else's renders as a quiet tinted chip.

Composer UX branches per skin (`useSkin()`): terminal gets a ghosted inline
autosuggest accepted with Tab — the fish / zsh-autosuggestions idiom, offered
only when the caret is at the end of the line — and Modern gets the
Slack-style list above the composer (arrows / Enter / Tab / Esc). Neither is a
modal, a portal, or a fixed overlay.

## Channel calls never notify (#2557)

Every group channel holds text and, on desktop, can host a call (one channel kind). The rules:

- **Starting or joining a call notifies nobody.** Joining is `voiceSession.setIntent` on the
  channel id (`frontend/src/voice/channelCall.ts`); nothing is posted, pushed or written to
  the history: there is no "started a call" line. The group room's `voice_joined` /
  `voice_left` only refresh rosters and cue the join/leave sound for those already in that call.
- **Messages during a call** notify as usual for people not in it, and not for people in it.
  Desktop: `channel_message`, `all_mention` and `user_mention` carry `quietInCall`, and
  `notify()` drops them when `payload.roomId` is the channel whose call this device is in
  (`quietForCall` in `utils/notificationRules.ts`). Push: the DS asks LiveKit who is in the
  channel's call (`broker::call_members_for_push`, voice participants only, under a 2 s
  timeout; slow or failing LiveKit means nobody is skipped) and leaves them out of the fan-out
  (`PushAudience::in_call`), named in the message or not. A DM's calls are rooms of their own,
  so a DM message is never skipped this way.

## Messages from another platform never notify (#2429)

A message that carries an origin (imported history from Slack, Telegram or Matrix, or a Discord
bridge's forward; the `0xFA` trailer, stored as `message.forward_origin` / `origin_source_id`)
appears in its channel like any other and notifies nobody. The DS cannot read the origin, so it is
enforced at both ends:

- **Sender** (`messages/send.rs` `deliver_queued`, which every send path reaches, the import's
  `send_imported_message` and the bot runtime's `send_message_with_origin` included): `push_audience`
  sends `push_to: None, push_mentions: None` (the DS pushes nobody), and no `all_mention` /
  `user_mention` inbox ping goes out, whatever `@` the text holds.
- **Receivers**, after decrypting, so an older sender that still asked for a push cannot make one
  notify: `UNREAD_COUNTS_SQL` and `newest_unread_of` (`read_state.rs`) skip rows with an
  `origin_source_id`, so there is no badge and no desktop or in-app alert (the renderer only
  announces what `newest_unread_of` names); the push fetch (`notify/fetch.rs`) returns such a row
  as `muted`, never `mention`, so Android posts nothing, and the iOS extension, which cannot drop a
  push it was sent, shows only the generic text. The unread count stays index-only:
  `idx_message_conversation_order_v2` carries `origin_source_id`.
- Not covered: an older sender's mention ping (it names no message, so a receiver cannot tell);
  it goes away as senders update.

## Clearing read push notifications (#1508)

A phone's message notification used to stay in the tray after the message was
read, unless it was the very notification the user tapped: opening the
conversation from the list, Search or a link, or reading it on desktop or
another phone, left it there. Slack/Discord behaviour is now the rule — once a
conversation is read on **any** client, its notifications leave **every**
phone's tray. Four paths, all matching on the notification's opaque handle `h`
(#1122), never on a conversation id:

1. **This phone read it.** `markConversationRead` (`mobile/hooks/queries/useUnread.ts`,
   every route: tray tap, list, Search, link, the open chat as messages arrive)
   calls `dismissConversationNotifications` (`mobile/lib/push/index.ts`), which
   clears the ones that name that conversation themselves, with no network
   (#2612, `conversationOfPresented`): Android's local-only extras
   (`pollis.conversation`, or `pollis.reaction_conversation` for a reaction), iOS's
   thread id. Only a notification that names none (the generic "New message") has
   its handle resolved with the same `resolve_push_handle` a tap uses (cached in
   core, resent once after a connection failure). Asking the DS for every one left
   the notification behind when the phone woke onto an open chat over a dead
   connection. On Android `setOpenConversation` also clears the chat natively as it
   comes on screen, under the lock a push's "is this chat open" check and post
   take, so one posted at that moment does not stay.
   Only those already posted when it was read (`postedBy`, `lib/push/dismiss.ts`,
   against the read time taken before the first await; #2531): Android freezes a
   backgrounded app, so a dismissal started as the user left a chat could finish
   only when the next push thawed the process, and used to take that push's
   notification with it. `markConversationRead` itself does nothing unless the
   app is in the foreground (`readsNow`, `lib/unread.ts`): no local mark, no
   cursor push, no dismissal; read receipts were already held while not active
   (`useReadReceipts`).
2. **Any client read it.** `pollis-core`'s `mark_conversation_read`, when the
   cursor moves, queues the conversation (`commands::push::schedule_push_dismiss`,
   2 s debounce) and reports `{ conversation_id, read_secs_ago, through }` to
   `POST /v1/push/dismiss`. The DS stamps the user's handles minted before the
   read, or (#2056) for a message at or before `through`, the read position and sends every token of theirs one **silent, data-only** push
   `{ d: [handles] }` (no title or body, `priority: normal`, iOS
   `contentAvailable`), coalesced per user (`push::DISMISS_COALESCE`, 2 s).
   On the phone, the expo-notifications background task
   (`mobile/lib/push/dismissTask.ts`, registered from the app entry
   `mobile/index.ts` before expo-router loads) clears those handles from the
   tray — in the foreground, in the background and, on Android, with the app
   killed (headless JS); no bridge, no unlock, no network needed.
3. **The silent push never arrived** (iOS does not wake a force-quit app;
   Android may hold a normal-priority push in Doze). On landing in the app and
   every return to the foreground, `reconcileReadNotifications` sends the tray's
   handles to `dismissed_push_handles` → `POST /v1/push/dismissed` and clears
   the ones the DS recorded as read. It never guesses from local unread counts:
   a message not yet ingested on this device would look read.
4. **A running phone learns the read from the cursor sync (#1628).** When
   `refresh_read_cursors` — on the DS's `read_cursors_changed` nudge, a
   realtime reconnect, landing in the app or a return to the foreground —
   moves a conversation's cursor, `refreshReadCursors` calls
   `dismissConversationNotifications` for it. This keys on the cursor having
   moved, which only a read on another device does, never on local counts.

**Finding a notification's handle in the tray.** iOS keeps the payload on a
delivered notification, so `data.h` is there. On Android a notification the
app presented itself (foreground) keeps it too, but one the system posted while
the app was in the background keeps none of the payload — only its tag — so
the DS tags every Android message push with its handle, and
`mobile/lib/push/dismiss.ts` reads it back from expo-notifications' foreign
identifier (`expo-notifications://foreign_notifications?tag=<h>&id=0`). A
per-conversation tag (or `collapseId`) would have been simpler and is exactly
what #1122 removed: a stable value the providers could count.

**Privacy.** The silent push carries only handles the providers already saw on
the original notifications — they learn which notifications were read, never a
conversation and never content. The DS learns that the user read a
conversation at about that time, which the read-receipt envelope (#892, on by
default) already tells it; the encrypted read-cursor blob stays opaque.

**Compatibility.** A build without the task ignores the silent push: no
title/body means expo-notifications never presents it (on every SDK we have
shipped, 55 and 57), and nothing listens for data-only messages. A client from
before this change never calls the new endpoints; a new client against an old
DS gets a 404, which is best-effort (kept and retried with the next read). The
mobile half needs a store build (pollis-core change + the expo-task-manager
native module + the iOS `remote-notification` background mode + an R8 keep
rule for expo's headless app loader, without which a minified Android build
crashed on the first silent push to a killed app).

**Desktop** raises no push and registers no token; its part is the core report
above, so reading on desktop clears the phone.

## Fire and clear rules across devices (#2056)

One read cursor per conversation, shared by every device of the account (#844, #1628); every
surface below derives from it. Reference: Slack (desktop activity holds mobile pushes until the
desktop goes idle), Discord (read only with the newest message in view), Signal (a read on one
device clears the others' notifications). The full model is on #2056.

**Actively reading** (desktop) = window focused, document visible, input in the last 2 minutes
(`IDLE_AFTER_MS`), the conversation on screen, its newest message in view (log at its live tail,
scrolled to within a row of the bottom). `frontend/src/stores/userActivityStore.ts` holds focus,
visibility and idle (one re-armed timeout, never a poll); the pure decisions are
`frontend/src/utils/notificationRules.ts` (`shouldMarkRead`, `activityReportDue`).

| Mechanism | Fires | Clears |
| --- | --- | --- |
| Unread badge (row, section header, bottom bar, dock/taskbar/tray, phone lists) | A message from someone else past the cursor | Cursor moves: desktop `useReadWhileViewing` (in `MessageList`) marks read whenever the user is actively reading — open, arrival, refocus, return from idle, scroll to bottom; mobile on open, on arrival while the chat is on screen **and the app is in the foreground** (`readsOnArrival`), on returning to the foreground in that chat, on leaving. Other devices learn it from the cursor sync. |
| Desktop OS notification / status-bar alert | New message, unless the conversation is being actively read (`isSelected` in the wake handler is "selected AND `userActivityStore.isActive`"; a mention in the actively read channel is skipped too). A blurred, hidden or idle window alerts even for the conversation on screen. Mute and prefs as before. | Alert clears when its conversation is read anywhere (`clearAlertIfRead`). |
| Mobile push | DS, per recipient: not the sender, not muted-unless-named, and **not while any of the recipient's devices is active** — then the push is held. | Read anywhere → `POST /v1/push/dismiss` names the read **position**; the DS clears every push for a message at or before it and drops the held push. |
| Held push | When the user's last active device reports inactive, or its report lapses (2 min), or at DS boot: one push per conversation still held. | Dropped by a read of the conversation first. |
| Phone presentation | Rich fetch pulls the cursors (`pull_read_cursors`, no push) before choosing previews; an item already read is `read: true` and `muted: true`, so Android posts nothing and iOS drops it too: the extension carries the filtering entitlement (#2065) and delivers empty content (a build made with `POLLIS_IOS_NSE_FILTERING=off` shows the generic text, passive, which the dismissal then clears). A push that arrives after its message was read (the fetch stores nothing new for it) is answered `"dismissed": true` when the DS has dismissed its handle (`push_handle.dismissed_at`, carried on `/v1/push/fetch`): Android posts nothing (`Plan.Silent`) and neither does iOS (empty content, #2065); without the filtering entitlement iOS shows the generic text **passive** (no sound, no banner, relevance 0) for the reconcile to clear. Likewise `"covered": true` when an earlier push's fetch on this device already showed the handle's message (a burst: the first fetch stores and shows every message, the rest find nothing new). An empty answer without either, and every failed fetch, keeps the generic banner, so a message never vanishes unannounced. Device proof: `mobile/scripts/maestro-late-push.sh`. iOS's foreground handler no longer presents a push for the chat on screen (`presentInForeground`), matching Android's native handler. | #1508's four paths. |

**Active reports.** Desktop only: `useActivityReport` (AppShell) calls `report_push_activity`
→ `POST /v1/push/activity` `{ user_id, active }` (device-signed, self-scoped) on every change
(focus, blur, hide, idle, page hide, sign-out) and, while active, on input at most once a minute
(`RENEW_MS`) — never on a timer. `pollis_delivery::push_hold` keeps `user → device → active until`
in memory only (never written or logged), each report good for `ACTIVITY_TTL_SECS` (120 s); a
one-shot task after the TTL releases the user's holds if nobody renewed. Phones never report:
their own alerts are pushes, so holding them for a foreground phone would silence it.

**Held pushes** live in `push_held` (000056), one row per (user, conversation), newest message
wins (`(sent_at, id)` order, so a late older send never replaces it). A release claims each row
by deleting it only if it still names the same message, then pushes it — so two releases never
push twice and a newer hold that lands meanwhile waits for the next release. A hold that cannot
be written is pushed at once; a DS restart sends everything held (`spawn_boot_release`), since
after one nobody is active. Rows go with account deletion and conversation teardown.

**Dismiss by position.** `push_handle` records `message_id` / `message_sent_at` (the envelope's
own, 000056). `DismissEntry.through` (`ReadPosition { sent_at, message_id }`, from
`mark_conversation_read_at`) clears every handle at or before it whatever the clocks say; the
old time cutoff (`read_secs_ago`) still applies alongside, so an older client, or a handle minted
before 000056, behaves as before. Before this, a read within ~2 s of arrival — exactly the case
of reading an open conversation — never cleared that message's push.

**Handles and tickets are written in batches (#2182).** `push::mint_push_handles_for` (every
caller: the channel/DM fan-out, the held-push release, the DM-request pushes) mints one random
handle per recipient in memory, then writes them with ONE autocommit multi-row INSERT per 83
recipients (6 binds a row, under the 500-bind cap), each committed before the first push is
posted, so a tap always resolves; nothing holds a transaction across the Expo call. A chunk that
fails is written again one row at a time, after a transient error on a new stream and socket, so
everyone who can get a handle still does (no handle, no `h`, as before); `ON CONFLICT(handle) DO
NOTHING` makes that retry safe if the batch had landed after all. Each Expo batch's ok tickets are
one `INSERT OR IGNORE` too, best-effort. A 200-member channel's fan-out was ~607 sequential
round trips (first push ~3.8 s after the send at 15 ms RTT); it is now ~17. Each row still
records its own `message_id` / `message_sent_at`, and the payload still names nothing but `h`.

**Edge cases.** Scrolled up or in an older window: unread, alerts. Threads: replies share the
conversation's cursor. Mentions follow the same rules; only the existing mute bypass differs.
Several devices: any active desktop holds the account's pushes; each device reports for itself.
Offline devices: ingest, then cursor sync, so nothing read elsewhere alerts; a phone that missed
dismissals reconciles on launch and foreground.

**Compatibility.** Every wire change is additive: `through` is skipped when absent and ignored
by an older DS; `/v1/push/activity` answers 404 on an older DS (best-effort, pushes just go out);
`Item.read` is additive and the item is also `muted` for older hosts. Tests:
`pollis-delivery/src/push.rs` (`an_active_user_is_held_and_released_when_inactive`,
`a_read_drops_the_held_push`, `activity_is_per_device_and_lapses`,
`a_read_clears_pushes_up_to_its_message_whatever_the_clock`), `frontend/tests/notification-rules.test.ts`,
`mobile/tests/notification-rules.test.ts`, Playwright `e2e/notification-rules.spec.ts`.

## DM requests (#1734)

A phone is told when someone sends it a message request, the way Signal and
Discord do, and a tap opens the request list (`dm/requests`), never a chat the
user has not accepted. Before #1734 creating a request pushed nothing (the DS
pushed only from `POST /v1/messages/send`), and every message in a pending
request pushed the recipient as an ordinary `dm`: a rich phone showed its
preview, and a tap opened the unaccepted chat.

**When the DS pushes (`pollis_delivery::push`).**

- **Created.** `POST /v1/dm/create` (a new DM, not one the 2-person dedupe
  returned) and `POST /v1/dm/add` (a member not already there) spawn
  `notify_dm_request` for each pending recipient. Only tokens with the
  `dm_request` capability are pushed: before #1734 a request pushed nothing,
  and an older build still gets nothing here.
- **First message.** On a DM send, `dm_push_plan` splits the recipients: an
  accepted member gets the ordinary `dm` push; a pending member is pushed only
  by the send that claims `dm_channel_member.request_pushed_at` (migration
  000044, an atomic `UPDATE … WHERE request_pushed_at IS NULL`). A capable token
  gets a `dm_request` handle, any other the plain `dm` push it always got.
  Every later message while pending pushes nobody, so a stranger cannot fill a
  lock screen. Accepting clears the stamp (`reset_request_push`), so a request
  that comes back later (a block resets the blocker's `accepted_at`; an unblock
  resurfaces it as a request) is pushed once more.
- **Blocks.** No push in either direction across a block, for the request or
  any DM message (`dm_push_plan`, `notify_dm_request_at`). Before #1734 a blocked
  user could still send into a shared DM and the blocker was pushed for each.
- DMs cannot be muted, so a mute never applies.

The wire is unchanged: `{h}` plus the generic "New message" text (rich tokens:
iOS `mutableContent`, Android data-only), exactly as every push. Only the
handle's stored kind differs — `push_handle.kind = "dm_request"`, returned by
`/v1/push/resolve` — so the providers learn nothing new.

**What the phone shows.** `pollis_notify_fetch` resolves a `dm_request` handle
to ONE item with `kind: "dm_request"` (additive field; every other item says
`"message"`): `sender_name` is the requester's display name (`preferred_name`,
else username; the requester is the member's `added_by`, else the DM's
creator, read through `catch_up` and `/v1/directory/users`, retried on the
network like the ingest), with an empty body and `message_id`. It fetches and
decrypts nothing for the request, in any mode. "Nothing" returns before the
lookup, so no name either. Hosts show title "Message request", body
"<name> wants to message you" (`mobile.push.requestTitle` / `requestBody`):

- **iOS NSE:** a plain banner (no `INSendMessageIntent`: not a contact's
  message yet), `threadIdentifier` = the DM.
- **Android:** `RichPush.Plan.Request` → `RichPushNotifier.request`, the letter
  avatar as large icon, same tag = `h` and tap intent (`PushTapActivity`) as
  every post, and it replaces the request's earlier notification, so creation
  then first message is one notification.
- **Generic** (no rich support, a failure, "Nothing"): "New message"; the tap
  still routes to the list.

**Tap and foreground.** `usePushNotifications` routes by the resolved kind
(`lib/push/tapNavigation.ts` → `tapTarget` / `requestsTapNavigation`): a
`dm_request` pushes `/dm/requests` (replacing a chat on top, nothing if the
list is already open), on iPhone, iPad and Android alike, including taps that
cold-start the app and Android's `PushTapActivity` path. A `dm_request` push in
the foreground refreshes the request list and the Direct badge instead of
ingesting.

**Clearing it (#1508's mechanism).** The DS dismisses server-side: accept
(`/v1/dm/accept`), leaving the DM (`/v1/dm/leave`, i.e. declining), removal
(`/v1/dm/remove`) and block (`/v1/blocks/add`, every DM shared with the
blocked user) stamp the user's handles for the DM and send the coalesced
silent `{d}` push to all their devices (`dismiss_conversations_now`). Leave
and removal read the handles before the write, since a teardown deletes them,
and stamp only after it landed. On the phone that acted, accept and block also
clear the tray at once (`dismissConversationNotifications`). Desktop's accept
and block reach the same DS paths, so acting on desktop clears the phone.

**Compatibility.** Gated on the `dm_request` push capability (bit 1 of
`push_token.caps`), which a binary claims only from its embedded
`extra.dmRequestPush` (`mobile/app.json`, read by `lib/push/caps.ts`). A token
without it — every build up to and including iOS 1.0.20 / Android 1.0.29 —
gets no push at creation, and the request's first message as the same `dm`
push it got before; it is no longer pushed for later messages while pending,
or across a block, which only removes pushes. A DS without migration 000044
cannot claim the stamp and pushes every pending message, as before. The DS
half can ship first; the core, NSE, Android and routing halves need a store
build (the fingerprint changes, so no OTA reaches older binaries).

Tests: `pollis-delivery/src/push.rs` (`a_new_request_pushes_the_pending_member_on_capable_devices_only`,
`a_pending_request_pushes_its_first_message_only`, `an_accepted_request_pushes_every_message_normally`,
`a_blocked_pair_is_never_pushed`, `a_request_that_comes_back_is_pushed_once_again`,
`exactly_one_send_claims_the_request_push`, `before_the_migration_…`,
`settling_a_request_dismisses_its_notification_everywhere`);
`src-tauri/tests/flows/rich_push.rs::a_dm_request_shows_the_requester_and_never_a_preview`;
the NSE harness; `RichPushTest.aDmRequestIsARequestPlan`; `mobile/tests/dm-request-push.test.ts`.

## Android rich push (#1599)

A capable Android build registers its token with `caps: ["rich"]`
(`mobile/lib/push/caps.ts`, only when the binary's embedded config has
`extra.richPush.android`, which `mobile/plugins/withRichPush.js` sets). The DS
then sends it a **data-only**, high-priority `{h}` instead of the generic alert,
so the app, not the system, posts the notification.

- **One FCM service.** `com.pollisnative.push.PollisMessagingService`
  (pollis-native module) *subclasses* expo-notifications'
  `ExpoFirebaseMessagingService`, and `withRichPush.js` removes expo's own
  `<service>` from the app manifest (`tools:node="remove"`), so FCM has exactly
  one `MESSAGING_EVENT` target instead of two services ranked by intent-filter
  priority (expo's is `-1`). `RichPush.richHandle` claims a message only when it
  has no notification block, no Expo `title`/`message`, and an `h` (top level,
  or inside the Expo push service's JSON `body`). Everything else — today's
  alert pushes, the `{d}` dismissals, `onNewToken`, `onDeletedMessages` — goes to
  `super`, i.e. expo, unchanged. In the foreground a rich push also goes to
  `super` so JS's received listener still ingests; the JS handler presents no
  title-less push (`mobile/lib/push/presentation.ts`), so nothing doubles.
- **Fetch.** `RichPushHandler` calls `pollis_notify_fetch` through the JNI shim
  in `pollis-native/android/cpp-adapter.cpp` (`PollisNotify.nativeFetch`,
  UTF-8 bytes back, not a modified-UTF-8 jstring), with data dir =
  `filesDir + "/"` — exactly what `lib/native/bridge.ts` gives `init_pollis`.
  The same `.so` serves the JSI bridge, so a warm process shares the app's core
  and a cold one (FCM started it, no React) initialises it headless; the core's
  `state.lock` keeps the two from racing. Budget: the whole handler finishes in
  8.5 s (FCM allows ~10 s for a high-priority data message), the core gets that
  minus 0.7 s and minus any time queued behind the previous push (one fetch at a
  time). Not WorkManager: an expedited job adds a dependency and quota. If the
  fetch overruns, the generic text is posted at the deadline and a late result
  replaces it in place (same tag, `setOnlyAlertOnce`). A fetch that fails on the
  network is retried (250 ms, doubling to 1.5 s) until the deadline
  (`notify::fetch::retry_on_network`): a backgrounded app's lookups fail with "No
  address associated with hostname" while Android blocks its network, and the
  push's exemption may arrive a moment late (#1672). Every fetch logs
  `[notify] push fetch: ok mode=… items=… in …ms` or `failed <reason>`, and a
  network failure or overrun adds `[notify] android …` (`PushNetworkState`): the
  kind of network and whether it is metered, Android's blocked state, Data Saver,
  the battery "Restricted" setting, the standby bucket, Doze and the process
  importance, written through `pollis_notify_note`. A fetch in a process the app
  never started in opens the same log (`diag::ensure_init`).
- **Foreground service (#1804).** Data Saver blocks a backgrounded app's network
  on a metered connection, and a high-priority FCM message lifts Doze and
  standby limits but not that one: on mobile data every fetch failed with
  `state=blocked data_saver=on` and showed the generic text. Unless the app is
  on screen, `RichPushHandler` takes `PushFetchService` (`foregroundServiceType
  remoteMessaging`, permissions `FOREGROUND_SERVICE` +
  `FOREGROUND_SERVICE_REMOTE_MESSAGING`) before the fetch, which makes the
  process foreground for network access; Android 12+ allows starting it from a
  high-priority FCM message (Signal does the same). After posting, the
  handler's tail thread calls `pollis_notify_settle` (≤ 20 s) and releases it;
  an overrun waits ≤ 60 s for its late upgrade first. `PushFetchKeeper`
  refcounts overlapping pushes and never stops the service before it has
  called `startForeground` (Android would end the app). If Android refuses the
  start (`ForegroundServiceStartNotAllowedException`, e.g. FCM downgraded the
  message), the fetch runs as before. Its notification (channel
  `pollis_push_fetch`, importance MIN, "Checking for new messages") is deferred
  ~10 s by Android 12+, but only for the first foreground service in each
  two-minute window per app (the system's deferral exclusion time). A fetch that
  starts the service within two minutes of a deferred one shows it at once for
  as long as the service runs (usually under 100 ms; seen on API 36 as
  `notification_enqueue` for id 1804 in `logcat -b events`). Silent, no
  status-bar icon, so only an open shade shows it. Message pushes use it, and `SendKeeper` holds it to finish a send after the user leaves (#2590; its text is then the channel's name, "Message delivery"). Tests: `PushFetchKeeperTest`, `tests/android-permissions.test.ts`.
- **Post.** `RichPushNotifier`: `MessagingStyle` on channel `default`, **tag =
  `h`, id 0** (what FCM used), so all three #1508 paths keep finding it through
  the foreign identifier. One notification per conversation: a new one folds the
  messages of the one already showing for that conversation and replaces it
  (the newest handle is the one a read clears); a message already in the stack
  (core's one-time fallback re-returns the newest one) is not added twice, by
  `message_id`. Muted (never set for an @mention) → nothing; "Name only" → the
  sender with `push.nameOnlyBody`; failure, no items, or mode "none" (the
  user's "Nothing", or no escrowed key yet) → the generic "New message / You
  have a new message". The fetch's reason or mode is logged with the outcome
  (`posting generic (reason=not_logged_in)`, `(mode=none items=0)`), never content.
- **Tap (#1614).** Every notification posted here (rich, name-only, generic,
  the deadline fallback and its late replacement) carries the ONE tap intent
  built in `RichPushNotifier.base()`: `PushTapActivity` (invisible, out of
  Recents) with the push's data plus `google.message_id`, the extras FCM's own
  notification carries (`RichPush.tapExtras`, which also makes sure `h` sits
  where expo will read it). The activity hands them to
  `expo.modules.notifications…NotificationManager.onNotificationResponseFromExtras`
  — the call expo's own lifecycle listener makes — then brings the app forward
  with a plain launcher intent. A running app gets the response event; a cold
  one gets it from `getLastNotificationResponse` (`lib/push/launchTap.ts`), and
  `lib/push` routes it by `h` after the PIN. Why not open MainActivity with the
  extras, as FCM does: when the process is gone but the task is still in
  Recents (Android reclaimed the backgrounded app), Android re-creates
  MainActivity from the task's original intent and passes the tap to
  `onNewIntent`, which expo's `ReactActivityDelegateWrapper` drops while
  expo-updates is still picking the bundle; the app then opened on Groups.
  Tests: `RichPushTest.kt` (extras), `tests/push-cold-start.test.ts`.
- **Copy** is Android string resources (`pollis-native/android/src/main/res/values*/pollis_push_strings.xml`),
  generated from the shared `mobile.push.*` keys by
  `node scripts/mobile-android-push-strings.mjs` (`{{sender}}`-style
  placeholders become fixed positional `%1$s` args per key, `ARGS`; `--check`;
  `mobile/tests/rich-push.test.ts` fails when stale). They follow the device
  locale, not the in-app language choice, which native code cannot read.
- **The chat on screen posts nothing.** JS reports the open conversation
  (`appStore.openConversationId`, only while the app is active) to the
  `PollisPushState` bridge module (`lib/push/openConversation.ts`, started by
  `usePushNotifications`); with the app in the foreground, a rich push for that
  conversation posts nothing (and drops a generic one already posted at the
  deadline), instead of a heads-up #1508 would clear seconds later. Any other
  conversation, or the app in the background, posts as usual.
- **Avatars.** The app draws profile photos now (`mobile/lib/avatarCache.ts`), but a
  rich push does not carry the sender's user id, only `sender_name`, so the
  notification cannot find the picture on disk and still draws the letter avatar
  natively (follow-up: add the sender id to the fetch result and read
  `cacheDir/pollis-avatars/<uid>_*_128.*`; the iOS extension would need the files
  in the app-group container) (`LetterAvatar`: the initial on `semantic.high` in
  `semantic.dim`, from `theme/derive.ts`'s recipe; a circle per sender as the
  `Person` icon and the DM's large icon, a rounded square for a group's). JS
  saves the live accent/background (`setThemeColors`) to SharedPreferences
  when leaving the app, so a cold process matches a custom accent. No network.
  The small icon is the `notification_icon` drawable (expo-notifications
  `icon` option) when present.
- **Test hook (debug builds only).** `RichPushTestReceiver`:
  `adb shell am broadcast -a com.pollis.mobile.debug.RICH_PUSH -p com.pollis.mobile --es body '{"h":"<22 chars>"}' [--es fake '<fetch JSON>'] [--es open <conversation id>]`
  runs the same path as an FCM delivery; `fake` substitutes the core's reply.

## Rich push, decrypted on the device (#1599) — the core half

The push payload is still only `{ h }`. A capable phone wakes on it, fetches
the ciphertext itself, decrypts and stores it, and rewrites the notification
with the sender and a preview. The iOS Notification Service Extension and the
Android FCM handler both call one plain C function in `pollis-core`
(`pollis-core/include/pollis_notify.h`, `src/notify/`):

- `pollis_notify_fetch(data_dir, h, budget_ms)` → JSON. It resolves `h`
  (`POST /v1/push/fetch`, below; `resolve_push_handle` against an older DS), then runs the app's own
  `ingest_dm_envelopes_inner` / `ingest_channel_envelopes_inner` on a headless
  `AppState`: no realtime, no LiveKit, no media server, the database opened
  with `LocalDb::open_existing_for_user_in`, which never migrates or
  wipes (its one write of schema is the owed-receipt table, best-effort, `database.md` → `receipt_owed`). It returns only the inbound messages that call stored; if it stored
  nothing for the handle's conversation (the app already had it), the newest
  message there from the last 10 minutes, once (its id is kept in `ui_state`
  `notify_fallback_shown`). Setting "Nothing" returns before any fetch. At most 5, oldest first, body ≤ 200 chars
  with formatting markers removed by the renderers' parser (`notify/preview.rs`, #2142). Attachments become a
  placeholder plus `body_key` (`image|video|voice|attachment|sensitive`).
  `muted` is a muted channel with no direct `@username` of this user
  (`mention`), the same rule `push_recipients` uses. A top-level `dismissed`
  (additive; absent = false) is true when the DS says the push's handle was
  already dismissed (`PushFetchResponse::dismissed`: its conversation was read on
  one of the account's devices since the push was minted) and no item is left to
  show (none, or every one `muted`): a push that lands after the chat was read.
  Hosts then post nothing on Android and the least intrusive form on iOS, instead
  of the generic "New message", which an empty answer used to force because it
  could also mean "not delivered yet" or "deleted". It comes only from the DS,
  never from a local "nothing unread" check, which cannot see an undelivered
  message; a fetch through the older resolve says false. Tests:
  `pollis-delivery/tests/push_fetch.rs::a_dismissed_handle_says_so`,
  `notify::fetch::tests::dismissed_only_when_nothing_is_left_to_show`,
  `rich_push::a_push_after_the_read_says_dismissed`. A top-level `covered`
  (additive; absent = false) is true when there are no items and this push's own
  message (the DS's `PushFetchResponse::message_id`, from the handle row) is
  stored here and was among what an earlier fetch on this device offered
  (`ui_state` `notify_offered`, the newest 64): a burst, where the first push's
  banner already showed the second's message. Hosts treat it like `dismissed`.
  Keyed on that one message, never on "nothing new", so a message that was never
  shown is never silenced; never set for a reaction, from an older DS that names no
  message, or on a failure. Tests: `notify::fetch::tests::a_push_is_covered_only_by_its_own_already_offered_message`,
  `rich_push::the_second_push_of_a_burst_is_covered_by_the_first`. Failures are reasons
  (`not_logged_in|lock_busy|timeout|network|decrypt|internal`); the host then
  shows the generic text. A headless fetch whose budget is already spent when the
  ingest would start reports `timeout` without starting it: `timeout_at` polls its
  future before checking the deadline, on every wake, so a late start could still
  run to the end on a fast link.
- **In the app's own process (Android, #1610).** The FCM service runs inside
  the app's process. When the app has initialised there and is unlocked,
  `pollis_notify_fetch` runs `notify::fetch::run_in_app` instead: the same
  resolve, ingest and preview, on the app's own `AppState` (its open database,
  its MLS locks, its share of `state.lock`), with no escrowed key read and
  nothing opened or closed. The headless path takes `state.lock` exclusively
  for its whole run, and the app's own ingest of the same message (started by
  the realtime wake-up that arrives with the push) used to wait seconds behind
  it. A locked app, or no app in the process, falls back to the headless path.
  Test: `rich_push::an_in_process_fetch_shares_the_apps_lock_instead_of_excluding_it`.
- **One round trip (#1804).** `POST /v1/push/fetch` (`pollis_api::devices::PushFetchBody`,
  `pollis-delivery/src/push.rs::push_fetch`) answers, for the verified signing device, what
  `/v1/push/resolve`, `/v1/welcomes/fetch`, `/v1/conversations/catch-up` (envelopes, plus a DM's
  members) and `/v1/read/account-keys` (the DM's peers) would, from the same shared handler
  bodies (`reads::welcomes_answer`, `directory::catch_up_answer`,
  `account_reads::account_key_rows`). It writes nothing but the delivery cursors the device owes
  (`PushFetchBody::advance`, applied by the catch-up handler body as on any catch-up read and
  acknowledged on its `advanced`, #2160): the client still acks Welcomes, and the cursors this
  fetch's own ingest owes go out with the next request. The fetch runs the app's ingest unchanged inside a `notify::scope::Scope`;
  `ds_reads::catch_up`, `mls::ds_reads::fetch_welcomes` and `ds_reads::account_keys` answer from
  it instead of the network (the catch-up for the handle's conversation or its MLS group,
  envelopes handed out once, then the network; never with a roster or membership version).
  **The envelopes go only to a catch-up pass, with their mark.** `ds_reads::catch_up_envelopes`
  is the one reader that serves them (`scope::envelopes`), together with the `ReadMark` the fetch
  took before it went out (`ingest_once`). The pass that applies them covers only the catch-up
  requests made before that read, so a realtime wake that queued behind the same running pass
  after the push was read still runs its own pass and fetches what arrived since; before, the
  push's pass covered it by its start time, and that message waited for the next push or
  foreground (`rich_push::a_wake_after_the_push_read_is_not_covered_by_the_push_pass`). Any
  other envelope read (the committer's pre-merge sweep) goes to the network.
  **A pending Welcome disables the prefetch:** it was read before the cross-process lock, and
  applying a Welcome another drain already applied would replace a group with an older one, so
  that case keeps the separate requests. A DS without the route (404, any non-network error)
  gets the separate requests too. Read only by the push fetch; the app's own ingest is
  untouched. Before it, a DM push made four requests one after another (resolve, Welcome drain,
  catch-up, key check) before the preview could show. Tests:
  `pollis-delivery/tests/push_fetch.rs` (equal to the separate answers, another user's handle
  answers nothing, a DM request carries no envelopes, a body naming another user is 403),
  `notify::scope::tests`, `rich_push::a_dm_push_reads_in_one_request_…`,
  `…an_older_delivery_service_still_previews`, `…a_pending_welcome_is_drained_fresh_…`.
- **The tail waits (#1804).** A notification needs the message stored, not the watermark
  advanced or the delivered receipt sent (which costs its own catch-up, an MLS seal, an envelope
  post and a LiveKit hint). A headless fetch is locked, so it cannot sign a receipt at all: the
  receipt stays owed in `receipt_owed`, written with the message, and the app's next pass or
  outbox drain sends it (`rich_push::a_message_a_headless_fetch_stored_is_acknowledged_by_the_apps_next_pass`).
  The in-app fetch is unlocked and sends it from its deferred tail. Inside a push fetch, `catch_up_once` hands both to
  `scope::defer_or_run`, which spawns them on the core runtime into the fetch's `TailSet`;
  everywhere else they run inline as before. The in-app fetch registers them for
  `pollis_notify_settle`; the headless fetch keeps `state.lock` and the open database until they
  end (`scope::finish_after`), so the receipt still seals under the lock. **Not on iOS**
  (`DEFER_HEADLESS`): the extension can be suspended as soon as it hands the notification over,
  and a suspended process holding the App Group lock is killed (`0xdead10cc`); it has 30 s and
  keeps the posts inside the fetch. `pollis_notify_settle(timeout_ms)` waits for every deferred
  tail; the Android host calls it after posting, inside its foreground service. The receipt's
  LiveKit hint is a detached spawn (`livekit_stub::send_data_to_room`); spawned from a tail it
  goes through `scope::spawn_in_tail`, so settle waits for it too. Each tail is bounded by
  `scope::TAIL_BUDGET` (15 s): past it the work is dropped (cancelled at its next await, as the
  fetch deadline did when it ran inline), so the headless fetch's lock and database are never
  held longer. 15 s sits under the host's 20 s settle wait, so a tail always ends while the
  foreground service still holds the network open, with room left for its hint.
- **Setting.** `get_notification_content` / `set_notification_content {mode}`
  (`full|name|none`, `ui_state` key `notification_content`, default `full`),
  bridge arms only (mobile-only).
- **Key escrow (security-relevant).** The DB key is PIN-wrapped, so the
  extension could not open the database at all. On mobile, while the setting
  is not `none`, the core keeps the unwrapped key in keystore slot
  `notify_db_key`. Whitepaper §3.8 has the trade-off. Desktop never escrows.
- **Cross-process lock.** Every MLS-mutating step (all `mls_group_lock`
  sections, welcome drains, KeyPackage top-ups, receipt seals) also holds
  `flock(<data_dir>/state.lock)` (`notify/lock.rs`), and so does the app's
  one-time local message-index build after an upgrade (#2171, #2172: it holds
  SQLite's write lock for seconds, so it only runs when `try_acquire_now`
  gets the lock, and is skipped otherwise; headless opens never build one,
  see `database.md` → "How the #2171/#2172 indexes are built"). The app shares one hold
  across its sections; the extension holds it for its whole run with a
  deadline of 40% of its budget, and only for the ingest (it lets go before
  the name and mute lookups). On iOS the host takes
  `pollis_app_suspend_ticket` on entering the background, then calls
  `pollis_app_will_suspend(ticket, ms)` and `pollis_app_did_resume` (reopen),
  from `mobile/modules/pollis-native/ios/PollisStateLockLifecycle.mm`, so the
  app never sits suspended holding a lock in the App Group (`0xdead10cc`).
  `will_suspend` (`suspend::enter` + `bridge::quiesce_for_suspend`) runs in
  two phases. First, for ¾ of `ms`, the sends in flight finish with holds
  still allowed. Every send, Retry, edit, discard and outbox drain registers
  with `suspend::send_started` before its first await, and a 300 ms grace
  covers a send that reaches the core just after the notification. Then no
  new holds start, the open ones drain, and the SQLCipher connection (whose
  WAL holds `-shm` locks) is checkpointed and closed. A send still out at that
  point is marked `failed`, so its row reads "Not sent", and it waits frozen
  for the foreground. The resume, relaunch or reconnect drain delivers it.
  #1678: a send drops and retakes the hold between its network steps, so
  before that change a gate closed in such a gap left the message unsent,
  and looking sent, until the app was reopened. `ms` comes from
  `backgroundTimeRemaining` (at most 25 s). The expiration handler closes the
  gate itself, so it works in either phase. A send waiting out an in-place
  retry (#2055) does not use that time: `enter` raises `suspend::is_leaving`
  and wakes `suspend::left()`, so the wait ends at once and the row is written
  `failed`. No command reopens the database
  while the gate is closed. A ticket older than the last resume does nothing.
  Android never closes the gate. The extension closes its connection before
  returning. Tests: `notify::lock::tests` (`a_send_between_its_sections_…`,
  `…_outlasts_the_budget_…`, `…_arriving_just_after_…`, `returning_while_…`)
  and `outbox::tests::a_send_frozen_by_the_suspension_…`.
- **iOS data dir + keychain.** `pollis_set_data_dir_override` (App Group
  container) relocates the data dir without changing the keystore namespace,
  and `init_pollis` moves the old `Application Support/pollis` there once
  (`notify/host.rs::migrate_dir`: only when the old dir holds the app's data and
  the new one does not; a copy across volumes parks the old tree as
  `.migrated` and deletes it, retried on later launches; a failed move keeps
  this launch on the old dir). The keystore KEK is COPIED into the access group
  from `pollis_set_keychain_access_group` / Info.plist
  `PollisKeychainAccessGroup`, and the app-only item is kept, so a build
  without the entitlement still finds it. Any error reading the shared group
  falls back to the app-only item. No process mints a KEK while a sealed
  `keystore.pks` exists, and the extension never mints one
  (`keystore.rs::kek_plan`, host-tested). Files are kept at Data Protection class C
  (readable after first unlock).
- **Connection config.** `init_pollis` writes `<data_dir>/notify-config.json`
  (DS URL, R2 origins; the dev gate key in dev builds only) for the extension.

Tests: `src-tauri/tests/flows/rich_push.rs` (app/extension race with no loss
or rollback, deterministic exclusion while the app holds a staged commit,
fallbacks, modes including "Nothing" with a stale escrow, mute + mention, no
message previewed twice, group create/forget waiting on the lock, escrow
deletion by logout and PIN lockout);
unit tests in `notify::*` and `db::local`.

### The Notification content setting (mobile UI)

What a rich push shows: **Name and message** (`full`, the default), **Name
only** (`name`) or **Nothing** (`none`, the generic text every push showed
before #1599).

- **Mobile UI:** Account → Preferences, right after the Notifications group: a
  "Notification content" group holding a vertical radio list — one full-width
  `RadioRow` (`mobile/components/RadioRow.tsx`, shared with the report screen's
  reasons) per choice, each with a one-line description. The selected row takes
  the accent tint, bold label and a trailing check; no borders. Under it, two
  notes: previews are decrypted on this device only, and choosing Nothing keeps
  the PIN as the only key to this device's messages (the escrow above).
  `NotificationContentSetting` in `mobile/app/self/preferences.tsx`, hook
  `useNotificationContent` over the bridge arms above. The write is optimistic
  and rolls back on failure; the client reads any unrecognised value as `none`,
  never `full`. Maestro: `notification-content.yaml`.
- **Desktop has no equivalent and needs none yet:** its OS banners never carry
  message text — they name the sender and the room (`chat:notify.newMessageBody`)
  — and desktop receives no push, so there is nothing for `full`/`name` to
  change. A desktop "hide the sender too" option would be a separate feature.

## Rich push on iOS (#1599) — the Notification Service Extension

The wire stays `{h}` plus the generic title and body. A binary that has the
Notification Service Extension registers its token with `caps: ["rich"]`. It
claims this from its *embedded* `extra.richPush.ios`, set by the config plugin,
never from OTA'd JS (`mobile/lib/push/caps.ts`). The DS then adds
`mutableContent`, so APNs wakes `PollisNotificationService`. The extension calls
`pollis_notify_fetch(<App Group>/pollis, h, 20000)`, which fetches, decrypts and
stores the pending envelopes, then rewrites the title (sender, or
"sender · conversation"), body and `threadIdentifier` (conversation id). It
also attaches an `INSendMessageIntent` carrying no message text, for the
Messages-style look. Setting "Nothing", an all-muted fetch or an empty fetch
gives the localised generic text, and so does any failure, a missing App Group or
`serviceExtensionTimeWillExpire`: the push arrives with the DS's English text, which
knows no language, so it is never shown as it arrived. `userInfo` is never modified, so taps and #1508
dismissal still work by `data.h`. Build, signing and portal details:
`mobile/CLAUDE.md` → "Notification Service Extension".

## Reaction notifications (#2531)

Someone reacting to one of your messages tells you, on desktop and on your phone ("Alice reacted ❤️ to “good job”"; in a channel "Alice in #general"). Setting: Preferences → Notifications → **Reactions to my messages**, a vertical radio list — Off / Direct messages only (default) / Direct messages and channels — stored as the synced key `reaction_notifications: "off" | "dms" | "all"` in the preferences blob (`pollis_api::profile::REACTION_NOTIFICATIONS_PREF`, parsed by `ReactionNotifications::from_pref`; absent or unknown = `"dms"`). Desktop and mobile read the same key; mobile's preference writes merge, so it survives them.

**Wire.** Sealed sender (000065) means the DS cannot know who wrote a message, but the reactor's core decrypted it. So `add_reaction` (`pollis-core/src/commands/messages/reactions.rs`) reads the local row's author and, when it isn't the reactor, sends it as `ReactionBody.notify_user_id` on `POST /v1/reactions/add`. Additive: an older client sends none and notifies nobody; an older DS ignores the field. `remove_reaction` never sends it.

**The DS decides (`pollis_delivery::reaction_notify`), once, for both outputs.** After the add lands, only when every one holds:

- `notify_user_id` is present and is not the (verified) reactor;
- the row was newly inserted (`INSERT … RETURNING`), not a reaction that already existed;
- the target is a member of the conversation (a DM: an accepted member; a channel: a member of its group);
- no block in either direction (`profile::is_blocked_either_way`);
- the target's `reaction_notifications` allows this kind of conversation (`dms`: DMs only; `all`: DMs and group channels);
- for a channel, the target has not muted it (`channel_mute`);
- the emoji is ONE emoji or a custom emoji token `<:name:hash>` (shown as `:name:`): `pollis_api::messages::reaction_emoji_display`, at most 64 bytes, by the grammar of RGI sequences: a flag (two regional indicators), a keycap, a subdivision flag (🏴, tags, U+E007F), or ZWJ-joined pictograph elements with at most one modifier each (a VS16, or a skin tone right after a modifier base), every element after a ZWJ one that RGI sequences join. The Enclosed Alphanumeric Supplement counts only for its emoji (🅰 🅱 🅾 🅿 🆎 🆑..🆚), so boxed letters cannot spell a word. The desktop's `reactionEmojiDisplay` is the same grammar; both suites read `pollis-api/src/reaction_emoji_vectors.json` and accept every line of `scripts/emoji-test.txt`, and the Rust test re-derives the ZWJ-tail and modifier-base tables from that file. Any other text keeps the reaction and notifies nobody, so it can never reach a banner or a lock screen; core and the desktop renderer check it again;
- not already told: no live `reaction` handle of the target's from the same reactor for the same message (`push::reaction_handle_exists`; it lives for the handle TTL, so a remove and re-add, or a DS restart, does not notify again);
- rate sanity: at most one notification per (reactor, message, target) per `REACTION_NOTIFY_WINDOW` (60 s), and at most `REACTION_NOTIFY_PAIR_CAP` (10) per (reactor, target) in that window, both in memory.

Then it sends **both**:

1. **An inbox ping** to `inbox-<target>`, DS-originated (`broker::room_send_data`, as `channel_mutes_changed`): `{ "type": "reaction", "conversation_id", "message_id", "emoji", "sender_id", "sender_username", "is_dm", "one_to_one" }` (`one_to_one`: a DM of exactly two members), the sender being the verified signer of the add and `users.username`. `reaction` is not a `ClientPayloadKind`, so no client can publish one through `/v1/livekit/send-data`, and the core drops a participant-published copy (`dispatch_data`), so the stamp can only be the DS's. Core forwards it as `RealtimeEvent::Reaction`.
2. **A push** — unless any desktop of the target is active (#2056 `push_hold::is_active`). A reaction push is **dropped, never held**: the desktop raises its own notification from the ping. Only tokens advertising the `reaction` capability (`PUSH_CAP_REACTION`, bit 4 of `push_token.caps`) are pushed; an older build gets nothing. The handle is minted with `kind = "reaction"` (`PUSH_KIND_REACTION`), and the push is byte-for-byte the message envelope (`{h}`; rich iOS `mutableContent`, rich Android data-only high priority; generic "New message" text otherwise), so the providers learn nothing new.

Why the DS originates the ping rather than the reactor's client sending it through `/v1/livekit/send-data`: the checks above (membership, blocks, the target's setting, mute, newly-inserted, rate) all live at the one place that already has the facts, in the same request; a client-sent ping would need every one of them duplicated in the send-data gate, plus a second request from the reactor whose only job is to ask the DS to repeat what it just decided.

**Authorship we cannot check (deliberate).** The DS cannot know who wrote a message, so the reactor names the author. The receiving device verifies it against its own copy: `reactions::reacted_message(user, conversation, message)` reports `not_mine` when it holds the message and someone else wrote it, or files it under another conversation than the reaction names, and the notification is dropped (desktop) or `muted` (phone). When the device does NOT hold the message it can vouch for the author only in a one-to-one DM, where the author can only be the user, so there it says "Reacted ❤️ to your message"; in a channel or a group DM nothing shows (`notify::fetch::reaction_hidden`, desktop `shouldNotifyReaction`).

**Privacy.** The DS learns that the reactor says the target wrote that message — a member-to-member fact any member already knows. It is kept only on the push handle (`push_handle.actor_id`, `push_handle.emoji`, and the target message in `push_handle.message_id`, migration 000070), which is swept with the handle after `PUSH_HANDLE_TTL_DAYS`, and in the 60 s in-memory rate windows. Deleting the reactor's account deletes every handle naming them as `actor_id` (`teardown.rs`; `tests/teardown.rs` now checks every user-naming column of a purged table, not only the table). The ping travels the target's inbox room only.

**Reads never clear a reaction.** No DS dismissal path selects a `reaction` handle: not a read report (`push::mark_dismissed`, by time or by position), not a settled request (`outstanding_handles` / `dismiss_conversations_at`: accept, leave, removal, block), so it is never in a `{d}` push and `/v1/push/dismissed` never reports it. A read report says the cursor moved and when THIS device moved it (a cursor sync, an ingest, a read made just before the reaction and reported just after it), never that the user saw a reaction to an older message; treating one as the other cleared reactions a second or two after they posted (seen on Android: a `{d}` naming the reaction handle right after it was minted). A reaction leaves the tray when it is tapped or its conversation is opened on that phone, and otherwise with the handle's TTL. Test: `push::tests::no_dismissal_path_ever_clears_a_reaction` (message pushes, a read, a reaction, then late and coalesced reports and a settled-request dismissal: the messages clear, the reaction stays).

**Mobile contract (Worker B builds on this).**

- **Capability:** register with `caps` including `"reaction"` (only from the binary's embedded config, like `dm_request`), or the DS never pushes a reaction.
- **Payload:** unchanged `{h}`; nothing in it says "reaction".
- **Rich fetch:** `pollis_notify_fetch` resolves a `reaction` handle to ONE item (no ingest, no envelopes), JSON fields as every item plus three additive ones:
  `{ "kind": "reaction", "conversation_id", "message_id": <reacted message>, "sender_name": <reactor; group alias in a channel>, "sender_id": <reactor id>, "emoji": <one emoji, or ":name:" for a custom emoji>, "is_dm", "conversation_title": <channels: as message items, "Group › #name">, "channel_name": <channels: "general">, "body": <the reacted message's preview, truncated like message previews; "" when not held locally or in mode "name">, "body_key": <attachment key of that message or null>, "muted", "read", "mention": false }`.
  `read` (and `muted`) is true when the handle was already dismissed (no DS path dismisses a reaction today, so it stays false); `muted` also when the reacted message held here is not this user's own or is filed in another conversation, when it is not held here and the conversation is not a one-to-one DM, when the emoji is not one emoji, and when the channel is muted now. Hosts post nothing for a muted item (Android) or the generic text (iOS). Mode `none` returns before any fetch, as always.
- **Host copy** (`mobile.push.*`, shared catalogues): title = `sender_name` (DM) or "<sender_name> in #<channel_name>" (channel); body "Reacted <emoji> to “<body>”", or "Reacted <emoji> to your message" when `body` is empty. Android: `RichPush.Plan.Reaction`; iOS NSE: a plain banner, `threadIdentifier` = conversation.
- **Tap routing:** the bridge's `resolve_push_handle` answers `{ conversationId, kind: "reaction", messageId, isDm }` for a reaction handle (`ResolvePushHandleResponse.message_id` / `is_dm`, kept in the core's handle cache). `isDm` is set for every kind (`dm`/`dm_request` true, `channel` false, a reaction from its conversation), so a cold-start tap can pick the Direct or Groups tab before any list loads; absent from an older DS. `usePushNotifications` opens the conversation and jumps to `messageId` (`messageJumpStore`). Older DS: no `messageId`, open the conversation.
- **Foreground:** a `reaction` push ingests nothing; the inbox ping is desktop's (mobile may ignore it).

**Desktop.** `useLiveKitRealtime` takes `reaction`: drops its own, re-checks the synced setting locally, drops it while the conversation is actively read (#2056 rules: `userActivityStore.isActive` and on screen), reads the reacted message through `get_reacted_message(conversation_id, message_id, user_id)` (`commands/messages/reactions.rs`, the local DB only: `held`, the quote, or `not_mine` when this device holds it and someone else wrote it or files it elsewhere, which drops the notification; not held drops it too unless the ping says `one_to_one`), checks the emoji (`reactionEmojiDisplay`), the pure decisions in `frontend/src/utils/reactionNotifications.ts` (`frontend/tests/reaction-notifications.test.ts`), names the reactor as the group shows them (#2003), and calls `notify('reaction', …)`: title the reactor, or "Alice in #general" (`chat:notify.reactionTitleChannel`); body `chat:notify.reactionBody` ("Reacted {{emoji}} to “{{text}}”") or `chat:notify.reactionBodyNoText` ("Reacted {{emoji}} to your message"). The `reaction` category pings and raises the OS notification, is cooldown-gated per message (`cooldownKey` = message id, 10 s), is `mutable` against the channel mute (`roomId` = the conversation), and raises the status-bar alert with the message attached: clicking it opens the conversation scrolled to the message (`useMessagePermalink().openPermalink`). Desktop OS banners take no click action (the notification plugin has none on desktop, as for every other category), so the alert is the click target.

**Compatibility.** Every change is additive: `notify_user_id` and the fetch/resolve fields are skipped when absent; an older DS ignores the field (no notifications); an older client sends none; an older mobile build has no `reaction` cap and is never pushed. The DS can ship first; the core, desktop and mobile halves ship with their releases (mobile needs a store build).

**The fetch, in core.** `notify::fetch` takes `PushFetchResponse.reaction` (`PushReaction { reactor_id, emoji, message_id, is_dm, dismissed }`, read from the handle by `push::lookup_reaction_handle`; nothing else is fetched) into `reaction_item`: the reactor named as message senders are (`alias_names` in a channel, else `user_cache::usernames`), `conversation_meta` with the DS's `is_dm`, the channel's bare name from `conversation_cache`, the mute from `channel_mutes`, the quote from `reactions::reacted_message`. An older DS (no `/v1/push/fetch`) gives no item, so the host shows the generic text.

**Counts.** Every reaction decision is counted in memory by outcome, served on `GET /v1/ops/push` (operator token) under `reactions`: `outcomes.pushed`, `ping_only_desktop_active`, `ping_only_no_capable_device`, or the check that said no (`no_author`: the add named nobody; `not_new`; `self`; `not_an_emoji`; `not_a_member`; `blocked`; `preference`; `muted`; `already_notified`; `repeat_window`; `pair_cap`), plus `tokens_pushed`. No user, message, conversation, emoji or time is kept (`reaction_notify::ReactionStats`), so a missing push can be told apart from a suppressed one without logs. A reaction push's Expo outcome lands in the same `counts` as every push (tickets, receipts by error class).

**Tests and the harness's Expo.** The in-process test DS posts every push to an in-process fake Expo (`push::set_expo_push_url`, set by `AppState::with_expo_push_url` in `src-tauri/tests/flows/harness.rs`; `flows/fake_expo.rs` records what was sent): before, flows pushes reached the real Expo, whose "not registered" tickets pruned the tests' tokens mid-test. Production never sets it.

Tests: `pollis-delivery/src/reaction_notify.rs` (each check, the audience, active-desktop drop, capability, rate window), `messages::reaction_membership_tests::only_a_new_reaction_names_its_author_to_notify`, `pollis-delivery/tests/push_fetch.rs` (a reaction's fetch and resolve, every kind's `is_dm`), `push::tests::caps_are_allowlisted`, pollis-core `reactions::tests`, `commands::push::tests` (resolve JSON and cache), `livekit::tests::a_reaction_is_honoured_only_from_the_ds`, `src-tauri/tests/flows/rich_push.rs` (`a_dm_reaction_pushes_the_author_only`: two clients, the author's phone only, the real fetch shows "good job", own and repeated reactions and "Off" silent; `a_channel_reaction_pushes_only_with_all_and_never_when_muted`), Playwright `e2e/reaction-notifications.spec.ts` (both skins: the setting, DM and channel copy, the alert opening the message, off/default/mute/own/not-mine/reading silent, one notification per message).

### Reaction notifications on the phone (#2531, mobile)

- **Setting.** Account → Preferences → Notifications: "Reactions to my messages", a vertical
  radio list (`RadioRow`, Off / Direct messages only / Direct messages and channels) between the
  permission row and Notification content. `useReactionNotifications`
  (`mobile/hooks/queries/useReactionNotifications.ts`) reads and writes the synced
  `reaction_notifications` key through `usePreferences().save`, which merges over the cached blob;
  the rows stay disabled until that blob has loaded, so a write can never be a merge over nothing.
  The picked row shows at once and is busy until the save lands. Absent or unknown reads as
  `dms` (`mobile/lib/reactionNotifications.ts`). The heading and the three labels are desktop's
  `settings:notifications.reactions*` keys; only the note under the list is mobile's own
  (`mobile:self.preferences.reactionNotifications.description`).
  Maestro: `reaction-notifications.yaml`.
- **Capability.** `lib/push/caps.ts` adds `reaction` only when the binary also claims `rich` for
  this platform and embeds `extra.reactionPush === true` (`mobile/app.json`): without the native
  rewrite the push would read "New message". An OTA bundle on an older binary reads that binary's
  config, so it never claims it.
- **iOS NSE.** A `reaction` item (the newest one, if the fetch also returned messages) is a plain
  banner — no `INSendMessageIntent`, which would retitle a channel's with the group name. Title:
  `sender_name`, or "<sender_name> in #<channel_name>" (`mobile.push.reactionGroupTitle`) when the
  item is a channel's and has a `channel_name`. Body: "Reacted <emoji> to “<body>”"
  (`reactionBody`, the preview on one line), or "Reacted <emoji> to your message"
  (`reactionBodyNoText`) when `body` is empty, the message is an attachment (`body_key`) or the
  mode is `name`. In practice "your message" is a one-to-one DM's: the core returns a reaction
  whose text it does not hold in any other conversation, or one with an invalid emoji, as
  read/muted, so it shows nothing (Android) or the generic text (iOS); the hosts still render such
  an item if an older core sends one. `emoji` arrives in display form (`:name:` for a group's
  custom emoji) and is shown as is. `threadIdentifier` = the conversation; `userInfo` untouched.
  A muted or read item, no emoji, "Nothing" or any failure gives the localised generic text.
- **Android.** `RichPush.plan` returns `Plan.Reaction` for the same item;
  `RichPushNotifier.reaction` posts it on its own channel, `reactions` ("Reactions",
  `pollis_push_channel_reactions`, importance default), so it can be silenced apart from messages
  in the system settings. Category social, the reactor's letter avatar, `BigTextStyle`. Same
  `base()` as every post: tag = `h`, id 0, the one `PushTapActivity` tap intent, so #1508 clears it
  and a tap routes by `h`. One #1508 path leaves it alone: a read learned from another device's
  cursor (path 4, `refreshReadCursors` → `dismissConversationNotifications(id, { fromCursorSync:
  true })`) carries no time, so it would also clear a reaction that arrived after that read;
  `dismissesOnRead` (`lib/push/dismiss.ts`) skips `reaction` handles there. The DS never puts a
  reaction handle in a `{d}` or answers it from `/v1/push/dismissed` either, so a reaction leaves
  the tray only when it is tapped, when its conversation is opened on this phone (path 1), or at
  the handle's TTL (both platforms). It never folds into, or folds, the conversation's `MessagingStyle` stack
  (its extras carry no `pollis.conversation`). A muted/read item posts nothing (`Plan.Silent`), and
  the conversation on screen in the foreground posts nothing (`suppressForOpenConversation`).
- **Tap.** `resolve_push_handle` → `lib/push/routing.ts` `readRouting` keeps `messageId` (and
  `isDm` when the core gives it). `tapTarget("reaction", conv, messageId)` carries the message;
  `usePushNotifications` calls `messageJumpStore.request` before navigating, so the chat claims it
  whether it opens now, is already on top (`tapNavigation` → "none") or is the iPad's right pane,
  and it pages back until the row renders, as pins do. Cold starts take the same gate
  (`takeLaunchNotificationData`). A reaction handle's kind is "reaction", so `conversationKindOf`
  uses `isDm`, else whether a loaded group lists the conversation as a channel. An older DS
  resolves no `messageId`: the conversation opens at its newest message. A reaction push in the
  foreground ingests nothing (`ingestsOnArrival`).
- **Copy** lives in `mobile.push.*` (Android string resources via
  `scripts/mobile-android-push-strings.mjs`; the NSE's Localizable.strings via
  `withNotificationServiceExtension.js`, whose `KEY_PLACEHOLDERS` gives the reaction bodies their
  own argument order: emoji, then text).
- **Tests.** `mobile/tests/reaction-notifications.test.ts` (setting, capability, routing),
  `RichPushTest.aReactionIsAReactionPlan` / `aReactionQuoteIsOneLine`, the NSE harness's reaction
  rows (`plugins/notification-service/harness`), Maestro `reaction-notifications.yaml`.

## Files

| File | Role |
|---|---|
| `frontend/src/utils/notify.ts` | Dispatcher + category table |
| `frontend/src/utils/mentions.ts` | Mention parsing + ranking; mirrors the Rust matcher |
| `frontend/src/hooks/queries/useMentionCandidates.ts` | Roster-derived mention pool (the no-leak boundary) |
| `frontend/src/components/ui/RichTextInput.tsx` | The composer field: contentEditable projection of the wire text, and the terminal skin's inline ghost (shared with `:shortcode:` completion) |
| `frontend/src/components/ui/MentionSuggestList.tsx` | Modern skin's Slack-style suggestion list |
| `frontend/src/components/Message/MessageBody.tsx` | Splits mention tokens out, delegates the rest to `LinkifiedText` |
| `pollis-core/src/commands/messages/send.rs` | `mention_audience()` / `direct_mentions()` — the inbox fanout and the push audience |
| `pollis-delivery/src/push.rs` | `PushAudience` + `push_recipients` — membership intersection and the per-channel mute; `dismiss_push` / `read_dismissed_push_handles` — clearing read notifications (#1508); `dm_push_plan` / `notify_dm_request` / `dismiss_conversations_now` — DM requests (#1734) |
| `mobile/lib/push/tapNavigation.ts` · `mobile/lib/push/caps.ts` · `mobile/lib/push/routing.ts` | Tap routing by kind (`dm_request` → `/dm/requests`; `reaction` → the conversation at the reacted message) and the `rich` / `dm_request` / `reaction` capabilities the binary claims (#1599, #1734, #2531) |
| `mobile/hooks/queries/useReactionNotifications.ts` · `mobile/lib/reactionNotifications.ts` | The "Reactions to my messages" radio list over the synced `reaction_notifications` key (#2531) |
| `pollis-core/src/commands/push.rs` | `schedule_push_dismiss` (debounced report from `mark_conversation_read`), `dismissed_push_handles` (#1508) |
| `mobile/app/self/preferences.tsx` · `mobile/hooks/queries/useNotificationContent.ts` | The notification-content radio list (#1599); rows are `mobile/components/RadioRow.tsx` |
| `mobile/lib/push/dismiss.ts` · `dismissTask.ts` · `index.ts` | Tray matching by handle, the background task for the silent push, same-device dismissal and the foreground catch-up (#1508) |
| `mobile/modules/pollis-native/android/src/main/java/com/pollisnative/push/` · `PollisNotify.kt` · `cpp-adapter.cpp` | Android rich push: FCM service, fetch with deadline, MessagingStyle posting, JNI shim (#1599) |
| `mobile/plugins/withRichPush.js` | Replaces expo's FCM service with ours; marks the binary rich-capable (#1599) |
| `pollis-delivery/src/profile.rs` | `set_channel_mute` / `read_channel_mutes` (#1431) |
| `pollis-delivery/src/reaction_notify.rs` · `push.rs` (`push_reaction`, `lookup_reaction_handle`) | Reaction notifications (#2531): the checks, the push, the DS-originated `reaction` ping |
| `frontend/src/utils/reactionNotifications.ts` | The desktop's reaction decisions and the `reaction_notifications` preference (#2531) |
| `mobile/plugins/withNotificationServiceExtension.js` · `mobile/plugins/notification-service/` | iOS NSE target, entitlements, Localizable.strings, and the Swift rewrite (#1599) |
| `mobile/modules/pollis-native/ios/PollisAppGroup.mm` | Points the core at the App Group data dir + shared keychain group before init (#1599) |
| `frontend/src/utils/sfx.ts` | `playSfx()` wrapper around `play_sfx` Rust command |
| `frontend/src/hooks/useLiveKitRealtime.ts` | Categorizes incoming Rust events, calls `notify(...)`, owns pref + permission sync |
| `frontend/src/voice/voiceBridge.ts` | Calls `notify('voice_self_join'/'voice_self_leave')` for local actions (was `hooks/useVoiceChannel.ts`, deleted) |
| `frontend/src/hooks/useIncomingCallTakeover.ts` · `frontend/src/pages/IncomingCallPage.tsx` · `frontend/src/voice/incomingCall.ts` | Incoming-call takeover route, its trigger, and the shared accept / decline (#1639) |
| `frontend/src/hooks/useBadge.ts` | Reads `unreadCounts` from the MobX store, applies dock/taskbar badge |
| `frontend/src/utils/unreadBadge.ts` | The app-icon indicator per platform (#2262): macOS the Dock badge (`setBadgeCount`); Windows swaps the window icon to `/taskbar-icon-notification.png`; Linux does both — the count for docks on the Unity launcher API (Ubuntu Dock, Plank, KDE), the icon for panels that draw the window icon (Cinnamon, MATE, Xfce; on Wayland the compositor uses the `.desktop` icon, so the swap is a no-op). Syncs run one at a time so an older count never lands last. Tests: `frontend/tests/unread-badge.test.ts`, `e2e/taskbar-unread.spec.ts`, real app `e2e/taskbar-icon-linux.js` |
| `pollis-core/src/realtime.rs` | `RealtimeEvent` enum (Rust → JS wire format) |
| `pollis-core/src/commands/livekit/` | `dispatch_data()` parses payloads, sends typed events to JS |
| `pollis-core/src/commands/sfx.rs` | `play_sfx` rodio implementation; the looping `start_ring` / `start_ringback` tones (`LoopingTone`, one slot each) |
| `pollis-core/src/commands/groups/` | Membership-change publishers (set `kind` here) |

## Related issues

- #1639 — full-page incoming-call takeover for DM calls, with a Notifications toggle.
- #843 — per-user `@username` mentions that notify the mentioned user.
- #1431 — channel messages push by default; per-channel, per-account mute.
- #1508 — a read on any client clears that conversation's push notifications from every phone.
- #1599 — rich push: the device decrypts and shows sender + preview (Android half above).
- #2531 — reaction notifications: DMs by default, channels optional, desktop ping and phone push.
- #1734 — a DM request pushes the phone once (created, then its first message), shows the requester's name, and a tap opens the request list.
- #186 — original audit + dispatcher refactor (PR #202).

## Per-group aliases in notifications (#2003)

A group message names its sender as that group shows them. On mobile the rich-push fetch (`notify::fetch::alias_names`) looks up each channel row's group in `conversation_cache`, reads that group's aliases from the DS within the fetch's deadline (refreshing the local `group_alias_cache`), and falls back to the cache, then to the username. On desktop `useLiveKitRealtime` resolves the name through `channelAliasName` (the cached `list_group_aliases`, else one read) for new-message and `@mention` banners. DMs and everything outside a group keep the main profile.
