# Changelog

What changed in each released version of the Pollis desktop app, written for the
person installing it.

**Why this file exists.** Every other link in the chain from "source" to "the
binary on your disk" is attested: the build has SLSA provenance and a Sigstore
signature, its hash is in a public append-only transparency log, and the Linux
payload is independently rebuilt from source after each release. Release notes
were the one unattested link — GitHub's auto-generated list of pull-request
titles, committed to by nothing and written for nobody. This file is the
human-authored answer to "what am I installing, and did anything change that I
should care about", and because it lives in the repository it is covered by the
same history and review as the code.

**How to check what you downloaded.** Every release publishes per-artifact
hashes, a `cosign` signature, a SLSA attestation and a CycloneDX SBOM. The
commands are on <https://pollis.com/artifacts>. Rebuild verdicts for each
release are at <https://pollis.com/assurance>.

Versions follow the `vMAJOR.MINOR.PATCH` tags in this repository. Dates are the
tag date, UTC.

---

## v1.19.34 — 2027-01-01

- **Linux: the window no longer disappears.** On systems with a recent WebKitGTK (2.54), Pollis could
  turn see-through except for whatever you last hovered over or was moving. It draws fully again.
- **Updated components.** Several of the libraries Pollis is built from are on newer versions.

## v1.19.33 — 2026-12-26

- **Group roles.** Admins can give people in a group a role, like moderators. Writing @moderators in
  a channel notifies everyone with that role who can see the channel. Roles show on people's
  profiles and in the member list, and Admin is now one of them. Find them under the group's menu,
  in Roles.
- **Secret channels by role.** Give a secret channel to a role and everyone with it is in the
  channel, including people who get the role later. Someone who loses the role leaves the channel,
  unless they were added themselves.
- **More comes across from Discord.** Moving a server now brings its pinned messages, reaction
  counts, custom emoji and roles. Moved messages show people's server names and pictures.
- **Missed messages alert you.** If the connection dropped while Pollis was open, messages that
  arrived in the meantime now raise a notification when it's back, and a missed mention alerts as a
  mention.
- **Messages finish sending when you quit.** Closing Pollis right after pressing send waits a moment
  for the message to go out.
- **Files over 100 MB are refused right away.** Picking a very large file no longer freezes the
  window, and the notice stays up when you paste several files at once.
- **Faster and lighter.** The PIN screen no longer sits blank for up to 30 seconds after a dropped
  connection, and channels full of photos use far less memory.
- **Full-window pictures.** Opening a picture now covers the whole window, including the right
  sidebar.

## v1.19.32 — 2026-12-18

- **Secret channels.** Anyone in a group can create a secret channel. Only its members can see
  it or read it, and any member can add someone else from the group. Admins see how many secret
  channels a group has and can delete one, but can't open them. Each secret channel is encrypted
  for its members alone.
- **One kind of channel.** There are no separate text and voice channels any more. Every channel
  holds messages, and you can start or join a call in any channel. The sidebar shows who is in a
  call. Channels that were voice channels keep working and now show their messages too.
- **Typing line lines up.** "Someone is typing" now starts where message text starts, in both looks.

## v1.19.31 — 2026-12-17

- **Moving from Discord, smoother.**
  - Starting a new group from Discord no longer asks for a name: the group takes the server's
    name, with a number added if that name is taken.
  - Discord's approval pages open in your browser, or you can copy the link into any browser,
    instead of a window inside Pollis. The same goes for Connect Discord.
  - Files and images now come across. Before this, they arrived as an "Attachment" line only.
    A move that's still running fetches the files it missed.
  - The bot posts its invite and reminders in one channel, not every channel.
  - The channel review is a clearer table.
  - Undo now reads "Delete copied history". It deletes what was copied into Pollis and never
    touches Discord.
- **Invite links open in Pollis.** Opening a pollis.com invite link on this computer takes you to the
  invite in the app, and you can still paste one under Join a Group.
- **Cleaner controls.** Buttons, fields, dropdowns, checkboxes and chips are filled instead of
  outlined, in both looks. A focus ring still shows when you move through them with the keyboard.

## v1.19.30 — 2026-12-16

- **Reaction notifications.** When someone reacts to one of your messages,
  Pollis can tell you: "Alice reacted ❤️ to “good job”". Preferences →
  Notifications → **Reactions to my messages** lets you choose Off, Direct
  messages only (the default) or Direct messages and channels. The choice syncs
  to your other devices, a muted channel stays quiet, and only a real emoji
  notifies.
- **Move a server from Discord.** A group's settings → **Bring in history**
  can now move a Discord server into the group: its channels, messages, pins
  and files. People who were on Discord can connect their account to claim their
  messages; Discord admins become admins in Pollis. Everything happens in the
  app you already use, with no extra sign-in or device.
- **@mention notifications on desktop.** When someone mentions you, or everyone,
  in a channel, the desktop app now notifies you. These notifications had not
  been reaching the desktop app.
- **Channel names are unique within a group.** Creating or renaming a channel
  to a name the group already uses is refused, on every device.
- **Smaller fixes.** The status-bar alert for a channel message now opens the
  channel, not a direct message. A device removed from your account notices
  straight away instead of at its next request.

## v1.19.29 — 2026-12-11

- **Security updates.** Updated third-party components to their latest
  security releases. No other changes.

## v1.19.28 — 2026-12-09

- **No changes to the app.** This version is the same as v1.19.27. It is
  released again so the Pollis command-line tool, which ships with each
  desktop version, catches up with it.

## v1.19.27 — 2026-12-09

- **Bring your history in.** Groups → Import takes a Slack workspace export, a
  Telegram Desktop group export or an Element (Matrix) room export and posts
  its channels and messages into a group. Imported messages show where they
  came from, never send notifications, and pins of them show the original
  author.
- **Discord forwarding.** A group can bring a Discord server's messages in
  through the Discord bridge App, attachments included. Members claim the
  Discord messages they wrote, so those show under their own name.
- **Verification follows you.** Marking someone's safety number as verified on
  one of your devices now carries to all of them, and a change of their key
  clears it everywhere.
- **Reading offline.** When the Pollis server can't be reached, your
  conversation list and message history still open, the status bar says you
  are offline, and the app catches up as soon as the server answers.
- **Bots.** The bot page and the Add a bot review are clearer. A removed bot
  stops cleanly, and running its App again pairs it anew.

## v1.19.26 — 2026-12-05

- **Adding a bot is one step.** A bot is now an App you run on your own
  machine: start it, type the code it prints under Bots → Add a bot, and review
  what the App can do on the same screen before adding it. There is no separate
  App approval afterwards.
- **Calls.** The person calling now hears the same ringtone as the person being
  called. Hanging up no longer briefly shows "Ringing…" next to another call
  message.
- **Faster groups.** Each group's member list is stored in a smaller format, so
  groups load and update faster. After this version, going back to a release
  older than v1.19.24 is not supported.

## v1.19.25 — 2026-12-04

- **New messages stay in view.** When you are reading the newest message, an
  incoming one now always scrolls fully into view, including tall messages and
  link previews. The "new messages" button is fully clickable again.
- **Unread dot on Linux.** On Linux desktops whose panel shows window icons
  (Cinnamon, MATE, Xfce and others), the Pollis icon gets a red dot when you
  have unread messages. Docks that show a count still show it. On macOS the
  Dock badge now appears straight after launch.
- **Faster connections.** Requests to the Pollis server use HTTP/3 where the
  network allows it, with automatic fallback, which helps most on slow or
  lossy connections.
- **Post-quantum protection in more places.** Every connection the app makes
  now offers a hybrid post-quantum key exchange, and adding a new device hands
  over the account key under a hybrid post-quantum wrap. Signatures now mix in
  fresh randomness.
- **Safer updates.** The app installs an update only if it is signed for the
  version it claims to be and appears in the public binaries transparency log.
- **Your language.** Sign-in and email-change emails, and error messages from
  the server and the app's core, now appear in the app's language. More of the
  app is translated.

## v1.19.23 — 2026-11-27

- **Fix.** In the sidebar, a group name pushed off the top while you scroll now
  slides under the Groups heading instead of covering it.

## v1.19.22 — 2026-11-27

- **Faster chat actions.** Sending, editing, deleting and pinning show on
  screen straight away. A send needs fewer server round trips, so it confirms
  sooner. You can reply to, edit or delete a message that is still sending.
- **Basic formatting.** `**bold**`, `*italic*`, `__underline__`,
  `~~strikethrough~~` and code blocks (three backticks) work in messages, as on
  GitHub and Discord.
- **Read receipts in words.** In a direct message, your newest message shows
  "Delivered", then "Read" and the time. The Terminal look shows no receipts.
- **Links and previews in pinned messages and threads**, the same as in the
  conversation.
- **Persian (فارسی)** is a new interface language.
- **Smoother motion.** New messages slide in when you are at the bottom of a
  chat and never move you when you have scrolled up. Reactions, menus and the
  sidebar animate gently, and nothing moves when your system asks for reduced
  motion.
- **One colour per name.** A person's name, yours included, has the same colour
  everywhere in the chat. Message actions float above the row and no longer
  cover its text.
- **Terminal look.** Message text flows straight after the name and wraps under
  it, attachments start on their own line, and a reply's arrow lines up with
  the names.
- **Sidebar.** Group headers stay pinned while their channels scroll, and
  dragging to resize a panel no longer selects text.
- **Away status.** Your status shows as away while the app is open but not in
  use.
- **Calls in a direct message** show the chat in the right-hand panel.
- **Fixes.** Finishing a create or edit form no longer leaves it behind Back.
  The composer clears when you send and cannot send twice. Your own name no
  longer shows as an admin in direct messages. Reactions load with their
  messages, with no jump. The Vault shows "Saving…" while a file uploads, and
  offers Retry if it fails.

## v1.19.21 — 2026-11-24

- **Display names everywhere.** Messages, member lists, DM lists and message
  requests show people's display names instead of their handles.
- **Profile changes show up right away.** When someone changes their name or
  picture, it updates on your other devices and in every open chat without a
  restart, on old messages as well as new ones.
- **The full emoji set.** The emoji and reaction pickers now offer every
  Emoji 16.0 emoji, including skin tones and combined emoji such as 🫡 and 🧑‍💻.
- **Same menu names on every app.** Menus use the same names and order as the
  mobile app: "Saved messages", "Profile" (was "User settings"), "Display name"
  and "Handle" (were "Preferred name" and "Username"), and a tidier group menu.
- **The "is typing" line stays on one line**, so the messages above it no
  longer move when a long one appears.

## v1.19.20 — 2026-11-20

- **Import from Discord and Import from Slack are removed** from the Groups
  menu, along with their pages and search results. Groups you already
  imported are ordinary groups and are unaffected.

## v1.19.19 — 2026-11-20

- **Channel categories.** Group admins can sort channels under named
  categories and drag channels and categories into any order (Alt+↑/↓ from the
  keyboard). New channel and New category are on the group's "+". You can
  collapse a category on this device; it still shows its unread count, and the
  channel you have open stays visible.
- **Bots.** A group admin can add a bot from the group's Settings → Bots by
  pairing it with a machine that runs it. A bot's messages carry a Bot badge,
  its commands appear when you type `/`, and you can mention it like a member.
  Apps that run inside a bot ask a group admin to approve what they can do, and
  ask again if that grows.
- **Bring a Discord server or Slack workspace's layout into a group.** Import
  from Discord and Import from Slack, in the Groups menu, read an export you
  made on this computer and recreate its channels, categories, topics and
  custom emoji in a group, then give you an invite link for the people.
  Messages are not imported.
- **Notifications follow where you are reading.** While you are using Pollis on
  this computer, your phone holds its message notifications and gets them only
  if you step away. Reading a conversation here marks it read and clears its
  notification on your phone. A conversation on screen while the window is in
  the background or you are away still badges and notifies.
- **Sending through a brief network drop.** A message whose send fails for a
  moment is retried automatically instead of showing Not sent.

## v1.19.18 — 2026-11-18

- **Link previews for www. links.** A link written without `https://`, such as
  `www.example.com`, now keeps its preview card when you send it and when
  others receive it.

## v1.19.17 — 2026-11-18

- **A different name and picture in each group.** You can now show a separate
  display name and profile picture in any group. Your @handle stays the same
  and is shown beside the name, and everywhere outside that group (direct
  messages included) you keep your main profile. Profile → Group aliases lists
  every group: change one, apply a name or picture to all of them at once, or
  go back to your main profile. Group admins can reset a member's alias.
- **Link previews.** A link in a message shows a card with the page's title,
  description and picture. Your app fetches the preview when you send, so the
  people reading never contact the linked site, and the server only sees an
  encrypted message. Editing the link updates the card; deleting the message
  removes it for everyone.

## v1.19.16 — 2026-11-17

- **Real device names on Linux.** The microphone and speaker pickers list your
  devices by name ("AirPods Pro", a USB microphone) instead of "PulseAudio",
  "PipeWire" or "JACK", Bluetooth headsets included. A call on the default
  device follows a headset you connect mid-call, and a device you unplug falls
  back to the default.
- **Approving a join request is quick.** Approve answers in about a second;
  adding the person to the group's encryption finishes in the background.
- **Faster unlock after you join a group.** The app no longer waits on the
  group's follow-up key rotation before showing your groups.
- **Sign-in looks like your app.** The sign-in, code and PIN screens use your
  last look (Modern or Terminal, and your colours) instead of the defaults.
- **A tidier Modern look.** One focus ring on every control; buttons, fields
  and corners match across the app; page titles are headings; every page has a
  full breadcrumb; terminal-style brackets, spinners and spaced capitals stay in
  Terminal; selections use a tint instead of a solid colour.
- Confirmations look the same everywhere: the question, what it will do, then
  the action and Cancel. Cancel has the focus, so Enter never deletes by
  accident.
- Empty lists say so in one centred sentence, with the action that fills them.
- An invite link names the group before you join it, and a few labels and
  counts read correctly (approving a device, the open-source list, group
  search, emoji order).

## v1.19.15 — 2026-11-17

- **Adding a Windows computer to your account works.** Signing in on a new
  Windows device, by approval from another device or with your Secret Key, now
  finishes instead of failing at the last step.
- Privacy hardening for the Windows app.
- When the server turns a request down, you now see what to do about it (for
  example, check your device's date and time) instead of a raw error line.
- Korean text wraps between words rather than in the middle of one.
- Approving a request to join a group no longer waits on unrelated work, and
  shows that it is busy while it runs.

## v1.19.14 — 2026-11-16

- **Seventeen more languages.** Pollis now also comes in Korean, Japanese,
  Urdu, Hindi, Punjabi (Shahmukhi and Gurmukhi), Pashto, Bengali, Marathi,
  Telugu, Tamil, Swahili, Portuguese, Hausa, Amharic, Yoruba and Zulu, 24 in
  all. Right-to-left languages lay out right to left.
- **Language has its own page.** Preferences shows your current language on
  one row; the full list opens on its own page instead of filling Preferences.
- **Modern is now the default look** for a new install or an account that has
  never picked one. Terminal is still a choice in Preferences.
- Every destructive action (delete, leave, remove) uses the same red button.
- Messages that can't be shown now say so in plain words: "Couldn't decrypt",
  "Sent before you joined" for a quote from before you joined, and "Message
  deleted", instead of bracketed tags.
- The side panel follows what you are looking at: a group's online members,
  the people in a DM, or otherwise your online contacts.
- The sign-in code step now asks for the code rather than repeating your
  email.

## v1.19.13 — 2026-11-15

- **Choose your look on first sign-in.** A new account picks Terminal (the
  default) or Modern before the app opens, so the second theme no longer has
  to be found in Preferences. The theme formerly called Refined is now called
  Modern.
- Opening Pollis while it is already running, for example after closing the
  window to the tray, brings the open window forward instead of starting a
  second copy. Separate installs, OS users or data directories still run side
  by side.
- A custom emoji from a group you are no longer in is sent as its plain
  `:name:` text, whether you send or edit the message.

## v1.19.12 — 2026-11-14

- **Release notes on the Software Update page.** The page shows what changed
  in the newest release: the update on offer when there is one, otherwise the
  version you are running.
- On Linux, the chat scrollbar no longer shows on top of an opened image.
- People no longer show as offline while they are connected: someone using
  Pollis on two devices stays online when one of them leaves a conversation,
  and so does the other person after a DM call ends.

## v1.14.0 – v1.19.11

These releases shipped between 2026-09-19 and 2026-11-14. What you would notice
in the desktop app:

**Calls**

- An incoming DM call takes over the window until you answer or decline, the
  caller hears a ringback tone while it rings, and the DM header offers Return
  to call while you are in one.
- Screen-share and camera resolution can be changed from inside a call.
- Voice has less delay, joining is faster, and a call that drops its connection
  reconnects in place.

**Messages and media**

- **An outgoing message is never silently lost.** Messages are stored before
  they are sent and delivered in the order you wrote them, and one that could
  not be sent says why on its own row. Edits are queued the same way.
- A message this device could not read shows a placeholder in its place.
- Sensitive media: mark an image or video as sensitive when you send it, and it
  stays covered until the reader reveals it.
- See who reacted: hover a reaction, or open View reactions.
- The media viewer steps through a message's images and videos with the arrow
  keys, and videos show a preview frame before they load.
- An image the app cannot decode is shown as a file.
- DMs are listed by latest activity, and a DM shows one receipt tick, on your
  newest message.
- A message you send from another device appears live, a DM or group created
  on one device shows up on your others, and unread state follows you between
  them.
- Channels can be muted. A muted channel notifies you only when someone
  mentions you.
- **Copy your message history** from one of your own devices to another.
- Group members: people you invited are listed under Invited, where an invite
  can be revoked, and new members are tagged. Accepting an invite shows the
  group at once.
- Any member can add custom emoji; only admins can remove them.
- Report a user or a message. A report carries identifiers and your reason,
  never message content.
- On Linux, pasting from a slow clipboard no longer stalls the window.

**Devices and security**

- **Sign in a new device with a QR code**: the new device shows the code and a
  device that is already signed in scans it, with no email code.
- The safety number is in the DM itself ("You & name"), and a change of safety
  number is noted in the conversation.
- A device you revoke is told so and signs itself out.
- Security events can be paged and filtered.
- Attachments are sealed under a per-conversation key ring carried by the
  conversation's own encryption.
- The app can require an update when a release is too old to work with the
  service.

**Updates and diagnostics**

- Linux `.deb` and `.rpm` installs update themselves from inside the app.
- A failed update offers Try again, the download page, and Continue without
  updating.
- A Diagnostics page in Settings keeps an on-device log you can copy or save as
  a file.
- The open-source licenses are listed in the app.

**Look and feel**

- Buttons that only navigate act on press rather than on release.
- Terminal view: attachments and reactions line up with the message text, and
  other admins' name chips are filled with their own colour.

Reliability and security improvements throughout.

## v1.13.0 — 2026-09-18

- **Notifications do not tell Apple, Google or Expo which conversation they
  are for.** A push carries a single random handle, different every time,
  which your device trades for the real destination over its own authenticated
  connection.
- Deleting a message requires proof that you are allowed to, on every message.
- Account keys are wiped from memory on the paths that create them.
- The retired sidebar-index tables were removed from the database.

## v1.12.0 — 2026-09-14

- Upgraded the TLS library.
- Message delivery orders on a server-assigned sequence rather than a
  timestamp from the sending device, so a wrong clock on someone else's machine
  cannot delay, bury, or lose a message — it can only make a timestamp look
  odd.
- **Approving a new device asks you to type the code it shows**, so the
  comparison the code exists for is actually performed.
- Sign-in codes: the guess limit and lockout are now per mailbox rather than per
  request, and email addresses are matched case-insensitively.
- Push tokens are bound to the device that registered them, so a token cannot be
  pointed at someone else's account.
- Group membership bookkeeping: a departing member is removed promptly, and
  multi-user additions record every added user.

## v1.9.8 – v1.11.4

These releases shipped between 2026-08-16 and 2026-09-04. Their changes are
recorded in the git history and on the GitHub release pages.

## v1.9.7 — 2026-08-16

- Dates, keyboard glyphs and role labels now localize correctly, and arrow-key
  navigation follows reading direction in right-to-left languages.
- The right-hand context panel remembers whether you left it open, per account
  and per device, instead of storing that in the URL.
- Message composer fixes: emoji centering, skin-tone swatches, and the message
  actions overflow menu. Added arrow-key navigation of the message log.
- DM member lists show the actual participants rather than an empty roster.
- Backend cleanup pass: removed drifted duplication, tightened several hot
  paths, and made the test fixtures use the real schema.

## v1.9.6 — 2026-08-15

- **The app is now localized into seven languages**, including right-to-left
  layout.
- **Auto-lock**: Pollis locks itself after a period of inactivity and requires
  your PIN to unlock.

## v1.9.5 — 2026-08-15

- **@mentions** that actually notify the person mentioned.
- **Saved items and permalinks**, built so a shared link discloses nothing about
  the conversation to anyone who cannot already read it.
- **Shareable group invite links**, with hashed and rate-limited tokens.
- **A full emoji picker**, plus custom per-group emoji with global
  de-duplication.
- **Delivery and read receipts for DMs.**
- **Voice**: push-to-talk, self-deafen, and input-mode selection.
- Several voice and message-copy fixes.

## v1.9.4 — 2026-08-14

- **Message deletion is scoped to the conversation you are authorised in.**

## v1.9.3 — 2026-08-13

- Fixed video in the call stage being clipped at small window sizes.

## v1.9.2 — 2026-08-13

- Fixed release provenance by pinning the `cosign` installer to an exact
  version — the moving major tag it had been using does not exist.

## v1.9.1 — 2026-08-13

- **Thread isolation fixes**, plus skin-aware panels and contextual details.
- **Pseudonymous LiveKit room names**, so the media server cannot map a room
  to a conversation.
- Fixed a case where the client could pick an external join with no group state
  to join onto.
- Cut input lag in the terminal client on Linux.

## v1.9.0 — 2026-08-12

- **Slack-style threads in channels.**
- **A right-hand context panel** showing members and shared media.
- **Relay overlay v1**: multi-hop onion routing, peer-hosted relays, live
  revocation, and anchoring in the transparency log. Opt-in and off by default —
  see <https://pollis.com/subprocessors> for how the pool is operated.
- Calls: TURN over 443 for restrictive networks, and a wider relay port range.
- Arch packaging: the desktop entry pins an absolute path to the Pollis
  binary.

---

## Earlier releases

Versions before v1.9.0 predate this file. Their contents are in the
[GitHub releases](https://github.com/pollis-app/pollis/releases), which carry
the auto-generated pull-request list, and every one of them has its hashes in
the public transparency log regardless of how its notes were written.

## How this file is written

Entries are written when a release is cut, from the pull requests merged since
the previous tag, and describe each change from the user's side: "Message
deletion is scoped to the conversation you are authorised in" is useful;
"fix(delivery): scope message deletes" is not.

An entry's heading is `## vX.Y.Z — YYYY-MM-DD`, exactly, and the entry is
written before the `vX.Y.Z` tag is pushed. The release reads the text under
that heading (`scripts/changelog-section.mjs`) and publishes it with the build:
it is what the desktop app shows on its Software Update page, and the top of the
GitHub release. A release without an entry still ships, with no notes. Keep an
entry to paragraphs, `-` bullets, `**bold**` and `` `code` ``; the app shows
anything else as plain text. A heading that spans versions
(`## v1.14.0 – v1.19.11`) belongs to no single release and is never shown in
the app.
