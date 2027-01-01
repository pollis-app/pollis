# UI

> **Two halves, and they are maintained differently.**
>
> Everything down to [Components](#components) is **prose, written by hand** — the
> conventions, the token rules, why the log is windowed the way it is. Change the
> code, change the paragraph.
>
> [Components](#components) is a **generated inventory**: `node scripts/ui-inventory.mjs`
> reads `frontend/src` and rewrites it, and `--check` fails when it is stale.
> Never hand-patch a name, a path or a count there — regenerate. Per-component
> notes written after the path DO survive regeneration, and are the right place
> for anything an extractor could not know.
>
> The article told readers to "regenerate rather than patch" for a long time
> with no generator in the repo, which is how the count drifted by a third —
> 111 claimed against 147 real, with an entire directory (`components/Emoji`)
> missing. That instruction is executable now (#933).
>
> Read the source before adding props or modifying component logic; the
> inventory is for finding the file, not for understanding it.

## Conventions

- **Menus read the same on desktop, mobile and the TUI (#2086).** One name and one order per
  menu, and both apps take the label from the same catalogue key, so every locale stays aligned:
  - Main nav: **Groups · DMs · Account** (`nav:sidebar.{groups,dms,account}`; mobile's tabs and
    the TUI's sidebar header too).
  - Account menu (desktop sidebar + `/settings` hub, mobile Account tab): **Saved messages,
    Profile, Security, Preferences, Language**, then the platform-only rows where they fall
    (desktop: Security events, Copy history, Voice & video, Key bindings, Software update; mobile:
    Group aliases, Notifications, Auto-lock, Version/Update), then Diagnostics, Open source
    licenses. Labels are `nav:sidebar.*`; page titles match them.
  - Profile fields: **Display name, Handle** (`settings:user.{displayNameLabel,handleLabel}`),
    photo first, email after. User-facing copy says "handle", never "username"
    (`users.username` is the field).
  - Group menu: **Members, Invite people, New channel, Join requests, Custom emoji**, then the
    group's own settings, **Leave group** last (`channels:group.*` on both apps).
  - Message menu: Reply in thread, Copy link, Save, Pin, then Edit/Report/Delete (desktop's
    hover bar keeps Reply, React and Edit as one-click shortcuts).
  New labels go in a shared key, never a per-app copy of the same word.
- Reusable components live in **their own files**, never inlined in a parent.
- Use the shared primitives in `frontend/src/components/ui/` (`Button`, `Switch`,
  `TextInput`, …) — never a hand-rolled styled equivalent.
- **No raw `<button>` outside `ui/` (#1967).** Text action → `Button`; icon-only → `IconButton`
  (`aria-label` required; its look is the `.icon-btn` / `.icon-btn-sm` component class in
  `index.css`, so a state colour passed as a utility wins); link-styled → `LinkButton`; preset /
  account / key-combo chip → `Chip`; shortcut hint → `Kbd`; a side panel's footer close →
  `PanelCloseRow`; a whole row, grid cell or tile → `PressButton` (`activateOn="click"` unless
  the action is free to undo). The voice stage keeps its tray look by re-skinning `IconButton`
  from `voice-stage.css`. Corners are `rounded-chip` / `rounded-control` / `rounded-panel` /
  `rounded-full` by role, never an inline `borderRadius` (rule: `docs/design/README.md` →
  "Space, radius, size"; `e2e/buttons-radii.spec.ts` checks both skins).
- **No modals.** Confirmation and input flows replace the chat input bar or navigate to a page.
  The sole exception is the Cmd+K search menu.
- **One confirmation, one form (#1968).** In a conversation a confirmation is a `ConfirmBar`
  (replaces the composer); everywhere else it is a `ConfirmBlock` in the page column, as its own
  page (`ConfirmPage`) or in place of the control it confirms on a settings page. Every form,
  settings and confirmation page is one `PageColumn` (top-aligned, at most 420px, no card), a
  `FormLead` when a step needs a heading, and one `FormActions` row (action first, ghost Cancel
  last). Rule: `docs/design/README.md` → "Confirmations and forms"; both skins checked by
  `e2e/confirm-form-patterns.spec.ts`.
- **People in rows (#1971):** the display name when set, else the handle; one line, never
  wrapped mid-word. Desktop rows truncate the name at the end and keep their controls at full
  width (`e2e/long-handles.spec.ts`); mobile truncates a handle in the middle
  (`ListRow` / `ConversationRow` `nameIsHandle`, names from `mobile/lib/personName.ts`) and puts
  a narrow row's actions under the name (`stackRowActions`). Rule: `docs/design/README.md` →
  "People in rows". **The display name arrives with the row (#2085):** the group roster
  (`GroupMember.display_name`), DM members and requests (`DmChannelMember.preferred_name`, mobile's
  `user2_preferred_name`) and pending invites (`invitee_preferred_name`) carry it from the DS read
  that lists them, so a row is named once. There is no second `get_user_profiles` read behind a
  list (it used to draw the handle, then swap in the name). Desktop's member page names a member by
  display name with `@handle` beside it, as for an alias; the TUI titles a DM the same way.
- **Message authors (#2085):** every message row carries `sender_display_name` beside
  `sender_username` (core `hydrate_rows`, from `user_cache`). Author labels, reply quotes,
  thread rows, pins, search hits and last-message previews name the sender by display name,
  else the handle (desktop `utils/senderName.ts`, mobile `lib/authorName.ts`); a group alias
  still wins inside its group. The DM title follows the same rule (desktop shows `@handle` only
  when there is no display name). Colours stay keyed on the handle. Mentions keep `@handle`.
- Components read MobX stores inside `observer()` wrappers; remote data comes from
  React Query hooks in `frontend/src/hooks/queries/`.

### Act on press where an accidental press is free to undo (#1529)

The owner's rule: if undoing an accidental press costs nothing (going back,
closing a sheet, switching a tab or view, opening a panel, a page, a menu or
the media viewer, expanding a section), act on **press start**. Anything that
sends, persists, notifies others, destroys or confirms keeps acting on
**release**, so the user can still drag off. It is **opt-in, never a default**.

**Desktop.** `activateOn="press"` on `ui/Button`, the Sidebar `Row` /
`SectionHeader` (row and chevron), `TerminalMenu` items (per item),
`NavigableList` (`activateRowOn`, for `onClickRow`) and `InlineAudioPlayer`;
`ui/PressButton` is the unstyled `<button>` for bare chrome buttons, and
`usePressActivation` / `usePressActivator` (`hooks/usePressActivation.ts`, one
guard shared by a list's rows) for anything else. The rule is pure in
`utils/pressActivation.ts`:

- `pointerdown` acts only for a plain primary mouse press — `pointerType ===
  "mouse"`, `button === 0`, no Ctrl/Meta/Shift/Alt — and arms a guard; the
  `click` that ends the same press is swallowed, so a mouse press runs the
  action once. A release elsewhere disarms it a tick after `pointerup`.
- `onClick` stays the path for the keyboard and assistive tech (Enter / Space /
  VoiceOver click with `detail === 0`, always acted on), touch, pen and
  modified clicks.
- Once a press has acted, its own `mousedown` default is prevented, so the
  pressed element never takes focus back from what the action focused (search
  opens with its field focused; Reply focuses the composer a frame later).
- A press that starts on a control nested inside a pressable row (a terminal
  menu row's settings button, the audio card's play button) is left to that
  control.
- Outside-click listeners (`MessageActions`, `EmojiPickerButton`) listen on
  `mousedown` and test their own wrapper, which contains the trigger, so the
  press that opened a panel cannot close it; a viewer backdrop that opens
  over its trigger does not get the release's click either (the click's
  target is the common ancestor of the press and the release).

Converted: Sidebar rows and headers (an admin's draggable rows stay on click;
opening a channel never joins its call, #2557), the chevrons and Close; the breadcrumb bar
(back, forward, crumbs, search, settings); conversation headers (pins, rename,
the DM name); message Reply, Edit, More and Reply in thread; reply-quote
jumps; the thread count; the emoji picker trigger and category rail; opening
the media viewer (attachment cards, the audio card, gallery tiles, composer
previews); Cmd+K results (not voice) and the search view's sort, results and
Load more; the Vault view switch and clear search; navigation-only page
buttons; navigation items of the terminal-skin menus (`Root`, `Groups`,
`Group` text channels, `DMs`, `SettingsHub`, the profile's Back) and the
Members / Saved list rows. **Never**: send, remove attachment, save, pin,
copy link, report, delete, reactions and emoji cells, every confirm bar,
request / invite / member actions, logout / exit / block, voice join, calls,
`VoiceBar` / `PillButton`, mute, theme and preference buttons, PIN entry,
settings saves, `Switch` / `Checkbox`, window buttons, and nothing that owns
`mousedown` (title bar, resize edges, `ResizeHandle`, `NavigableGrid`).
`e2e/press-activation.spec.ts` proves a converted control fires once per mouse
press and still fires on Enter and Space, and that an excluded one still waits
for the release.

**Mobile** (`mobile/CLAUDE.md` → "Press-in"): a `pressIn` prop on the
`components/ui.tsx` primitives, fixed chrome only — never a row inside a
`ScrollView` / `FlatList`, and on Android never inside a `SheetOverlay`.

### Message links (#874, #1682)

Message text is attacker-controlled, so a link is a security surface. One pure
module decides what is a link and what it opens: `frontend/src/utils/links.ts`,
copied byte for byte to `mobile/lib/links.ts` (mobile imports no frontend
TypeScript; `mobile/tests/links.test.ts` fails if the copies differ, and both
`frontend/tests/links.test.ts` and the mobile test run the same cases).
`findUrls(text)` returns only tokens `parseLink` accepts; `parseLink(raw)` is
re-run at the moment of opening and returns `{ href, host, needsConfirm }` or
`null`. It uses no `URL` global (React Native's is a regex stub), so it parses
the authority itself.

What becomes a link, and why:

- **Only `http(s)://…` and `www.…`** (the latter gets `https://`). Bare
  `example.com` and email addresses are not links (desktop's rule since #874).
  Nothing else ever opens: no `javascript:`, `data:`, `file:`, `intent:`,
  `content:`, `tel:`, `sms:`, custom schemes or the app's own `pollis://` —
  those never match the pattern, and the opener re-checks the scheme of the
  `href` it is about to hand over.
- **The label is the destination.** There is no link syntax on either client (#2142 adds only five styles), so
  no `[label](url)`. A token with credentials in the authority
  (`https://good.example@evil.example`) or a backslash in it (browsers read `\`
  as `/`) is refused outright, because its text names one host and opens
  another.
- **Bidi and invisible characters** (U+202A–202E, U+2066–2069, U+200B–200F,
  U+061C, U+2060–2064, U+FEFF, C0/C1 controls) anywhere in the token make the
  whole token plain text, so an override cannot make `…/\u202egnp.exe` read as
  `…/exe.png`. The link text is also pinned LTR: `dir="ltr"` on desktop's
  anchor, an LRI…PDI isolate plus `writingDirection: "ltr"` on mobile.
- **IDN / punycode hosts ask first.** The host is converted to ASCII (NFKC,
  lowercase, RFC 3492 Punycode; the test checks it against Node's WHATWG
  `domainToASCII`), and the ASCII form is what opens. Labels may hold only
  letters, marks, digits and `-` (so `∕`, `⁄` and fullwidth `／` cannot fake a
  path). A non-ASCII or `xn--` host sets `needsConfirm`: on mobile a tap opens
  the link sheet with the real host and a line saying why; on desktop the
  anchor's tooltip (`title`) and status-bar `href` are the ASCII destination.
  ASCII hosts open on a plain tap — a confirmation for every link was ruled out.
- **Punctuation.** Trailing `.,;:!?` and an unbalanced closing `)` / `]` are not
  part of the link; balanced ones are (`…/wiki/Foo_(bar)`). Quotes, `<>` and
  backticks end a token.
- **Length.** Tokens over `MAX_URL_LENGTH` (2048) are plain text and never reach
  the trimmer (linear in the token anyway). Long links wrap: desktop's
  `.message-link` has `overflow-wrap: anywhere`; React Native breaks a word too
  long for its line.
- **No network until the tap.** Rendering a link fetches nothing: no
  recipient-side previews, unfurls, favicons or prefetch, which would tell the
  sender's chosen host the reader's IP and that the message was read. Desktop's
  image/video unfurl (`MediaLinkUnfurl`) stays click-to-load and now takes its
  `href` from `parseLink` too. Mobile has no unfurl. Sender-generated link
  previews (#1987) do not break this: the SENDER's own device fetches the page
  while composing (its IP, its choice, and only with "Generate link previews"
  on), and the title, description and thumbnail travel inside the encrypted
  message. A reader's device draws them from that message and the thumbnail
  through the attachment path; it never contacts the linked site.

**Link previews (#1987).** Sender-generated, never recipient-fetched. The rules
are `frontend/src/utils/linkPreview.ts`, a byte copy at
`mobile/lib/linkPreview.ts` (`tests/link-preview.test.ts` on both sides):
- **Which link.** Only the first link `parseLink` accepts whose `href` is https
  (`previewCandidate`). `pollis-core` fetches it (`fetch_link_preview`); a null
  answer, for any reason, is simply no card.
- **Composer.** `LinkPreviewComposer` (driven by `useLinkPreviewDraft` on each
  platform): a paste fetches at once, typing after a 600 ms pause; the same URL
  is never fetched twice; a new first link discards the old draft's staged
  thumbnail (`discard_staged_attachment`); × suppresses that URL for the rest of
  the draft. Send never waits: `takeForSend` returns the finished preview only if
  its URL is still a link in the text, else the message goes without one. The
  edit bar runs the same logic, since an edit rebuilds the message. Not in the
  Vault, and not in the desktop Terminal look.
- **Received.** Drawn only when `link_preview.url` is exactly the `href` of a
  body link (`matchPreviewLink`); the domain line is that body link's host and a
  click opens it through the ordinary link path (`openMessageLink` /
  `tapLink`). Title and description are plain text. The thumbnail is an
  `_att`-shaped reference, loaded like an image attachment of the conversation.
  Not in an unaccepted DM request, the Terminal look, search, reply quotes,
  notifications or thread previews. `MediaLinkUnfurl` skips a URL the card
  already shows.
- **Pinned messages (#2127, #2430).** A pin of an imported or forwarded message is listed under its
  original author and time (`PinnedMessage.origin`; desktop `PinnedPanel`, mobile `lib/pins.ts`
  `pinAuthorAndTime`), as the message itself is. A pin draws its body and card exactly as the
  timeline does, through the same components: desktop's `PinnedPanel` renders
  `MessageBody` + `MessageUnfurls` (the card and media tiles `MessageItem` also
  uses) with a `MessageRenderContext` from `useMessageRenderContext`, the hook
  `MessageList` builds its own with; mobile's pins page renders
  `MessageBodyInline` + `MessageLinkPreview` with `useMessageBodyContext`
  (shared with `chat/[id]`), and offers the row's links as accessibility
  actions as `MessageRow` does. The preview travels in the sealed pin snapshot
  (`PinSnapshot.link_preview`, the message's stored JSON at pin time); a pin
  sealed before that falls back to this device's copy of the message while its
  text is unchanged. Either way `wire::from_stored` re-checks it against the
  pinned text, so a card never names a link the pin does not show. Same gates:
  Modern look only on desktop, none in an unaccepted DM request.
- **Thread replies (#2143).** The thread panel draws its root and replies as the
  timeline does: desktop's `ThreadPanel` builds one `MessageRenderContext`
  (`useMessageRenderContext`, previews off in an unaccepted DM request via
  `useIsDmRequest`) and every `ThreadMessageRow` renders `MessageBody` +
  `MessageUnfurls` with it (formatting, mentions, links, the card in Modern,
  media tiles in both looks). Mobile's `chat/thread.tsx` takes
  `useMessageBodyContext` (alias mention labels included) and drops the card in a
  request, as `chat/[id]` does. `e2e/thread-links.spec.ts`,
  `mobile/.maestro/flows/thread-links.yaml`.
- **Message formatting (#2142).** Six styles and nothing else: `**bold**`,
  `*italic*` / `_italic_`, `__underline__` (Discord's meaning), `~~strike~~`,
  inline code (a run of one or two backticks closed by a run of the same length,
  unparsed inside, binding before every other style; three or more in a line stay
  literal) and fenced code blocks (a line of three backticks, an optional language word, no
  highlighting; an unclosed fence is text). One parser per language over one case
  table: `design/messageFormat.ts` (desktop and mobile; `parseFormatting` returns a
  token tree, `stripFormatting` serves previews, `scanText` mention and link
  detection) and `pollis-core/src/message_format.rs` (the core's notification and
  search previews, the wake audience, `pollis-tui`), both tested against
  `design/messageFormat.cases.json`. Rules: a backslash escapes a marker or a
  backtick; markers need content that neither starts nor ends with a space;
  `_`/`__` never open or close inside a word, `*`/`**` do except next to a digit
  (`2*3*4` stays); URLs, mentions and emoji tokens are atoms. The renderers build
  elements from the tree, never HTML: desktop `MessageBody` (`strong` semibold,
  Terminal's bold the bright ink since DM Mono has no bold face; `em`, `u`, `s`; a
  code block is a `pre` on `bg-surface`, `font-machine`, wrapping; inline code a
  `code` on the same surface, `message-inline-code`), mobile
  `MessageBodyInline` (nested `Text`, Geist italic faces; inline code a mono run on
  `raised`) and `MessageBodyText` (a code block as its own raised box,
  `message-code-block`). Text runs keep mentions,
  links, emoji and custom emoji inside any style; inside code nothing applies, and a
  link only in code gets no card, tile or composer preview, a mention there wakes
  no one. The stored text keeps its markers (no wire change); copying a whole
  formatted body on desktop copies it as typed, mobile's Copy copies the stored
  text. Previews strip the markers: conversation previews, reply quotes, a row's
  spoken label, notifications (`notify/preview.rs`) and search snippets
  (`search_text::snippet_text`; the index itself is unchanged). Tests:
  `frontend/tests/message-format.test.ts`, `mobile/tests/message-format.test.ts`,
  `message_format::tests`, `e2e/message-formatting.spec.ts`,
  `mobile/.maestro/flows/message-formatting.yaml`, the `pollis-tui` timeline tests.
- **Setting.** "Generate link previews" (per device, on by default): desktop
  Preferences after Network privacy (off and locked under `strict`), mobile
  Preferences. It governs only this device's sends.
- **The system browser, never a WebView.** Desktop: `shellOpen` (the
  `shell:allow-open` http(s) scope). Mobile: `Linking.openURL` in
  `mobile/lib/openLink.ts` — no in-app browser, so no shared cookies or JS bridge.
  No `canOpenURL` (it needs Android 11+ package-visibility `<queries>`; the
  prebuild already declares an https `VIEW` query, and `openURL` itself starts the
  intent without one). iOS needs no `LSApplicationQueriesSchemes` for http(s).
  The app registers no https app links, so a message link can never route back
  into Pollis.

Mobile pieces: `components/chat/MessageLink.tsx` (accent text, underlined, no
border; tap → `tapLink`, long press → `longPressLink`), rendered by
`MessageBodyInline` through `renderEmojiSegments`' `renderText` hook, so mentions
and custom emoji split first exactly as on desktop. Message rows (main timeline
and threads) and Vault rows linkify; the quoted preview in a message / Vault
sheet does not (`linkify={false}`). The sheet is `components/chat/LinkSheet.tsx`
(`LinkSheetHost`, mounted once in `app/_layout.tsx` and never drawn while locked
or signed out) over `stores/linkSheetStore.ts`: the ASCII host and full `href`,
then Open in browser and Copy link (copies the `href`; verified copy feedback as
in the message sheet). A row is one accessible element, so its first five links
are offered as `openLink<n>` accessibility actions labelled with the real host,
through the same `tapLink`. A link span takes its own touch, so a long press on
it opens the link sheet, not the message sheet; swipe to reply is unaffected.
Maestro: `.maestro/flows/message-links.yaml`.

### Skins: Terminal and Modern (#565, #1924)

Desktop has two skins, picked in Preferences → Appearance (`SkinPicker`, a vertical
`RadioList`) and synced in the preferences blob under `skin`: **Modern**, the base look
and the default, and **Terminal**, the opt-in IRC-style variant. The design language both
follow (and mobile shares) is `docs/design/`. In code the skin is `"modern" | "terminal"`
(`Skin`, `utils/colorUtils.ts`) and `<html data-skin>` carries the same word. Only the
**stored** value differs: Modern goes out as `refined` (`skinToWire`), because shipped
desktop builds run a `normalizeSkin` that maps anything but `refined` to terminal, so
writing `"modern"` would flip a user's not-yet-updated devices. `normalizeSkin` reads
`refined` and `modern` as Modern and an absent skin as the default; both are pinned by
`frontend/tests/first-run-appearance.test.ts`. Mobile has no skins.

**First-run choice (#1924).** A new user picks the skin once, after sign-in and
before the app opens: `App.tsx`'s `appearance-choice` state renders
`AppearanceChoiceScreen` (full window, not a dialog). The pick re-skins the window
live and shows a two-line sample; Continue saves through `usePreferences().saveAndWait`
(busy until the save lands; a failure says so and Continue retries). It is shown only
when `needsAppearanceChoice` holds: the sign-in was **fresh** — a first-device signup
(a Secret Key came back) or a device enrollment — by an account the install's
known-accounts index did not already list (so Forgot-PIN recovery and re-sign-ins
never qualify), **and** the synced blob has no `skin` yet (an account that chose on
another device inherits it). Existing installs never take the fresh path, and once a
skin is saved the account is never asked again. Coverage:
`e2e/first-run-appearance.spec.ts`.

### Design tokens: utilities, not `var()` (#874)

Tokens are CSS custom properties in `frontend/src/index.css` and are surfaced as
semantic Tailwind utilities in `frontend/tailwind.config.js`. **Call sites use the
utilities.** An inline `style={{ color: "var(--c-text-muted)" }}` and a
`text-[var(--c-text-muted)]` arbitrary class are both the wrong spelling of
`text-muted`, and the codebase carried ~650 of the first and ~90 of the second before
this sweep.

| token family | utilities |
|---|---|
| `--c-bg` / `--c-surface[-raised|-high]` | `bg-bg`, `bg-surface`, `bg-surface-raised`, `bg-surface-high` |
| `--c-text` / `-dim` / `-muted` | `text-fg`, `text-dim`, `text-muted` |
| `--c-accent[-bright|-dim|-muted]` | `text-accent…`, `bg-accent…`, `border-accent…`, `ring-accent` |
| `--c-border` / `--c-border-active` | `border-line`, `border-line-strong` |
| `--c-hover` / `--c-active` | `hover:bg-hover`, `bg-active` |
| `--c-danger` | `text-danger`, `border-danger` |
| `--c-voice-connected` | `text-connected` |
| `--bar-h` / `--composer-h` / `--composer-flush-h` / `--side-w` | `h-bar`, `min-h-bar`, `min-h-composer` / `min-h-composer-flush`, `w-side` (the side panels' DEFAULT width only — see [Resizable side panels](#resizable-side-panels-985)). **The two composer utilities are not interchangeable** — see below. |
| `--radius-chip` / `--radius-control` | `rounded-chip`, `rounded-control` |
| `--msg-header-gap` / `-group-gap` / `-divider-gap` / `--msg-row-pad-y` | `pt-msg-header`, `pt-msg-group`, `mt-msg-divider`, `pb-msg-row` |
| `--lh` | `leading-msg` |
| type scale (#1973) | `text-meta`, `text-secondary`, `text-body`, `text-row`, `text-heading`, `text-title`, `text-display`; not text: `text-glyph`, `text-glyph-lg`, `text-code` |

The type scale is named by role, the same names as mobile's `typeSize` / `type.*`
(`docs/design/README.md` → Type, which has both platforms' sizes). It **replaces**
Tailwind's t-shirt sizes rather than extending them, so a `text-xs` draws nothing;
`frontend/tests/type-scale.test.ts` fails on one and checks every step is rem.

### Bottom bars align with the composer, and border-box is the trap

`--composer-h` is the height of the composer's **input row**. `ChatInput` draws
its top hairline on the root *above* that row, so the composer's real footprint
is `--composer-h` **+ 1px**.

The sidebar Close bar, the right-panel Close bar and Modern's profile strip each
draw their own `border-t` on the **same element** that carries the height — and
under `box-sizing: border-box` that hairline is taken *out of* the height rather
than added to it. All three therefore rendered exactly 1px shorter than the
composer they sit beside, visible as a broken seam where the sidebar meets the
chat pane.

`--composer-flush-h` (`calc(var(--composer-h) + 1px)`) is that height with the
hairline added back:

| The bar… | Utility |
|---|---|
| draws its own `border-t` | `min-h-composer-flush` |
| has its border on an ancestor (only `ChatInput`) | `min-h-composer` |

Both class names look equally plausible at the call site, so the choice is
enforced rather than remembered: `frontend/tests/composer-bar-alignment.test.ts`
fails on a `min-h-composer` next to a `border-t`, on a `min-h-composer-flush`
without one, and on the token drifting from `--composer-h`.

The voice stage's tray (`.vs-foot` in `voice-stage.css`) is the same kind of bar
in plain CSS: `--vs-foot-h: var(--composer-flush-h)`, used as its `height`. It
had been `calc(var(--bar-h) - 1px)`, 2px shorter than the right panel's Details
row beside it at every font size (#1790). The same test pins the token, and
`e2e/voice-bar-alignment.spec.ts` checks the two top borders in the pixels.

**If a utility is missing, add it to the theme** — that is what the seven rows
above the type scale are: tokens that had no utility, so every call site spelled them inline.

**Never put two utilities of the same property on one element** — `text-muted` and
`text-dim` in one class string, or two `focus:bg-*`. Tailwind emits its own
stylesheet order, so which one wins has nothing to do with the order you wrote them
in, and the loser is silently dropped. Pick the tone with a conditional and append
exactly one (`MessageActions` splits `barBtnBaseClass` from its resting color for
this reason), or hold the variant classes apart per call site.

Inline `style` is still correct for a value computed at runtime: a per-author
username colour, a percentage width, a **dragged panel width** ([Resizable side
panels](#resizable-side-panels-985)), a `transform`, a component-local custom property
(`--pill-accent`), or a colour handed to a third-party component as a prop rather than
a class (`PollisLogo`, the QR renderer).

Two token references in the codebase are **broken** and deliberately left alone:
`--c-text-accent` (7 sites) is defined nowhere, so those elements inherit their colour
— repainting them with `text-accent` is a design decision, not a rename. And
`--c-focus-ring` is defined but referenced by nothing; focus rings all use
`ring-accent`.

### Render cost (#874)

`observer()` from `mobx-react-lite` **already applies `React.memo`**. There is no
bare `React.memo` on any observer component in this codebase and there must not be
— mobx-react-lite throws if you nest the two. Consequences worth knowing before
touching a list:

- A component wrapped in `observer()` re-renders when (a) a prop fails shallow
  comparison, or (b) an observable it read during render changed. (b) is what makes
  the memo safe to rely on: an observable that changes under a component with equal
  props still re-renders it.
- That safety does **not** extend to non-MobX reactive reads. A React Query
  subscription inside a memoised row re-renders that row itself, which is correct but
  costs one observer per row. List-wide values belong in the list.
- The usual reason a memo does nothing is an **unstable prop from the parent**: an
  inline arrow, a `useMutation` result (new object every render), or an array/Map
  rebuilt per render. Before adding memoisation, check whether the existing memo is
  simply being defeated.
- Never list a `useMutation` result in a `useEffect` dependency array: every
  mutation state change re-renders the caller, the effect re-runs, and if it calls
  `mutate` the cycle never ends (the Channel and DM pages did this with
  `markConversationRead` and grew the renderer past 5 GB). Destructure the stable
  `mutate` instead; `tests/mutation-effect-deps.test.ts` enforces it.

Concretely, in the message log:

- `MessageList` subscribes once to skin, background lightness, viewer and mention
  roster, and passes them to every row as one `useMemo`-stable
  `MessageRenderContext` (`components/Message/messageRenderContext.ts`). Rows and
  `MessageBody` must not re-acquire these per row.
- Callbacks handed to rows (`onScrollToReply`, `onToggleSave`, `onCopyLink`) and to
  `MessageList` from `MainContent` (`onReply`, `onEdit`, `onDelete`, `onLoadMore`,
  `getAuthorUsername`, `focusComposer`) are `useCallback`-pinned, several via refs
  so they stay stable across message arrivals. `MainContent` re-renders on every
  keystroke in the edit bar; unstable identities there re-render the entire log.
- Reply targets are resolved once into a `Map` by `MessageList`, not with a
  `find()` per row.
- **Row identity survives a refetch (#2167).** The live page is the newest 50, so an
  arrival shifts every index, and React Query's default sharing (by index) gave every
  row a new object and re-rendered the whole log on each message, edit, delete,
  receipt or retry. `useMessages` sets `structuralSharing: shareMessagePage(...)`
  (`utils/messageSharing.ts`): rows are matched **by id** and each is deep-compared
  with `replaceEqualDeep`, so an unchanged row keeps its object and any changed field
  (send state, `edit_unsent`, `edited_at`, `deleted_at`, decryption) gives it a new one.
  Never replace that with an id-only or shallow check, or a custom `areEqual`: a row
  that turned failed would keep its "sending" render and hide Retry. Two things keep
  rows equal across reads: the transform (`utils/messageTransform.ts`) uses one shared
  empty buffer for `ciphertext`/`nonce` and `uploaded_at: 0` on received references
  (a fresh typed array or `Date.now()` is never equal). Identity reuse is only safe
  while nothing mutates a cached row in place, so in development every cached row is
  **frozen** and such a write throws; `tests/message-sharing.test.ts` pins both halves
  and `render-cost.spec.ts` has the arrival and failed/retried-send cases.
- **Row mount shares its setup (#2167).** Per-row components take `t` from
  `useRowT(ns)` (`i18n/useRowT.ts`), one cached `getFixedT` per (language, namespace),
  not `useTranslation`, which copies the i18next instance on every mount. It
  re-renders on a language change and on any bundle added (a revision counter, so a
  lazily loaded catalogue re-labels rows too). Use it only where the component needs
  nothing but `t` (no `Trans`, `i18n` or `ready`). `utils/format.ts` caches one
  `Intl.DateTimeFormat` per (locale, options) instead of a `toLocale*String` per call;
  the cache clears on `languageChanged` and on window focus (a formatter keeps the time
  zone it was built in).

#### Mobile chat list (#2141, #2168)

The mobile conversation (`mobile/app/chat/[id].tsx`) holds the same rules with its own pieces:

- **Rows** are `MessageRowItem`, `memo` with React's default shallow compare, never a custom
  comparator. Its props come from `components/chat/messageRowProps.ts`, all per row: the
  message, its own reactions entry and receipt, `highlighted` as a boolean, the shared `ctx`
  and the screen's once-built `handlers` (they read live state through a ref). Retry and
  Discard are derived from the message on every render, so a send that turns failed shows them.
- **Row objects keep identity** across re-reads: the conversation's infinite query uses
  `structuralSharing: shareMessagePagesById` (`hooks/queries/messageRows.ts`), which matches
  rows by id across every page (a page is cut by cursor from the newest, so an arrival slides
  every row) and keeps a row's old object only when `replaceEqualDeep` finds it deep-equal.
  A received attachment reference carries `uploaded_at: 0`, not a clock value per read.
  `mergeReactions` keeps an entry's old array when it reads back equal. Nothing may write into
  a cached `Message` in place: identity reuse would make the change invisible.
- **The list** gets hoisted props (`chatItemKey`, `LIST_SHOWN`/`LIST_HIDDEN`, `LIST_CONTENT`, a
  memoised footer) and `strictMode`, so a keystroke's screen render skips the FlatList and its
  cells. Items come from `lib/chatItems.ts`, one item object per (message, grouping).
- **Dates** format through one cached `Intl.DateTimeFormat` per (locale, options)
  (`components/chat/dates.ts`), cleared on a language change and on every return to the
  foreground.

Guards: `mobile/tests/chat-row-identity.test.ts` counts the rows React renders on the real
pipeline (a keystroke 0, an arrival into a paged conversation at most 2, a send turning failed
1, a reaction re-read 1) and pins every send-state, edit, delete and decryption change to a new
object; `mobile/tests/chat-render-cost.test.ts` pins the handlers; the device tier is
`.maestro/flows/chat-perf.yaml`.

### The pre-app backdrop holds still (#2169)

`DotMatrix`, behind every pre-app screen (`BackdropScreen`: lock, sign-in, PIN,
enrollment) and the crash screen, animates for `ANIMATE_FOR_MS` (2.5 s) after mount
and then holds its last frame; under `prefers-reduced-motion: reduce` it paints one
still frame and never animates. Every animated frame is a full-window software repaint
on Linux (compositing is off), so the endless loop kept a core busy for as long as the
app sat locked (WebKitGTK throttles `requestAnimationFrame` only for hidden windows,
not covered or unfocused ones). While held it repaints once on a resize or an accent
change. `e2e/backdrop-idle.spec.ts` counts its frames through the render probe.

### Voice stage and controls

The voice UI is `components/Voice/stage/VoiceStage.tsx` (the channel/call screen),
`VoiceBar.tsx` (terminal's bottom strip), `SidebarProfilePanel` + `SidebarVoiceControls`
(Modern's sidebar strip) and `VoiceChannelMembers` (the roster under each sidebar voice
channel). All of them read `appStore.voiceState` / `voiceParticipants`, which
`voice/VoiceSessionManager.ts` mirrors from its own state; Rust owns the truth.

- **Same-frame feedback.** Mute, deafen, input mode and push-to-talk draw their predicted
  result on the click frame (`voice/gatePredict.ts`, a pure port of `TransmitGate`), then
  adopt Rust's snapshot. Gate commands run in order on one chain so a PTT keyup can never
  overtake its keydown; the two toggles coalesce (a second click while one is in flight is
  dropped), and any reply that can't be adopted re-reads the gate so the optimistic state is
  rolled back, never left standing (`e2e/voice-feel.spec.ts`, the #888 case in
  `e2e/voice-sidebar-parity.spec.ts`). `phase: 'joining'` is set synchronously in
  `setIntent`, so the stage, the `.vs-foot` tray and the status flip before any IPC; the tray
  renders through `joining`: mute and deafen work (drawn at once, replayed onto Rust once the
  room is up, since Rust's join resets the gate), camera/share are parked, Leave is live, and
  leaving mid-join shows idle at once (Rust is torn down when the join returns or A1's deadline
  fires).
- **Busy pills.** `isMediaBusy()` (`types/voice-state.ts`) draws a spinner and `data-busy` on
  the camera / screenshare pills for `enumerating` (set by the actions) and `starting`.
- **Reconnect.** `reconnecting { attempt }` / `reconnected` events keep the session `joined`:
  a `.vs-notice` row above the stage (never an overlay), "Reconnecting…" on the local tile and
  in both strips, remote tiles dimmed via `.stale`. A `disconnected` that the user did not ask
  for sets `voiceError` ("Voice connection lost") before tearing down. A dismissed error stays
  dismissed: the mirror pushes an error only when it changes.
- **Connection quality** is `unknown` (dim bars) until the first
  `connection_quality_changed`; `SignalBars` draws it on tiles, the voice bar and the sidebar
  strip.
- **Render cost.** `StageTile` is `React.memo`; `VoiceStage` hands each tile a
  reference-stable model (and the same `items` array when nothing changed), so one speaking
  flip re-renders exactly one tile. The mirror compares against what it last pushed, not
  against the store: the store deep-observes what it is given, so `store.voiceState.gate`
  is a proxy that never `===` the manager's object, and a store compare rewrote `voiceState`
  (waking `AppShell` and every page) on every speaking event. `AppShell` reads the computed
  `voiceCounterpartyName` rather than the participants list for the same reason. EQ bars
  animate `transform: scaleY(var(--eqN))` (0..1), not `height`; the settings mic meter and the
  tile waveform are ref-written. Pinned by the stage cases in `e2e/render-cost.spec.ts`.
- **No overlay.** Fullscreen is a *focus mode* inside `.vs-body` (`ScreenShareViewer`
  renders the one stream as a big `StageTile`, header hidden, tray kept), so there is exactly
  one WebGL consumer per track. Esc (`nav.back`), the X or a double-click leaves it. Grid ↔
  spotlight is a tray toggle while someone streams.
- **Resolution of what you send (#1902).** While the user sends a screen share or a camera,
  a borderless **Resolution** button (`voice-resolution-toggle`, beside Voice Settings)
  opens `stage/ResolutionPanel.tsx`: a panel docked between `.vs-body` and the tray, in the
  stage's flow (never an overlay), with one `ResolutionSelect` radio list per stream being
  sent. It and Voice & Video settings are two surfaces over one synced preference each
  (`screen_share_max_height`, `camera_max_height`; presets in `voice/videoResolution.ts`),
  through `hooks/useOutgoingResolution.ts`: a pick lands in the preference cache on the same
  frame (both surfaces redraw from it) and calls `set_screen_share_max_height` /
  `set_camera_max_height`, which move the running stream's ceiling with no republish
  (`e2e/voice-resolution.spec.ts`).
- **Accessibility.** Toggles carry `aria-pressed`; video tiles are `role="button"` with
  Enter/Space spotlighting (and `NavigableGrid`'s `onActivate`); `SpeakingAnnouncer` is a
  throttled `aria-live="polite"` region naming who started speaking; the mic glyph on a tile
  has a label.
- **Cues and shortcuts.** Mute/unmute/deafen/undeafen request `play_sfx` names that Rust
  does not ship yet (dormant until the assets land). `voice.toggleCamera` (mod+shift+v) and
  `voice.toggleScreenShare` (mod+shift+s) live in `keyboard/commands.ts`.

### Channel categories (#2031)

A group's channel list is blocks: the uncategorised channels first with no header (a group with no
categories looks exactly as before), then each category as a section label. Group-wide and
admin-managed; the only per-person state is whether a category is collapsed, kept per device
(desktop `localStorage` key `pollis.sidebar.collapsedCategories`, mobile
`lib/categoryCollapse.ts`'s sandbox file), never synced. The DS returns channels in display order,
so both apps bucket the list without sorting: `utils/channelLayout.ts`, byte-copied to
`mobile/lib/channelLayout.ts` (`mobile/tests/channel-layout.test.ts`), which also holds the
optimistic moves that mirror the DS and the one-slot steps for keyboard and screen readers.

- **Desktop** (`Sidebar` → `SidebarGroupChannels`): a label is a `SidebarRow` with
  `variant="label"` at the channels' indent; channels under it are not indented further. Collapsed,
  it shows the summed unread of its channels and keeps the open channel and the channel whose call
  this device is in. Admins only: rows are dragged with the pointer (`useSidebarArrange`, pointer events rather
  than HTML5 drag and drop; the slot is a 2px accent line, never an edge stripe), Alt+↑/↓ moves a
  focused row a slot, the group row's "+" opens New channel / New category in place, and a
  label's "+" and ⋯ (Rename inline with `InlineInput`; Delete as an inline confirmation that
  replaces the label, Cancel focused). No modal. An admin's channel rows open on click, not press,
  so a drag never navigates. Playwright: `e2e/channel-categories.spec.ts`.
- **Mobile** (`GroupPanel` → `GroupChannelList`): the same blocks, replacing the old fixed "Text
  channels" header; a label taps to collapse. Admins get Edit / Done and "+" in the panel header.
  Edit mode (the iOS Mail / Discord pattern) gives every row a ≡ handle (a Gesture Handler pan on
  the handle only, so a scroll starting on a row is still a scroll; screen readers get Move up /
  Move down), shows voice rooms so they can be arranged, puts "+" and ⋯ on labels, and ends with a
  "New category" row. Rename / delete / create are `CategorySheet` steps; delete is the sheet
  confirmation pattern. Maestro: `.maestro/flows/channel-categories.yaml`.

### Secret channels on desktop (#2555)

The core and its rules: `mls.md` → "Secret channels". Pure rules in `frontend/src/utils/secretChannels.ts`
(`channelRoomId`, `pickableMembers`, `memberName`; `tests/secret-channels.test.ts`), hooks in
`hooks/queries/useSecretChannels.ts` (key `['secret-channel-members', id]`, invalidated by the
realtime `membership_changed`). Copy is `channels:secret.*`.

- **Create**: the group menu's "New channel" is every member's. `CreateChannel` adds a `RadioList`,
  Public ("Everyone in <group> can see and read it.") then Secret, with "You can't change this
  later." under it. Public is an admin's (disabled, saying so, for anyone else, whose default is
  Secret). While Secret, `components/Channels/SecretMemberPicker.tsx` lists the group's people who
  are not you or a bot (checkboxes, a search field past six); you alone is fine.
- **Lock**: a secret channel's sidebar row and group-menu row wear lucide `Lock` in place of `Hash`
  (no tint, no stripe), and the channel header's title has it too.
- **Member page** (`/groups/$groupId/channels/$channelId/members`, the header's people button, secret
  channels only): who is in it, Add people (`…/members/add`, the picker minus who is in), and Leave
  channel, a `ConfirmBlock` in place of the button whose consequence says leaving deletes the channel
  and its history when you are the last one. Leaving lands on the group's page.
- **Admins**: when `hidden_secret_channels` is not empty, the group menu has "Secret channels"
  ("N secret channels you're not in"), opening `/groups/$groupId/secret-channels`: one row per
  entry ("Secret channel", or its name under `details`), each with a red Delete confirmed in place.
- **Rooms**: typing (`MainContent`) and a call's intent (`voice/channelCall.ts`, hence
  `join_voice_channel`'s and `publish_voice_presence`'s `groupId`) name a secret channel's own room.
- **Discord move**: a channel private on Discord shows "New secret channel #slug" and its switch,
  never a merge target; Discord channels merge into public channels only (`BringInHistoryPage`).
  File imports still make public channels, and their notes say so.

Playwright: `e2e/secret-channels.spec.ts`, and the private-channel row in `e2e/discord-move.spec.ts`.

### Group roles on desktop (#294)

A role names some of a group's members (`@moderators`); `@name` in a channel notifies its members
who can see the channel, and an admin picking people for a secret channel may pick a role to choose
all of them. Every group has the built-in Admin role, its members the group's admins. The group's
own roles grant nothing. The core and its rules: `roles.md`, `commands.md` → "Group roles"; a move
from Discord makes them from the server's roles (`docs/discord-move.md`). Hooks in
`hooks/queries/useGroupRoles.ts` (key `['groups', 'roles', groupId]`, invalidated by the realtime
`roles_changed` and by the Members page's role toggle), pure helpers in `utils/roles.ts`. Copy is
`channels:roles.*`. Every screen is an existing pattern; nothing new is styled.

- **Group menu**: admins get "Roles" (lucide `Tag`) beside Rename and Bots, opening
  `/groups/$groupId/roles`, Bots' page shape: a sentence, a `NavigableList` of `@name` with
  "N people · Built in · Only admins can mention · From Discord" under it (Admin first), and New
  role. A member gets no row.
- **New role** (`…/roles/new`): the form pattern. The name (`TextInput`, its rule under it; the core
  normalizes "Raid Team" to `raid-team` and refuses `admin`), who may mention it (`RoleMentionChoice`,
  the labelled `RadioList` New channel uses: Anyone in the group / Only admins), and its first
  people (`SecretMemberPicker`). A taken, reserved or empty name is the core's coded error under
  the form.
- **A role's page** (`…/roles/$roleId`): `SettingsSection`s in the order an admin needs them: its
  people (`PersonRow`, the secret channel member page's row, with a red Remove; Add people opens
  `…/roles/$roleId/add`, the picker minus who is in), who may mention it (saved on change,
  optimistically), its name (Save name once it changed) and Delete role, a `ConfirmBlock` in place.
  A Discord-made role says so under its people. The Admin role's page is the same page without
  the name and Delete sections, with "Admins manage the group…" under its people and no Remove on
  yourself (as the Members page has no role control for you); its Add and Remove are the members'
  role change.
- **Members page**: lists no roles; its admin toggle is the Admin role's add and remove.
- **Mentions**: in a channel the picker (`useMentionCandidates`) offers the roles this user may
  mention (all for an admin, the mentionable ones for anyone else; `@admin` among them) after the
  people, each with the letter tile `@` and "N people"; a person's handle wins a name clash. A
  message's `@name` that names a current role draws as a `MentionToken`, the viewer's own style
  when they have the role.
- **Secret channels**: `SecretMemberPicker`'s `offerRoles` (New channel, a secret channel's Add
  people) puts the group's roles above the people for an admin, under "Roles" and "People": a role's
  checkbox chooses (or clears) everyone in it the picker offers, each still theirs to clear, and it
  is ticked while all of them are chosen.

Playwright: `e2e/group-roles.spec.ts` (also the review screenshots beside Bots, Members, Custom
emoji and a secret channel's pages, `e2e/artifacts/group-roles/`), and the roles scenario in
`e2e/discord-move-members.spec.ts`.

### Group roles on mobile (#294)

The same commands and copy (`mobile/hooks/queries/useGroupRoles.ts`, `mobile/lib/roles.ts`), each
screen built from the page it mirrors:

- **Roles** (`app/group/roles.tsx`, Group settings → Roles): the Bots page's shape, a `Hint`, a
  `Group` of `ListRow`s (`@name`, "N people · Built in · From Discord"), the Admin role first, New
  role in `BottomAction`.
- **New role** and **a role's page** (`app/group/role.tsx`): Group settings' shape. The name
  (`LabeledField` + `Field`) and who may mention it (`RadioRow` list) are saved with the
  `BottomAction` (Create role / Save). A new role picks its first people in place (`MemberPicker`,
  you included, "(you)" after your name), as New channel → Secret does. A role's page lists its
  people as the Members page does (`ListRow` + `UserAvatar`, a red two-tap Remove `Chip` under the
  row) with Add people (`app/group/role-add.tsx`, the secret channel's Add people: `MemberPicker`
  minus who is in, Add), then a two-tap Delete row. The Admin role's page has no name field and no
  Delete, says "Admins manage the group…", and offers Remove on nobody the Members page would not
  (not you, not the owner).
- **Pickers**: `MemberPicker` offers an admin's roles above the people, under "Roles" and "People";
  the composer's mention list shows a role as `@name · N people`, the people glyph in the avatar's
  column (`avatarPoints`).

Maestro: `group-roles` (single device: the Admin role's page too), and part 3 of
`scripts/maestro-secret-channels.sh` (a role with someone else in the group: both pickers and the
composer).

### Secret channels on mobile (#2555)

The core and its rules: `mls.md` → "Secret channels". Pure rules in `mobile/lib/secretChannels.ts`
(desktop's twin `frontend/src/utils/secretChannels.ts`), hooks in
`mobile/hooks/queries/useSecretChannels.ts` (query key `['secret-channel-members', id]`, desktop's;
the inbox realtime's `membership_changed` invalidates the prefix).

- **Create**: the group panel's "+" is every member's now. `CreateChannelSheet` is a vertical
  `RadioRow` list, Public (naming the group) then Secret, with "You can't change this later." under
  it, copy shared with desktop (`channels:secret.create.*`); for a member Public is disabled ("Only
  an admin can make a channel everyone in the group sees.") and Secret is picked. While Secret,
  `components/groups/MemberPicker.tsx` lists the group's people who are not you or a bot (checkbox
  rows, a search field past six). Refusals (`secret_channel_needs_update`, a taken name) show under
  the sheet's fields, worded by `i18n/coreErrors.ts`.
- **List**: a secret channel's row has a lock in place of the hash (no tint, no stripe) and its
  spoken label says "Secret channel"; the chat header's title icon is the same lock.
- **Member page**: `conversation/info` (the header's people button, or the channel sheet's
  "People in this channel" row) lists only the channel's members, with Add people
  (`conversation/add-members`, the same picker minus who is in) and Leave channel, two taps, whose
  armed row says leaving deletes it and its history when you are the last member. After leaving,
  `useNav().exitConversation()` goes back to the group (iPad: the pane resets, the group stays
  selected).
- **Admins**: Group settings shows "N secret channels you're not in" with one row per
  `hidden_secret_channels` entry ("Secret channel", or its name under `details`) and a red Delete
  chip, two taps. Hidden at zero.
- **Rooms**: the open chat's typing and live events ride `conversationRoomName` — a secret channel's
  own room, a public channel's group's. The inbox already keeps every secret channel's room open.
- **Discord move**: a channel private on Discord is created as a secret channel or skipped, never
  merged (`allowedChoice` in `lib/discordMove.ts`; the target sheet hides the merge list for it).

Maestro: `.maestro/flows/secret-channels.yaml` and, with a peer,
`scripts/maestro-secret-channels.sh` (`two-client/secret-channels/`).

### A group moved from Discord (#1180)

The design and the command contract are `docs/discord-move.md`. Desktop's six surfaces:

- **New group**: the quiet line "Moving a group from another app? See how" under the form. It
  asks for no name (#2545): `discord_move_begin_new_group` makes a group named "New group from
  Discord" (`import:move.newGroupProvisionalName`) and starts its move; the DS renames it after the
  server once linked (collisions get " 2", " 3"…). Then its Bring in history opens on the waiting step.
- **Bring in history** (`/groups/$groupId/history`, admins, group menu row "Bring in history"):
  `BringInHistoryPage` over `discord_move_status`. The sources come from `move_sources`
  (`MoveSourceList`, #2545): Discord in its own `SettingsSection` with its description, then
  Slack, Telegram and Matrix together under "Or from an export on this device"; they open
  `ImportPage` with `?source=&group=`. Discord's Add-to-server page opens in the **system
  browser** (`shellOpen`), with Copy link and Check again (`DiscordWaitingActions`). The waiting
  step asks `discord_move_complete({ params: {} })` on arrival, on window focus
  (`useWatchMoveLink`), on every `discord_move_status` wake for a group this device is waiting on
  (`invalidateMoveStatus`), and on the relay page's `pollis://discord-move?…` link
  (`useDiscordMoveReturns`, mounted once in `AppShell`); no timer. Then come review
  (`MoveReview`: a table, the Discord channel and its switch on the left, "Goes to" on the right,
  categories as section rows, the count under "From <server>") and the progress card
  (`MoveProgress`: Finish move and Remind on Discord in one row, "Delete copied history"
  apart in its own "Undo the move" section). Finish carries the lock-channels switch, on by
  default. Every confirmation is in the page.
  Progress follows the realtime `discord_move_status` wake (`useLiveKitRealtime` re-reads the status); there is no timer.
- **Connected accounts** (`/connected-accounts`, settings): the moved groups, each with Connect
  Discord. The claim flow (`useClaimDiscordMessages`) opens Discord's sign-in in the system
  browser too, with Copy link, Check again and Cancel; `discord_claim_pickup` collects the result
  on window focus, Check again and the `pollis://discord-claim?n=…` link (`useDiscordClaimReturns`).
- **Joining**: a moved group's invite (`preview_group_invite_link`'s `discord`) shows
  `DiscordInviteJoin` in place of Join: Connect Discord (`inviteToken`) joins and claims at once,
  and "Ask an admin" sends the ordinary join request. Inside the group, `MoveJoinPrompt` asks the
  member to connect until they hold a claim or an assignment.
- **Member list**: `ImportedAuthorsSection` ("From Discord, not claimed", and those an admin
  assigned), with the admin's inline Assign panel.
- **Labels**: a Discord origin reads "from Discord" (Terminal `[from discord]`,
  `originBadgeKeys`), plus "not on Pollis" (`notOnPollis`) when `on_pollis` is false and no member
  holds the author. `claimantId` prefers the core's `claimed_user_id`. Imported rows have
  `sender_id` `discord-import` (`isMovedIn`), and their hover line reads "Brought in from Discord".

Specs: `e2e/discord-move.spec.ts` (the admin's flow, both skins) and
`e2e/discord-move-members.spec.ts` (labels, assignment, the prompt, joining, connected accounts).
The browser mock implements every command (`frontend/src/__mocks__/tauri-core.ts`:
`__discordMoveReturns`, `__discordMoveProgress`, `__discordClaimReturns`).

### Forwarded messages (#1180)

A message brought in from Discord (or another source) carries an `origin` (the Discord author's id, display
name and handle, whether they are a bot, the Discord message id, its original and edit times, and
the Discord message it replies to). Every client draws it as that **unclaimed** author, never as
the bot that posted it and never as a Pollis member: the Discord display name, a **from Discord** tag
beside it (`NameTag`, Terminal `[from discord]`; mobile `Tag`, the Bot badge's look), plus the Bot
badge only when the Discord author is a bot, and a neutral letter avatar from the name (desktop
`Avatar letter`, mobile `UserAvatar` with no user id), never the bot's picture. No admin chip, no
"new" tag, no profile link. The time is the original one (with its date when a backfill posted it
on another day); hovering the time, name or tag (desktop) or the long-press sheet (mobile) shows
"Forwarded from Discord by <bot> · <when it was posted in Pollis>" and "@<handle> on Discord".
An edit at the source shows the usual "(edited)".

The rules live in `utils/messageOrigin.ts`, byte-copied to `mobile/lib/messageOrigin.ts`
(`mobile/tests/message-origin.test.ts`): `originFromWire` (a malformed origin or an unknown source
leaves the row the bot's own post), `forwardedAuthorName`, `displayAuthorKey`, `displayTime` and
`continuesRun`. Runs group by the **displayed** author, measured on the shown times, so two Discord
authors forwarded by one bot never share a header; the reply quote, the composer's reply bar and
the channel list's last-message preview name a forwarded original the same way. Pins and search
results come from the core without the origin and still name the bot. Tests:
`frontend/tests/message-origin.test.ts`, Playwright `e2e/discord-forwarded.spec.ts`, Maestro
`.maestro/flows/discord-forwarded.yaml` (peer: `pollis-tui/examples/discord_forward_peer.rs`).

### The windowed log (#874)

**The log is virtualised.** `MessageList` keeps only the visible slice of the
timeline in the DOM, so layout and paint stopped scaling with history length the
way render cost already had. Measured on a 400-message channel in the terminal
skin: **7,415 elements inside the scroll container before, 538 after** — 400
rendered rows down to 27.

`@tanstack/react-virtual` does the windowing. Three things decided it over
`react-virtuoso` and `react-window`:

- It is **headless**. Day dividers, sender grouping and both
  skins' row shapes stay in our own markup, unchanged, inside the window; the
  library only supplies a range and a set of offsets. A library that owns the
  row wrapper would have had to be taught all of that.
- 3.14 has **first-class chat anchoring**: `anchorTo: "end"` re-pins the row the
  reader is looking at across any count change, and `itemSizeCache` is keyed by
  item key rather than index, so prepending 50 older messages does not throw
  away 50 real measurements. That deleted the hand-rolled
  save-scrollTop/restore-by-scrollHeight-delta pair that used to bracket a
  load-more — which windowing would have broken anyway, since the prepended
  rows are off-window and only estimated.
- Same maintainers as `@tanstack/react-query` and `@tanstack/react-router`,
  both already load-bearing here.

Things worth knowing before touching it:

- **Rows are `position: absolute` inside `[data-testid="message-window"]`**,
  which is what makes each row's position independent of its neighbours and
  contains the Modern day divider's margins (an escaping margin would leave
  every measurement short and the window drifting). It changes nothing about
  how the hover action bar and its `z-40` menu paint: both are still positioned
  against the row's own `relative` box, and nothing clips.
- **Grouping and day dividers are computed from the full timeline by index**,
  never from the rendered slice. Computing from the slice would put a spurious
  divider and a spurious sender header on the top row of every window.
- **The initial "open at the newest message" anchor is an effect that re-runs**,
  not a one-shot latched on a ref. A conversation whose first page arrives in
  one go has no append for anything to react to; and React's dev-mode
  double mount re-attaches the scroll element, which rewinds the virtualizer to
  the offset it still believes in. A one-shot anchor loses that race silently.
- **Following the newest message is a state, owned by `MessageList` (#2263)**,
  not the virtualizer's `followOnAppend` (off). `followingRef` is true when the
  log opens (or `windowEpoch` hands it back to the tail) and is moved only by
  scroll events (`followingAfterScroll` in `liveAppend.ts`): within
  `FOLLOW_THRESHOLD_REM` (10rem, `messageWindow.ts`) of the end it follows,
  further it does not. Content growing below the reader fires no scroll event,
  so a late reaction row, a link preview, an image or a tall message never ends
  it; while following, a layout effect on the virtualizer's total size and the
  timeline re-pins the log to its end, instantly (`scrollToEnd({ behavior:
  "auto" })`; the new row slides in, the scroll does not glide). The old
  `followOnAppend: "smooth"` judged "at the end" against one row estimate on
  every append and glided to the new row's *estimated* height: a row that
  measured taller left the reader short of the end, past that threshold, and
  every later message went unfollowed. Arrow-key log navigation and a pending
  jump hold following off (it is judged again from where the reader is when
  they end); a reply-quote reveal and an anchored window (#1039) release it; the new-messages button
  and the reader's own send set it and seek the end (`seekingEndRef`), and the
  reader's wheel, touch, pointer or key input ends a seek still under way.
  Scrolled back through history, an arriving message never moves the viewport
  — the Slack/Discord behaviour. `e2e/message-follow.spec.ts`.
- While a load-more is in flight the "loading" line sits in the scroll container
  above the window, so the virtualizer's offsets are out by that line's height
  for the duration. It is under one row and the overscan absorbs it; do not
  "fix" it by moving the line inside the window container without also setting
  `paddingStart`.

**The three DOM-locating subsystems now ask before they look.** Permalink jumps
(`messageJumpStore`), arrow-key focus projection (`messageNavStore`) and
reply-quote scrolling (`scrollToMessage`) all used to `querySelector` a row that
was guaranteed to exist. `components/Message/messageWindow.ts` owns the
replacement: `findRow` for the synchronous common case (the overscan means an
ordinary one-step move finds its target already rendered) and `revealRow` to
move the window to a target's index and await the commit, with a cancellation
hook so an effect that re-runs abandons an in-flight reveal. Nothing else in the
list may reach into the DOM for a row.

**A jump lands at once, through the virtualizer (#2226).** Permalinks, search
hits, saved messages and reply quotes all centre their row with `centreRow`
(`virtualizer.scrollToIndex(i, { align: "center" })`), with the flash showing
where it landed, as in Slack and Discord. The jump effect is a layout effect, so a
row already in the overscan is centred before paint. It used to be a native smooth
`scrollIntoView` from a passive effect, which the virtualizer knew nothing about:
when a jump opened an anchored window, the target first rendered on the log's
bottom edge (the old live-tail offset), and the glide started whenever the main
thread was free, sometimes after the reader looked settled, so it read as the log
moving on its own. In Modern the virtualizer's size compensation could also cut
the glide short and leave the target off screen. The flash timer sits in a ref, not
the effect: claiming the jump re-runs the effect, and a cleanup that cancelled the
timer left the class on the row (a held tint under reduced motion).

**`olderMessages` is deliberately still uncapped.** Truncating it would be the
wrong trade — "history is bounded, not flaky" bounds what the *server* retains,
not what a scrolled-back user can see — and windowing removes the reason to
want to: an off-window message costs one array entry and one cached height, no
DOM node, no layout, no paint.

**Reading back through history (#927).** `MainContent` owns the paging state:
the older pages it has fetched, and the cursor the next one continues from,
both stamped with the conversation they belong to and read during render. Two
rules follow from what went wrong:

- **Never seed the cursor from an effect.** The pair that used to do it reset
  the pages on a conversation change and then declined to seed a cursor while
  pages were held — but read the *previous* conversation's pages to decide, and
  had no dependency left to re-run on. Reopening a conversation whose first page
  was still cached therefore left it with no cursor at all, pinned to its newest
  50 messages for as long as the cache held it. Deriving both from state keyed by
  the conversation makes that state unrepresentable.
- **A scroll event is not the only thing that means "give me more".** At scroll
  offset 0, and in a viewport the first page does not fill, the browser has no
  scroll left to emit — so `MessageList` re-checks whenever the timeline
  changes, not only on `scroll`. The check itself (still at the top, or not
  scrollable at all) is what stops it running away: the ordinary prepend
  re-anchors the reader onto the row they were reading, well below the
  threshold, so it fetches one page and stops. Anchoring happens in a layout
  effect, i.e. before that re-check, so `scrollTop` there is already the
  post-prepend truth.
- **The threshold is in rem, and read at call time (#934).** `loadMoreThresholdPx()`
  in `messageWindow.ts`, 10rem — which is the old hardcoded 150px exactly, at the
  15px default root. A px constant meant a reader on a 20px root got taller rows
  and the same 150px of slack, i.e. a trigger that fired proportionally later in
  what they could see. Reading it per call rather than capturing it is what lets it
  follow a font-size change under a mounted log.
- **The prepend and the end of the load are two commits, deliberately (#934).**
  `MainContent` used to clear `loadingMore` in the same `finally` that prepended
  the page; React batches both into one commit, so no committed state ever had the
  new rows present while the log still called itself busy. The successful path now
  ends in a `useEffect` keyed on `olderPages` — which runs after the commit
  carrying the rows, and after the virtualiser's layout-effect re-anchor — while
  only the paths that never reached the prepend clear it inline. `e2e/message-window.spec.ts`
  pins the seam with a `MutationObserver`, since a state that lasts one commit
  cannot be polled for.

**Jumping to a message opens an anchored window, not a merge (#1039).** A
search hit or permalink almost by definition points outside the loaded pages,
so `MainContent` fetches `read_messages_around` — `limit` before the target and
`limit` after. That page used to be merged straight into the live one, and the
log rendered the two as neighbours: from message 150 the reader scrolled into
message 350 with nothing to say two hundred messages were missing. The paging
state (`MessageWindow`) now has two modes:

- **`live`** — the ordinary state. The React Query page is the tail, the fetched
  pages are the contiguous history behind it, and their union is the log.
- **`anchored`** — a self-contained window around the jump target that pages in
  *both* directions: older from `olderCursor` as usual, newer from
  `newerCursor` via `read_messages_after` as the reader scrolls toward the
  bottom (`MessageList.maybeLoadNewer`, the mirror image of `maybeLoadMore`,
  same rem threshold, same re-check on timeline change, same
  loading line — `message-loading-newer` — below the window). **The live page
  is not shown** in this mode, because nothing says it is adjacent. The window
  hands back to `live` the moment a forward page shares a message with the
  live page, comes back short (this device holds nothing newer, so the live page
  is by definition what comes next), or fails to read (degrading to the old
  merge rather than stranding the reader). Sending from inside the window drops
  it and returns to the present, which is what Slack does: your message is where
  the conversation is now. A second jump that lands inside or beside the window
  widens it; one that lands clear of it replaces it — the old pages are not
  contiguous with the new one, and keeping them would re-create the gap.

Two things `MessageList` does for this mode: following is **off** while
`hasNewer || isFetchingNewer` (a forward page appending below the window is
unread history, not an arrival to follow — and the flag clears one commit after
the last append, exactly as `loadingMore` does; following then starts again
only on a scroll near the end, so the rejoining page is not followed either),
and the `windowEpoch` prop re-runs the open-at-newest effect when the parent
hands the log back to the tail wholesale.

A jump queued on `messageJumpStore` (a permalink, a saved message) with a
target this log does not hold is also what triggers the around-read — before
#1039 only the `?message=` door did, so a permalink into an unloaded page stayed
pending forever under pagination. `e2e/message-jump-gap.spec.ts` pins all of it:
it jumps three pages back, wheels forward to the newest message, and demands
every id in between was rendered on the way — through both doors, in both skins.

**`content-visibility: auto` on the row does not work** — tried and reverted in
#874, and not worth retrying. It implies *paint containment*, which clips the
row's `absolute` hover action bar (`.msg-actions`, over the row's top edge) and its
dropdown menu, both of which deliberately overflow the row box. It failed 8
`bookmarks.spec.ts` cases. It could only work if the action bar were hoisted out
of the row into a single shared overlay tracking the hovered row (the way Slack
does it).

Guards live in `e2e/render-cost.spec.ts` (render cost, backed by
`utils/renderProbe.ts`), `e2e/message-window.spec.ts` (the window itself, and
every DOM-locating path aimed at a target far outside it) and
`e2e/message-jump-gap.spec.ts` (the anchored window a jump opens, and its walk
back to the tail). All run in both skins. Seeding a paginated conversation in the specs needs `paginate: true` in
the preload — `frontend/src/__mocks__/tauri-core.ts` otherwise hands back the
whole seeded conversation in one page, which is what every other spec wants.

**Live arrivals (#2125).** `MessageList` classifies each new timeline during
render, against the last one, with `components/Message/liveAppend.ts`: keys
appended after the last shared row, minus as many as vanished in the same
update (a `pending-` stub swapped for its confirmed row is not a second
arrival). It reads the follow state (#2263) as it stood before the rows landed.
Following, those rows get `motion-rise` on the virtual row itself (a transform,
so its measured height holds; `data-arrival="live"` for tests) and the follow
pin takes the log to its end. Scrolled up, nothing moves and
`NewMessagesButton` counts them (a zero-height sticky strip whose content is
`items-start`, so `-translate-y-full` lifts the whole button clear of the
composer); following again by any route clears it. A
row the reader sent while scrolled up takes them to the end. The initial load,
an older page, a conversation switch and an anchored window (#1039) never
classify. Classification is once per timeline (StrictMode renders twice) and
the count is applied in a layout effect. `frontend/tests/live-append.test.ts`
and `e2e/message-motion.spec.ts`; the token rules are `docs/design/README.md`
→ Motion.
### Query layer (#874)

Four rules, each of which had been broken somewhere and cost real round trips:

- **A list fetches for the whole list, never per row.** The list owner calls one
  batched hook and hands each row its slice as a prop (`useLastMessages` →
  `LastMessagePreview`). A row that fetches for itself multiplies by N and does it
  again on every invalidation.
- **`refetchOnWindowFocus` stays off.** The global default in `main.tsx` is `false`
  for a documented reason; freshness comes from realtime events and explicit
  invalidation. Exactly one hook overrides it — `useMediaPermissions`, because OS
  permission state changes outside the app entirely and no event exists for it. If
  you find yourself wanting the override, the missing piece is usually a realtime
  event: #874 added `membership_changed` publishes to `create_channel`,
  `update_channel` and `update_group`, which is what let the sidebar drop it;
  `create_group` sends one to the creator's own inbox, so the user's other
  devices list a group the moment it exists (`mls.md` → "A new group has no
  room yet").
- **A cache key names its INPUTS, in full.** Not their count
  (`useAllPendingJoinRequests` was keyed on `adminGroupIds.length`, so two different
  sets of three groups shared one entry), and not a key already meaning something
  else (`useUserProfile` and `useOtherUserProfile` shared one key holding two
  different response shapes).
- **Invalidate the narrowest prefix that actually changed.** `['groups']` also
  matches every group's channel list; `membership_changed` used to invalidate all of
  it. Where a key puts the id in the middle (`["groups", <id>, "members"]`) and no
  prefix selects the right set, use a `predicate` rather than widening.
- **A `queryFn` fetches and returns. It does not write to a store (#928.)** React
  Query runs it on refetch, on retry and on cache-restore, in no guaranteed order
  against render, and skips it entirely on a cache hit — so a store write inside one
  is mutated by background refetches nobody asked for, and *missed* exactly when the
  data was already cached. `useUserProfile` hydrated `appStore.userAvatarUrl` from
  its `queryFn` (the local voice tile reads that field, and `VoiceSessionManager` is
  not a React consumer); it is now a `useEffect` keyed on the resolved value.
  Denormalising query data into a store at all is a last resort for non-React
  readers — prefer reading the query. Guarded by
  `frontend/tests/query-store-boundary.test.ts`, which scans every `queryFn` in
  `hooks/queries/`.

Counts are asserted, not assumed: `e2e/ipc-efficiency.spec.ts` reads the per-command
tally the Tauri mock keeps (`window.__tauriInvokeCounts`) and pins how many calls each
interaction may make.

### Presence

`presenceStore` infers presence from LiveKit room participation, keeping a
`user_id → room_id → in use` map so leaving one shared room doesn't flip someone
offline while they're still in another. Three states (#2110): **online** while any
shared room shows the user in use, **away** while every room that shows them shows
them not in use, **offline** while none shows them (`statusFromRooms`). "In use" is
the LiveKit participant attribute `active`: `"0"` means running but not in use, and
only an explicit `"0"` counts, so a build that predates the attribute (which sets
none) still shows online. A user is in use in a room while any of their sessions
there is (`livekit_roster::presence_by_user`, the one rule both apps use). Desktop
writes its own attribute through the core: the renderer's
`userActivityStore.presenceActive` (visible and not idle; a blur alone is not away,
focus is back at once) goes to `set_presence_active`, and the shell reports a
hidden window (`set_window_hidden`, `src-tauri/src/lib.rs` `note_window_hidden`).
Mobile writes it from `AppState` in `lib/realtime/client.ts` (background → `"0"`,
foreground → `"1"`). Changing an attribute needs the token grant
`canUpdateOwnMetadata`, which the DS adds to every non-view token. Away draws a
crescent in the dot's box: the online dot with a circle four fifths its size, in
the ring's colour, bitten out of its top corner. `isPresent` (online or away)
filters the right panel's people lists; a call can be placed to an away peer.
Two properties are load-bearing:

- **`status` / `isPresent` are deliberately NOT MobX actions.** Actions run untracked, so an
  `action` here would leave its `byUser` reads invisible to the calling
  `observer()` and presence would stop updating live. They stay plain methods,
  excluded via `makeAutoObservable(this, { isPresent: false, status: false })`.
- **The local user is tracked separately.** Room events only ever describe
  *other* participants — nothing tells us we are online — so `byUser` never
  contains us and every surface would report the signed-in user as offline.
  `appStore.setCurrentUser` (and `logout`) pushes the id into
  `presenceStore.setSelfUserId`, and `status` short-circuits to online for it. The
  dependency is one-way (`appStore → presenceStore`; presence imports nothing of
  ours) so it cannot cycle. Don't paper over this at a call site with a
  hardcoded `presence="online"`.
- **A room's flag is per user, but a user holds several sessions in it** — one
  per device, and in a DM a call's session beside the realtime one (#1919). The
  core (`commands/livekit/realtime.rs`) therefore reports `present: false` only
  when the user's *last* session leaves the room (`emit_departure`), and
  `subscribe_realtime` replays presence for rooms already connected, so a
  renderer that reloads does not start with everyone offline. Seeds and
  departures share `LiveKitState::presence_lane`, so one can't overwrite the other.

**Mobile (#2059)** follows the same rule with a different feed. Its rooms are
joined by the JS LiveKit SDK (data-only), not by the core, so there is no
`presence_changed` event: on every roster change of a room (connect, a
participant joining or leaving, a reconnect) `mobile/lib/realtime/client.ts`
hands the room's remote wire identities, and the ones whose `active` attribute is
`"0"`, to the core's `livekit_room_presence` bridge arm (also on
`ParticipantAttributesChanged`), which resolves them through the same `#836` cache desktop uses
(`commands/livekit_roster.rs`, always compiled) and answers the people present,
self excluded, once each whatever their sessions (`present_user_ids`, the same
"last session" rule as `emit_departure`). Who a participant counts as is one
function, `livekit_roster::present_user`, which desktop's `emit_presence` calls too. `mobile/stores/presenceStore.ts` keeps
those per-room snapshots (`setRoom` / `clearRoom`, the only input, so another
source can feed it without touching readers); a room the device leaves is
dropped, since it can no longer vouch for anyone. `status` stays tracked (not
an action), `online` is computed by content, and self comes from
`appStore.setCurrentUser` and is cleared by `logout`, as on desktop. Logic is
pure in `mobile/lib/presence.ts` (`tests/presence.test.ts`).

Every user avatar on mobile is one component, `mobile/components/UserAvatar.tsx`:
photo or letter, alias picture (`aliasKey`), an editor's just-picked picture
under a spinner (`previewUri` / `busy`), sizes `sm`/`md`/`lg`/points, and the
dot in its corner, desktop's geometry (`presenceDotGeometry`: a quarter of the
avatar, 5 at least, a 2-point ring 2 points past the corner). Online is the
accent ringed in the surface behind the avatar (`on`: `bg`, `panel`, `raised`,
`high`); away is that dot bitten into a crescent (`awayBite`); offline is hollow,
`bg` ringed in `accentMuted`. A bot is a user and
follows the same rule (its Bot badge sits by the name, not on the avatar). The
letter tile `Avatar` in `ui.tsx` is drawn directly only for groups (rounded, no
dot), and a group DM's stacked pair passes `presence={false}`: it stands for
the conversation. Maestro reads `presence-online|away|offline-<testID>` through
`<Screen>`'s `AvatarProbe` (`flows/presence.yaml`; someone else going online,
away and offline, and the peer seeing the phone away in the background, in
`scripts/maestro-typing.sh` → `two-client/presence/`). Desktop: `e2e/presence-away.spec.ts`.

### The right panel (#824, #904)

The panel is a **flex sibling of `<Outlet />`** in `AppShell`, never an overlay — opening it reflows the message list.

**Open/closed and shape are two different pieces of state (#904).**

| State | Where it lives | Reacts to the route? |
| --- | --- | --- |
| Is the panel open? | `stores/rightPanelStore` → `localStorage` key `pollis-right-panel-open:<userId>` | **No.** Only the user toggling it moves it. |
| Which shape, and whose data? | `?thread=<ULID>` for a thread; otherwise the members roster, scoped by `appStore` selection | **Yes.** That is what the panel is for. |

Open/closed used to be a `?panel=` search param, which is what broke it: nothing in the app carries search params across a navigation (every `router.navigate({ to })` produces a bare URL), so the param was dropped on every sidebar click and the panel fell back to a SKIN default — shut in `terminal`, open in `modern`. One bug, two faces: a terminal panel that would not stay open, a Modern one that would not stay shut. It is now device-local and **keyed by user id**, the same scheme as the device-local language (`i18n/storage.ts`) and font size (`loadDeviceFontSize`), so a shared OS account never leaks one person's layout to the next.

**Seeding.** A device with nothing remembered falls back to the synced `right_panel_open_by_default` preference, else the skin's historical default — and then **writes that answer down**, once the preferences query has settled (the skin is read from that same query, so an earlier seed would record the loading placeholder). The write is what keeps the skin out of it: after seeding, the skin is never consulted again, so switching between `terminal` and `modern` cannot open or close the panel. The Preferences switch writes BOTH halves — device-local (so it actually moves the panel you are looking at) and synced (so the next new device seeds from it).

`validatePanelSearch` (`frontend/src/types/panel.ts`) is declared on the **root** route, because the panel is AppShell's chrome rather than any one page's. It drops unrecognised values instead of throwing, so a stale or hand-edited link falls back to a plain conversation view rather than blanking the app. `useRightPanel` owns the only write path for both halves.

**`useRightPanel` navigates with an explicit `to: pathname`** — a relative `to: "."` would resolve against `/` (AppShell renders at the root route) and throw the user out of their conversation, and omitting `to` leaves the search type unresolved. It navigates *only* when a thread id actually needs clearing; plain open/close touches the URL not at all.

Coverage: `e2e/right-panel-persistence.spec.ts`, both skins.

**Chrome mirrors the left sidebar.** The panel's close affordance is a **footer**, not a header: a full-width `min-h-composer border-t border-line` button with the label on the left and a `<kbd>` on the right carrying the live `useShortcutLabel("app.toggleRightPanel")` combo (default `mod+shift+b`, the shifted twin of the sidebar's `mod+b`). AppShell binds the same command id, so the chip and the key can't drift. Width tracks `--side-w` and the aside carries `font-mono`, which is the entire skin switch — terminal renders DM Mono, Modern re-points `.font-mono:not(.font-machine)` at the sans face. Terminal additionally borrows the sidebar's `SectionHeader` chrome (sticky `h-bar` strip, hairline under, a second hairline above every section after the first) and its one-text-line rows with a bare `PresenceDot`; Modern keeps the airier avatar rows.

**Content is contextual, the column is not.** The panel's context comes from the route alone (`RightPanel/panelContext.ts`, pinned by `frontend/tests/panel-context.test.ts`), never from `appStore.selected*`: those outlive the page that set them, which once left a channel's group roster on every settings page. Any `/groups/<id>/…` page lists that group's **other members who are online**; a channel adds threads, pins and its media. `/dms/<id>` (and its settings) lists everyone in the conversation, you included, with safety numbers and media. Every other page (Preferences, Search, root, …) lists the **online people you have a DM open with**, named from the DM list, never a raw id. No media grid off a conversation, and a stale `?thread=` there falls back to the people list rather than rendering an empty thread. Presence is `presenceStore`; test builds expose it as `window.__pollisPresence` so specs can mark people online.

**A 1:1 call shows its DM (#2116).** On `/call/<id>` the panel's default shape is `"dm"`: the 1:1 DM with the other party (the voice counterparty, else the ringing caller or callee), resolved by `utils/callDm.ts` from the DM list — members exactly self + peer, so a group DM containing the peer never counts, and with no such DM the panel is the people list as before (a call never creates a DM). It mounts `Layout/DMChat`, the one DM chat view the DM page also renders: selection (so the realtime wake's `isSelected` and `useReadWhileViewing` treat it as on screen, #2056), the durable read cursor, receipts, then `MainContent` without autofocus. Threads, pins and safety opened from it win over it, as `?thread=` does on a DM page, because the panel context's conversation on a call is that DM. Open/closed is still `rightPanelStore`. Group voice channels never use `/call/`, so they never get one. Coverage: `e2e/call-dm-panel.spec.ts`, `frontend/tests/call-dm.test.ts`.

**The media grid is the message log's thumbnails.** `MediaGrid` renders `AttachmentDisplay` in its `tile` mode (a square that fills the cell instead of the fixed 96×96 thumb) — the same blurhash placeholder while bytes resolve, the same `0.5rem` corners, no border, click-to-lightbox — so a picture looks identical in the panel and in the chat. It used to be a separate `MediaTile` with none of that; the search page's `ResultThumbnails` used the same tile and now renders the same component. The grid is pictures and videos only (`isVisualMedia` in `MembersPanel`, the split `MessageItem` makes); audio and files stay in the log. Coverage: `e2e/right-panel-media.spec.ts`.

**Full-window viewers draw through `ui/WindowLayer`.** The picture spotlight, the audio viewer, the media page's viewer and the composer's attachment preview portal into `#root` instead of rendering where they were opened. A log that faded in after its spinner, or a message that rose in live, keeps its `motion-*` animation filled, which makes it a stacking layer; a `position: fixed` viewer inside it stacked below the panes after it, so the right panel and composer painted over its backdrop. Coverage: `e2e/media-spotlight.spec.ts` ("covers every pane", Chromium and WebKit).

### Resizable side panels (#985)

Both side columns — the left `Sidebar` and the right `RightPanel` — are dragged by a
`ResizeHandle` on their **inner** edge. One component serves both: same gesture, same
bounds, one place to fix a bug in either. The three behaviours are the ones Slack,
Discord and VS Code all ship, and they behave the same way here: **drag** to resize,
**drag past the minimum** to collapse, **double-click** to reset.

The handle straddles the panel's hairline border (`w-2`, half over each side — the VS
Code sash arrangement) so it is comfortably grabbable while the visible affordance
stays a **1px solid line** at the edge, painted `bg-line-strong` on hover and for the
duration of the drag. No glow, no wide hover band.

**Widths are device-local `localStorage`, `pollis.layout.sidebarWidthPx` and
`pollis.layout.rightPanelWidthPx`.** Not the synced user-preferences blob and not the
database — deliberately, and for two reasons:

- A width answers *how much of THIS screen* is worth spending on a channel list. A
  13" laptop and a 34" ultrawide want different numbers, and syncing forces one
  machine's answer onto the other. Same reasoning as the right panel's open/closed
  state, the device language (`i18n/storage.ts`) and the device font size.
- Nothing on the server has any use for it, and a width arriving over the network
  could move a panel the user is looking at.

Unlike the right panel's open/closed state these keys are **not scoped by user id**.
That state is seeded from a synced preference, so it already waits on a query and a
signed-in user; a width has to be on the element at **first paint** or the layout
visibly jumps from the default to the user's measure, and at first paint there is no
user id yet. `panelWidthStore` therefore reads both keys in its field initialisers, at
module eval.

**Default is still the token.** A panel with no stored width renders with `w-side`
(`--side-w`, a per-skin rem measure), so the default keeps tracking the skin and the
font-size preference. A stored width is an inline `style={{ width }}` — the sanctioned
runtime-computed exception. Never both on one element: that would be two sources for
one CSS property, which is exactly what the class-order rule forbids. Double-clicking
a handle stores `null`, which is what makes "reset" mean *the token* rather than a
hardcoded number.

**The bounds** live as pure arithmetic in `components/Layout/panelWidth.ts`, covered by
`frontend/tests/panel-width.test.ts`:

| Rule | Value |
| --- | --- |
| Minimum | **50px**. Landing exactly on it is a legitimate width. |
| Below the minimum | **Collapse**, not a clamp — `resolveDrag` returns a union, not a number. |
| Maximum, one panel open | Window width **− 50px** (`MIN_CONTENT_PX`, the centre column's floor). |
| Maximum, both open | Window width **− the other panel's measured width − 50px**. |
| Window too small for both | Each panel floors at 50px rather than collapsing something the user opened. |

The combined rule is deliberately "bounded by what the other panel *actually*
occupies" rather than a fixed half-the-window split, which would stop someone widening
one panel while the other is a stub. The other panel's width has to be **measured**,
not read from the store, because a panel on the token default has no pixel number
anywhere but the DOM; `usePanelWidth` reports `offsetWidth` back after every render and
0 on unmount.

**Collapse is the existing collapse.** Dragging shut calls the same writer the keyboard
uses — `onToggle` (`app.toggleSidebar`, `mod+b`) and `setPanel("none")`
(`app.toggleRightPanel`, `mod+shift+b`) — so there is one collapsed state, not a
second drag-only one. Collapsing deliberately writes **no width**, so reopening
restores the width it was dragged from and never a 0 or a stuck 50. The collapse lands
on pointer-up rather than mid-drag: the handle is a child of the panel it resizes, so
an unmount mid-gesture would strand the pointer capture. While below the minimum the
panel visibly pins at 50px instead.

**Clamping.** `panelWidthStore.clampToWindow` runs on `window`'s `resize` event (from
`AppShell`, event-driven — no polling) and from `usePanelWidth`'s effect, which covers
the other case that changes the arithmetic: the *other panel opening*, after this one
was dragged wide while it was shut. It clamps the sidebar first and bounds the right
panel with the result, so one pass cannot leave a pair that together overflow. It only
ever narrows, and a pass that changes nothing writes nothing, so it converges.

**Cost.** `pointermove` fires at 60–1000 Hz; a `setState` per move would re-render the
whole sidebar subtree (every group, channel, DM row and badge) to move one edge a few
pixels. So a move writes `panel.style.width` directly and React is not involved during
the drag at all — the store and `localStorage` are written **once**, on release, which
is the only moment a width is worth remembering. The imperative style is cleared before
that write so the committed render owns the width afterwards.

**A drag selects nothing (#2128).** `pointerdown` calls `preventDefault()`, so no
selection starts from the press, and sets `<html data-resizing="true">`, which
`ResizeHandle.css` turns into `-webkit-user-select: none` + `user-select: none` (and the
col-resize cursor) on every element, `!important` so text that opts back in with
`user-select: text` is covered too. The prefixed property is the load-bearing one:
WebKit, the shipping WebView on macOS and Linux, ignores the unprefixed one, so the old
`body.style.userSelect = "none"` worked in Chromium and did nothing in the app. The flag
comes off on every way a drag ends: `pointerup`, `pointercancel`, `lostpointercapture`
(a release outside the window included), `window` `blur` (focus taken mid-drag with no
release) and unmount. `e2e/resize-no-select.spec.ts` drags both edges in both looks, on
Chromium **and WebKit** (the config's `webkit` project; Chromium alone passed on the
broken code).

**RTL.** Which physical edge moves is measured at pointer-down (whichever edge the
handle is nearer to is the one that moves), so the same component works under
`dir="rtl"`, where the sidebar is drawn on the right and grows leftwards, without
knowing the reading direction.

### Composer completions: `/command`, `@mention` and `:shortcode:`

`ChatInput` carries **three** autocomplete tracks and they are built to the same
shape, so learning one is learning the other:

| | commands (#2018) | mentions (#843) | emoji shortcodes |
| --- | --- | --- | --- |
| trigger | `/` as the message's first character | `@` at a word start | `:` at a word start |
| parser | `utils/slashCommands.ts` → `commandQueryAt` | `utils/mentions.ts` → `mentionQueryAt` | `components/Emoji/emojiShortcodeQuery.ts` → `shortcodeQueryAt` |
| Modern skin | `ui/CommandSuggestList` above the composer | `ui/MentionSuggestList` above the composer | `ui/EmojiSuggestList`, same anchoring |
| terminal skin | ghost node, Tab accepts | ghost node inside `ui/RichTextInput`, Tab accepts | same ghost node, Tab accepts |
| candidates | the group's approved Apps' commands granted this channel (`list_group_commands`) | the conversation's roster | custom emoji the user may send, then the standard table |

**Commands (#2018)** are ordinary messages. On send, `classifyCommandSend` decides: a name two
Apps here declare without the bot's `@handle` is not sent (inline `command-notice`); a
`request: true` command goes to `send_command_request` and is never posted; anything else,
unknown commands included, is a normal send. Picking a shared name inserts `/name @bot `.
`mobile/lib/slashCommands.ts` is a port held to the same text (`frontend/tests/slash-commands.test.ts`).

**A trigger only opens at the start of the string or after whitespace.** That one
rule is what keeps `http://example.com` and `10:30` from ever reading as a
shortcode, and `a@b.com` from reading as a mention; both parsers share it and both
have negative tests for it (`frontend/tests/emoji-shortcode-query.test.ts`).

**Enter / Tab / Esc have exactly one owner.** `handleKeyDown` tests the command track
first (it opens only on the message's first word, so it never overlaps the others), the
mention track second and the emoji track third, and an open mention query suppresses the
emoji one outright. The two cannot in fact both be open — neither body alphabet
contains the other's trigger character — but the precedence is written down so a
future widening of either alphabet has one place to be reasoned about.

**The alphabets are not the same.** A custom emoji shortcode is `[a-z0-9_]{2,32}`,
enforced by pollis-core and the DS. The standard aliases vendored from gemoji also
use `+` and `-` (`:+1:`, `:-1:`, `:e-mail:`), so the composer's body class is
`[A-Za-z0-9_+-]`. That widens what the *composer will look up*, never what a custom
shortcode may be — a query containing `+` simply cannot match a custom emoji.

**Custom emoji beat standard ones**, in the suggestion list and in direct
substitution alike: a group that uploaded its own `:tada:` means that one. Same
rule `emojiSearch.ts` already applies in the picker.

**Substitution happens in the composer, before send, so the wire format is
untouched.** Typing the closing `:` of a complete shortcode replaces the whole
`:name:` on the spot, Slack-style — a standard emoji becomes the literal Unicode
character, a custom one becomes the existing `<:shortcode:content_hash>` token.
There is no new grammar on the wire, nothing to parse in Rust, and no migration.
Accepting from the list or the ghost adds a trailing space (the word is finished);
typing the colon yourself does not (you are mid-word).

**The 1,910-entry table stays out of the startup chunk.** `emojiData.ts` is the
largest module in the bundle and #874 code-split it behind the picker's lazy
import; the composer is always mounted, so `components/Emoji/emojiShortcodeIndex.ts`
is the *only* module in this path that imports it, and `useShortcodeEntries` pulls
it in with a dynamic import once the composer takes focus. `emojiShortcodeQuery.ts`
itself imports nothing but a type, which is also what makes it unit-testable under
`node --test`.

**Skin-tone variants (`:wave::skin-tone-3:`) are out of scope.** Completions use the
tone already stored by the picker; there is no tone syntax in the composer.

### Emoji coverage (#2094)

The table is **every fully-qualified emoji in Unicode's `emoji-test.txt`**
(Emoji 16.0: 3,781 lines), minus the 1,875 skin-tone forms, plus the four hair
styles (🦰 🦱 🦳 🦲, components the table has always carried): **1,910 entries**,
where the old hand-drawn codepoint ranges gave 1,581 and skipped whole blocks
(🫡 🫠) and every sequence. The file is vendored byte for byte as
`scripts/emoji-test.txt`, with its URL, version, sha256 and Unicode-3.0 license in
`scripts/emoji-test.json`; the generator refuses a file whose sha256 differs and
refreshes both with `python3.14 scripts/generate-emoji-data.py --refresh-emoji-test`
(network; a plain run stays offline). Categories are the file's CLDR groups
(Smileys & Emotion and People & Body folded into People).

- **`char`.** A single codepoint stays bare (no U+FE0F), as before, so stored
  reactions, recents and shortcode keys keep matching; `emojiDisplayChar` adds the
  selector below U+1F000 at display time. A sequence (ZWJ, keycap, flag) is stored
  fully qualified, selectors included ("❤️‍🔥" = 2764 FE0F 200D 1F525), and shown and
  sent as is. Every vendored JSON key is `char` with U+FE0F stripped.
- **Skin tones.** `tonable` means the file lists all five *uniform* tones (every
  person the same tone, the only kind one picker setting can ask for).
  `applySkinTone` puts the tone after the first codepoint and drops a U+FE0F there
  (🧑‍💻 → 🧑🏽‍💻, ⛹️‍♂️ → ⛹🏽‍♂️); the seven two-person sequences where both people take
  it (🧑‍🤝‍🧑, 👩‍❤️‍👨 …) use `TONE_TEMPLATES`. The generator checks both rules against
  the file, and `frontend/tests/emoji-coverage.test.ts` checks that every toned
  string the picker can make is listed and every listed uniform form is reachable.
  The old ranges marked six non-modifier bases tonable (🧐 🧞 🧟 👯 🤼 👪), which
  glued a stray swatch on; they no longer are.
- **Reactions.** A reaction is the picked string, stored and matched byte for byte
  by the DS with no length cap (`a_multi_codepoint_reaction_round_trips_byte_for_byte`
  in `pollis-delivery/src/messages.rs`), so a ZWJ or tag sequence is one pill.
  Playwright: `e2e/emoji-coverage.spec.ts`; Maestro: `flows/emoji-coverage.yaml`.
- **Size.** `emojiData.ts` is ~120 KB (was ~96 KB) and each annotation module ~25%
  larger; both stay lazy chunks (#874). The picker opened in the same ~1 s on the
  Playwright dev server before and after (People now mounts 559 cells).
- **Fonts.** Glyphs come from the platform: Apple Color Emoji (macOS/iOS, WebKit),
  the system Noto Color Emoji on Android and Linux. An Android without the updatable
  emoji font (Google Play system updates, Android 12+) draws an emoji newer than its
  font as a box or as its pieces, as every other app on that phone does; the app does
  not bundle a font.

### Picker order and category tabs (#1972)

Within a category the table follows the CLDR emoji order, the order of the
vendored `scripts/emoji-test.txt` (#2094; before that a trimmed
`scripts/emoji-order.json`). Before #1972 it was codepoint order, which led People
with the old BMP symbols (☝ ☹ ☺ … ❣ ❤) instead of 😀. One generator run writes
desktop's and mobile's tables;
`frontend/tests/emoji-order.test.ts` pins the order and that both copies match.
Search ties (same tier, same name length) fall to table order, so `corazón` in
Spanish now lists 💔 "corazón roto" just ahead of ❤ "corazón rojo".

Mobile's `EmojiPickerSheet` has desktop's category rail as a row of tabs above the
list (`emoji-category-tabs`, one `emoji-category-<section>` per header: recent,
each custom group, the eight categories), on the first sheet as on every later
one. A tab jumps (`scrollToIndex`, with a near-then-exact fallback for rows not
yet laid out); the tab of the section at the top of the list is selected (accent
glyph, `accessibilityState.selected`). A search shows no tabs. Rules:
`mobile/components/emoji/pickerTabs.ts`.

### Picker search and labels are localized (#901)

`emojiData.ts` carries only the English Unicode name, so until #901 a Spanish
user got a translated picker where `corazón` found nothing. The per-locale names
and keywords are **CLDR emoji annotations**, vendored by
`scripts/generate-emoji-data.py --refresh-annotations` into
`scripts/emoji-annotations.json` (trimmed to the 1,910 entries the table emits;
flags come from CLDR's `annotationsDerived`) and emitted as one module per locale
under `components/Emoji/annotations/`. Each is as large as the table itself, so
the same #874 rule applies: `useEmojiAnnotations` dynamically imports **the active
locale's table and English's**, never all of them, and caches the built maps for
the session. Until they resolve the picker searches Unicode names alone — the
pre-#901 behaviour, never a broken state.

`emojiRank.ts` is the ranking, kept to type-only imports so
`frontend/tests/emoji-search-i18n.test.ts` can drive it under `node --test`
against the real generated tables. Tiers: exact **name** (Unicode, localized, or a
custom shortcode), name prefix, exact **keyword**, keyword prefix, then any
substring — names outrank keywords so "cat" surfaces 🐈 above the cat faces merely
tagged with it. English stays in the stack under every locale, the same rule the
page-keyword catalogues follow, so `heart` and `серце` both work for a Ukrainian
user. Cell labels and the preview strip show the locale's CLDR name
(`emojiDisplayName`) — "red heart" rather than "heavy black heart" in English too.

Adding a locale to `i18n/languages.ts` and re-running the generator with
`--refresh-annotations` is the whole procedure; the unit test fails if the two
lists drift or a table stops covering the full set.

Mobile shares the tables, in another shape (#2188). Metro does not split, so a module
per locale put every table (~4.7 MB) in the Hermes bundle and every OTA re-sent them.
Under `mobile/components/emoji/annotations/` only English is a module (`en.ts`, the
instant fallback); every other locale is `<lang>.emojitable`, the same rows as JSON,
which `metro.config.js` lists in `assetExts` (a distinct extension, never `json`, which
would turn the translation catalogues into assets too). The generated `index.ts` reads
one through `components/emoji/emojiTableAsset.ts` (expo-asset + expo-file-system, bounded
by a 5 s timeout) when the picker first needs it; assets are keyed by content, so an OTA
re-sends only a table that changed. A read that fails or stalls rejects, and
`useEmojiAnnotations` (still the byte copy of desktop's) keeps English and tries again on
the next open. `mobile/tests/emoji-table-assets.test.ts` pins the layout, the rows against
desktop's and the English fallback.

### The composer is a `contentEditable`, not a `<textarea>`

`ui/RichTextInput` replaced the composer's textarea so that a custom emoji renders
as an **inline image while you type** instead of showing seventy characters of
`<:shortcode:content_hash>`. Sent messages always rendered correctly
(`Emoji/EmojiText`); this was only ever an input problem.

**The value is still one plain string.** That is the load-bearing decision. The
DOM is a *projection* of the wire text and is read back into it after every edit
(`ui/richInputModel.ts`), so mentions, `:shortcode:` completion, drafts, the
`@all` hint, the history hand-off and the send path all still work on
`(text, caret)` exactly as they did — none of them learned a document model, and
no editor dependency was added (no Lexical, Slate or ProseMirror; the startup
chunk is unchanged).

**Serialization is the contract.** A text node contributes its characters; an
element contributes its `data-emoji-token` attribute, and only when that attribute
parses as a token; the ghost contributes nothing; a trailing `<br>` is an editing
host's filler and contributes nothing. No branch emits an element's markup, so a
`<`, `>` or `&` can reach the wire only by having been typed. Paste is
intercepted and reads `text/plain` only — the `text/html` flavour is never parsed.
`frontend/tests/rich-input-model.test.ts` pins the round trip, the near-token
(`<:oops:>` stays literal), the forged-attribute case and the paste rules.

**The children are built imperatively, not by React.** React reconciliation of a
`contentEditable`'s children destroys the caret and there is no way to opt out.
The element renders empty and the component owns everything inside it, which is
also why the DOM is rebuilt *only* when the value disagrees with what was last
serialized out of it — ordinary typing rebuilds nothing, so IME composition and
the caret survive.

**The inline ghost moved inside the editable.** The old `ui/InlineGhost` was an
absolutely-positioned invisible mirror of the textarea; it worked only because it
rendered identical text, and an emoji image of a different width breaks the
line-wrapping it depends on. The completion is now a `contenteditable=false` span
appended after the caret — which is exactly right, since the caller only offers a
ghost with the caret at end-of-value. Both tracks keep their own testids
(`mention-ghost`, `emoji-ghost`).

**A caret next to an emoji is decided against the model, never the engine.**
Backspace and forward-delete remove the token's whole byte range, because Chrome,
WebKit and Gecko each do something different beside a `contenteditable=false`
element. Arrow keys and drag-selection are left to the browser, which treats the
node as an atom on its own.

**Browser specs read `data-value`, not `.value`.** A `contentEditable` has no
`.value` for Playwright's `toHaveValue`, so the component mirrors the serialized
wire text onto that attribute on every change; `e2e/lib/harness.js` grows
`setComposerText` for the same reason on the WebDriver side.

## Components

> Generated from `frontend/src` by `scripts/ui-inventory.mjs` — the article said
> "regenerate rather than patch" for a long time before anything could (#933).
> Everything a line carries **after** its backticked path is a hand-written note
> and survives regeneration; everything before it does not, so prose belongs
> there or in a section above.

<!-- BEGIN GENERATED: component inventory (scripts/ui-inventory.mjs) -->
**301 `.tsx` files** under `frontend/src`, by directory. Regenerate with
`node scripts/ui-inventory.mjs`; `--check` fails if this is stale.

### `(root)` (3)

- **App** — `frontend/src/App.tsx`
- **main** — `frontend/src/main.tsx`
- **router** — `frontend/src/router.tsx`

### `components` (8)

- **ClientBlockedScreen** — `frontend/src/components/ClientBlockedScreen.tsx`
- **ErrorBoundary** — `frontend/src/components/ErrorBoundary.tsx`
- **ReleaseNotesText** — props: notes — `frontend/src/components/ReleaseNotesText.tsx`. A release's changelog entry on Software Update (#1916): paragraphs, bullets, bold and inline code from `utils/releaseNotes.ts`, every character a React text node (the text is unsigned CDN content: no HTML, no links). Always `lang="en" dir="ltr"`.
- **SearchPanel** — props: isOpen, onClose — `frontend/src/components/SearchPanel.tsx`. Selection moves by arrows, Tab/Shift-Tab, and the rebindable `search.next` / `search.prev` commands (defaults `mod+j` / `mod+k`, vim's direction). Those two register at priority 10 and only while the menu is open, which is what lets `mod+k` move the selection instead of re-firing `app.toggleSearch` and closing the menu the user just opened — Esc already closes it. All three routes call the same wrapping `selectNext` / `selectPrev`, and the hint row renders the live combos via `useShortcutLabel`, so a rebind shows up there.
- **TerminalApp** — props: onLogout, onLock, onDeleteAccount — `frontend/src/components/TerminalApp.tsx`
- **TerminalView** — props: visible — `frontend/src/components/TerminalView.tsx`
- **TypingIndicator** — props: channelId, conversationId, skin — `frontend/src/components/TypingIndicator.tsx`. A fixed one-line band over the composer, there and empty when nobody types, its text truncated to one line, so the messages never move as it shows or hides (#2082). Mobile's `components/chat/TypingIndicator.tsx` keeps the same band (`typing-band`), sized from the meta line height and the capped font scale.
- **UpdateScreen** — `frontend/src/components/UpdateScreen.tsx`

### `components/Auth` (13)

- **AppearanceChoiceScreen** — props: onDone — `frontend/src/components/Auth/AppearanceChoiceScreen.tsx`. A new user's one-time Terminal / Modern pick after sign-in, before the app opens (#1924); see "Skins" above.
- **AuthCard** — `frontend/src/components/Auth/AuthCard.tsx`. The narrow (360) centred card of the sign-in and PIN screens (#1731).
- **AuthError** — props: message — `frontend/src/components/Auth/AuthError.tsx`
- **BackdropScreen** — props: backdropOpacity, backdropSpeed, children — `frontend/src/components/Auth/BackdropScreen.tsx`. Full-window pre-app shell: dot-matrix backdrop + `TitleBar`; used by the sign-in, PIN, secret-key and enrollment screens and `App.tsx`'s logout / identity-setup states (#1731).
- **EmailOTPAuth** — props: onSuccess, prefillEmail, prefillNonce, onStepChange — `frontend/src/components/Auth/EmailOTPAuth.tsx`
- **EnrollmentApprovalPrompt** — props: requestId, newDeviceId, onResolved — `frontend/src/components/Auth/EnrollmentApprovalPrompt.tsx`
- **EnrollmentGateScreen** — props: linked, userId, userEmail, onEnrolled, onCancel, onResetComplete — `frontend/src/components/Auth/EnrollmentGateScreen.tsx`
- **LoginScreen** — props: knownAccounts, onAuthSuccess, onWipeComplete, notice — `frontend/src/components/Auth/LoginScreen.tsx`
- **OfferCode** — props: deviceName, onSignedIn — `frontend/src/components/Auth/OfferCode.tsx`
- **PinCreateScreen** — props: oldPin, onCreated, onCancel, headline, subline — `frontend/src/components/Auth/PinCreateScreen.tsx`
- **PinEntryScreen** — props: userId, username, onUnlocked, onForgotPin, onSwitchAccount — `frontend/src/components/Auth/PinEntryScreen.tsx`
- **PinField** — props: value, onChange, disabled — `frontend/src/components/Auth/PinField.tsx`. Masked 4-digit `InputOtp` + hidden e2e mirror input; shared by `PinCreateScreen`, `PinEntryScreen`, `ChangePinPage` (#1731).
- **SaveSecretKeyScreen** — props: secretKey, email, onConfirmed — `frontend/src/components/Auth/SaveSecretKeyScreen.tsx`

### `components/Bots` (11)

- **AppAccess** — props: manifest, grants, ceiling, narrowing, onChange, disabled, testId — `frontend/src/components/Bots/AppAccess.tsx`
- **AppChangeList** — props: changes, accepted, onToggle, disabled — `frontend/src/components/Bots/AppChangeList.tsx`
- **AppMark** — props: label — `frontend/src/components/Bots/AppMark.tsx`
- **AppNotice** — `frontend/src/components/Bots/AppNotice.tsx`
- **ApprovedAppSection** — props: view, approved, approverName, editable — `frontend/src/components/Bots/ApprovedAppSection.tsx`
- **AppSummary** — props: manifest, appHash, developerKey, source, marks, footer, testId — `frontend/src/components/Bots/AppSummary.tsx`
- **AppTrustNote** — `frontend/src/components/Bots/AppTrustNote.tsx`
- **BotAppSection** — props: groupId, botUserId — `frontend/src/components/Bots/BotAppSection.tsx`
- **BotPairingForm** — props: leadTitle, lead, command, children, ready, submitLabel, submittingLabel, failedLabel, onSubmit, cancel, testId — `frontend/src/components/Bots/BotPairingForm.tsx`. Add a bot / Add a host (#1182): the `pollis-bot` command, the machine notice, a `SasCodeInput`, busy until the core answers.
- **PairingAppReview** — props: preview, onAdd, onBack — `frontend/src/components/Bots/PairingAppReview.tsx`
- **PendingAppSection** — props: view, pending — `frontend/src/components/Bots/PendingAppSection.tsx`

### `components/Channels` (2)

- **PersonRow** — props: person, isSelf, testId, action, note — `frontend/src/components/Channels/PersonRow.tsx`. One person in a settings page's list of people (a secret channel's, a tag's, #294): avatar, name, handle beside a display name, "(you)", an optional row action.
- **SecretMemberPicker** — props: groupId, exclude, selected, onChange, disabled, emptyLabel, ariaLabel, testId, roles — `frontend/src/components/Channels/SecretMemberPicker.tsx`

### `components/Diagnostics` (2)

- **CopyDiagnosticsButton** — props: size, variant, className, short — `frontend/src/components/Diagnostics/CopyDiagnosticsButton.tsx`
- **SaveDiagnosticsButton** — `frontend/src/components/Diagnostics/SaveDiagnosticsButton.tsx`

### `components/Emoji` (9)

- **CustomEmojiImage** — props: contentHash, shortcode, sizeRem, className — `frontend/src/components/Emoji/CustomEmojiImage.tsx`. A failed resolve shows `:shortcode:` and is not final (#1562): `useEmojiImage` retries after 2 s, 10 s and 30 s, then on the window becoming visible or the network coming back. Mobile's `mobile/components/emoji/CustomEmojiImage.tsx` does the same (then on return to the foreground) and holds a plain View until resolved — a source-less RN `<Image>` fires `onError` on iOS, which used to latch every custom emoji into its text fallback there.
- **EmojiCategoryRail** — props: entries, activeId, onJump — `frontend/src/components/Emoji/EmojiCategoryRail.tsx`
- **EmojiCell** — props: item, toneIndex, annotations, index, onSelect, onPreview — `frontend/src/components/Emoji/EmojiCell.tsx`
- **EmojiDropZone** — props: onPick, onReject, disabled, children — `frontend/src/components/Emoji/EmojiDropZone.tsx`. The image-first half of the custom-emoji upload (Discord's model): drop a gif/image anywhere on the window or click to browse, and the file's PATH — never its bytes — goes to the caller. Registers as an *inline* drop target so `AppShell`'s full-window drop overlay stays out of the way and this zone lights up instead; a native drag never reaches the DOM, so "drag-over" is a window-level fact rather than a hover.
- **EmojiPicker** — props: onSelect, onClose, closeOnSelect, className, maxHeight — `frontend/src/components/Emoji/EmojiPicker.tsx`
- **EmojiPickerButton** — props: onSelect, closeOnSelect, placement, align, className, ariaLabel, buttonClassName, icon, iconSize, iconClassName, navAction, panelTestId, onOpenChange — `frontend/src/components/Emoji/EmojiPickerButton.tsx`. The trigger plus its anchored, non-modal panel. **`placement` is a preference, not an instruction** (#1028): the panel is a fixed `h-[24rem]`, and a side fixed at the call site is wrong exactly when the trigger nears the edge it opens toward — a short window, a large font setting (the panel is sized in `rem`, so it grows while the viewport does not), or a layout that rides the composer high. It then rendered off the top of the content region, which `AppShell` clips with `overflow: hidden`, making the missing part unreachable rather than merely off-screen. `pickerPlacement.ts` resolves the side from the trigger's measured rect: the preference wins whenever the panel fits there, the other side is taken when it does not, and only when neither fits is the panel clamped (`maxHeight`) to the roomier side, with a tie keeping the preference so nothing flaps. Re-measured on `resize` and on `scroll` (capturing, since scroll does not bubble) while open.
- **EmojiSection** — props: id, title, items, toneIndex, annotations, baseIndex, onSelect, onPreview, scrollRoot — `frontend/src/components/Emoji/EmojiSection.tsx`
- **EmojiText** — props: text, renderText, jumbo — `frontend/src/components/Emoji/EmojiText.tsx`
- **SkinTonePicker** — props: toneIndex, onChange — `frontend/src/components/Emoji/SkinTonePicker.tsx`

### `components/HistoryTransfer` (6)

- **HistoryApprovalCard** — props: request, deviceName, onApproved, onDeclined — `frontend/src/components/HistoryTransfer/HistoryApprovalCard.tsx`
- **HistoryOfferScreen** — props: sources, onContinue — `frontend/src/components/HistoryTransfer/HistoryOfferScreen.tsx`
- **HistoryTransferSection** — `frontend/src/components/HistoryTransfer/HistoryTransferSection.tsx`
- **LinkedHistoryRequest** — props: deviceId, deviceName — `frontend/src/components/HistoryTransfer/LinkedHistoryRequest.tsx`
- **SourcePicker** — props: sources, value, onChange — `frontend/src/components/HistoryTransfer/SourcePicker.tsx`
- **TransferStatus** — props: transfer, onDone, onRetried — `frontend/src/components/HistoryTransfer/TransferStatus.tsx`

### `components/Import` (3)

- **ImportHistoryView** — props: source, path, plan, groupId, userId — `frontend/src/components/Import/ImportHistoryView.tsx`
- **ImportPlanView** — props: plan, inviteSheet — `frontend/src/components/Import/ImportPlanView.tsx`
- **ImportResultView** — props: result, onOpenGroup — `frontend/src/components/Import/ImportResultView.tsx`

### `components/Invites` (3)

- **CreatedInviteLinkCard** — props: link — `frontend/src/components/Invites/CreatedInviteLinkCard.tsx`
- **InviteLinkManager** — props: groupId — `frontend/src/components/Invites/InviteLinkManager.tsx`
- **InviteLinkRow** — props: link, onRevoke, isRevoking — `frontend/src/components/Invites/InviteLinkRow.tsx`

### `components/Layout` (17)

- **AppShell** — `frontend/src/components/Layout/AppShell.tsx`
- **BreadcrumbNav** — `frontend/src/components/Layout/BreadcrumbNav.tsx`. The bar under the TitleBar: a back/forward chevron pair, then the clickable trail, then search + settings. The chevrons walk **router history**, one entry per click, the way a browser (and Slack, and Discord) does — there is no hierarchical "up one level" navigation any more; the trail's own segments are what jump up the tree. **Both are always rendered**, root included: a control that vanishes at the root shifts everything beside it sideways on the way home. When a direction has nowhere to go it is greyed out and truly `disabled` (a `ui/Button` `variant="ghost"`), so assistive tech is told what the grey says. Enablement comes from `stores/historyNavStore`, which subscribes to `router.history` (event-driven, never polled) and keeps a cursor plus a ceiling — `canGoBack` is `index > 0`, `canGoForward` is `index < maxIndex`, and a PUSH resets the ceiling to the new entry because it discards whatever was ahead. That arithmetic is pure in `utils/historyNav.ts` and pinned by `frontend/tests/history-nav.test.ts`; it exists because no browser API answers "can I go forward?" — `history.length` counts a session, not a direction, and never shrinks on a truncating push. The `nav.back` shortcut (Escape, handled in `AppShell`) routes through the same `historyNavStore.goBack()`, so the key and the chevron cannot land in different places. **Leaving a finished form (#2129):** every create/edit/confirm page leaves through `hooks/useFinishFlow` — never a plain `navigate` — on submit and on Cancel/Done alike: `finish(opts)` (typed like `navigate`) replaces the form's entry with the result, or, when the entry behind the form already is the result (Rename from the group page, Cancel back to Security), `historyNavStore.pop()`s to it, a Back whose notification is folded in as `POP` so the form also drops out of the forward stack. `leave()` is the same pop with no named target (Report). The store keeps each entry's pathname for this (`reduceHistoryPaths` / `finishMove` in `utils/historyNav.ts`, pinned by `history-nav.test.ts`). Back from a form that is still open is ordinary history. Users: Create group/channel, Rename group/channel, Start DM, Join by invite (both routes), Add bot / Add host / Delete bot, Remove member, Reset alias, Group alias, Leave group, Leave DM, Change PIN, Link device, Copy history, history-transfer approval, Report, and deleting a text or voice channel. Pages that save in place (Invite member, Emoji, Settings, Preferences) do not move and need none. Proven by `e2e/finished-forms-history.spec.ts`.
- **ConfirmPage** — props: title, paneTestId — `frontend/src/components/Layout/ConfirmPage.tsx`. A confirmation that is its own page (#1968): `PageShell` + `PageColumn` + `ConfirmBlock`. Leave group and Remove member; `e2e/confirm-form-patterns.spec.ts`.
- **ConversationHeader** — props: title, children — `frontend/src/components/Layout/ConversationHeader.tsx`. The `h-bar` top bar of the channel and DM pages (#1640): title on the start side, every action in one `flex items-center gap-2` row on the end side. Spacing and vertical centring live here only — actions carry no `me-*` margins and nothing is absolutely positioned (the DM call button used to be, and sat on top of the pin). In the DM header the call slot becomes a "Return to call" `PillButton` (same target as the voice bar's channel pill, via `activeCallIdOf` in `types/voice-state.ts`) while any 1:1 call is joining or joined. Pinned by `frontend/tests/conversation-header.test.ts` and `e2e/dm-header-actions.spec.ts`.
- **DMChat** — props: conversationId, pendingDmRequest, autoFocus — `frontend/src/components/Layout/DMChat.tsx`
- **MainContent** — props: pendingDmRequest, autoFocus — `frontend/src/components/Layout/MainContent.tsx`
- **PageShell** — props: title, children, scrollable — `frontend/src/components/Layout/PageShell.tsx`
- **ResizeHandle** — props: panelRef, edge, label, maxPx, onCommit, onCollapse, onReset — `frontend/src/components/Layout/ResizeHandle.tsx`. Shared by both side panels; drags write `style.width` straight to the panel and never through React. See [Resizable side panels](#resizable-side-panels-985).
- **Sidebar** — props: isOpen, onToggle — `frontend/src/components/Layout/Sidebar.tsx`. Its settings rows carry `sidebar-row-*` testids like `SectionHeader`'s, so navigation tests never match on a translated label (#932). Group headers are sticky (#2132): each group's row (and its admin "+" menu) sits in an opaque `sticky top-bar` wrapper (`sidebar-group-header-<id>`) inside its `<li>`, so it holds under the sticky Groups header while its channels scroll and the next group's header pushes it out; mobile's group panel already keeps its header above the channel list's scroll view (`e2e/sidebar-sticky-group-headers.spec.ts`, Maestro `group-header-pinned`).
- **SidebarCategoryLabel** — props: category, channelCount, isCollapsed, onToggle, unread, isAdmin, drag, onNewChannel, onRename, onDelete, isDeleting — `frontend/src/components/Layout/SidebarCategoryLabel.tsx`. A category's label (#2031): chevron, name, the collapsed unread roll-up; for admins "+" and ⋯, whose Rename and Delete replace the label in place.
- **SidebarGroupChannels** — props: group, isAdmin, collapsedCategories, toggleCategory, activeChannelId, activeVoiceId, connectedVoiceId, unreadCounts, voiceCounts, mutedChannels, creatingCategory, onCreatingCategoryDone — `frontend/src/components/Layout/SidebarGroupChannels.tsx`. One group's blocks of channels in the sidebar (#2031); see "Channel categories".
- **SidebarProfilePanel** — `frontend/src/components/Layout/SidebarProfilePanel.tsx`. Modern skin only; identity row + the persistent voice strip (channel, mic, deafen, screenshare, disconnect) that replaces terminal's `VoiceBar`. The status/channel text is a button that navigates back to the connected room (same targets as `VoiceBar`'s channel pill), and the strip floors on `min-h-composer` so it lines up with the composer across the sidebar edge.
- **SidebarRow** — props: indent, isActive, onClick, leading, chevron, label, badge, trailing, testId, dimmed, activateOn, onIntent, actions, actionsPinned, drag, variant, danger — `frontend/src/components/Layout/SidebarRow.tsx`. Every sidebar row (group, channel, category label, settings): its own button, an optional chevron, admin `actions` beside it, and the drag wiring an admin's row carries (#2031).
- **StatusBarDismissButton** — props: ariaLabel, onClick — `frontend/src/components/Layout/StatusBarDismissButton.tsx`
- **StatusBarSummary** — props: color — `frontend/src/components/Layout/StatusBarSummary.tsx`
- **TitleBar** — `frontend/src/components/Layout/TitleBar.tsx`
- **WindowResizeEdges** — `frontend/src/components/Layout/WindowResizeEdges.tsx`

### `components/Layout/RightPanel` (8)

- **MediaGrid** — props: attachments — `frontend/src/components/Layout/RightPanel/MediaGrid.tsx`
- **MemberRow** — props: userId, label, avatarKey, isAdmin, isBot, groupName, groupId, verification — `frontend/src/components/Layout/RightPanel/MemberRow.tsx`
- **MembersPanel** — props: groupId, channelId, conversationId — `frontend/src/components/Layout/RightPanel/MembersPanel.tsx`
- **PinnedPanel** — props: channelId, conversationId — `frontend/src/components/Layout/RightPanel/PinnedPanel.tsx`. Mobile counterpart (#1315): `mobile/app/conversation/pins.tsx`, a pushed page (iPad: a detail-pane page) behind the chat header's pin button — same rows (author, time, snapshot text + attachments, Unpin), plus a row tap that returns to the conversation scrolled to the message via `resolve_message_permalink` + `mobile/stores/messageJumpStore.ts`. The snapshot text renders through the timeline's body and link-preview components on both (#2127, "Link previews" above); `e2e/pinned-links.spec.ts`, `mobile/.maestro/flows/pinned-links.yaml`.
- **RightPanel** — `frontend/src/components/Layout/RightPanel/RightPanel.tsx`. The generic slot.
- **SafetyNumberPanel** — props: peerUserId, peerLabel, onBack — `frontend/src/components/Layout/RightPanel/SafetyNumberPanel.tsx`
- **ThreadMessageRow** — props: message, ctx, isRoot — `frontend/src/components/Layout/RightPanel/ThreadMessageRow.tsx`
- **ThreadPanel** — props: threadId, channelId, conversationId — `frontend/src/components/Layout/RightPanel/ThreadPanel.tsx`

### `components/Media` (4)

- **BlurhashCanvas** — `frontend/src/components/Media/BlurhashCanvas.tsx`
- **MediaGalleryView** — props: attachments, emptyLabel — `frontend/src/components/Media/MediaGalleryView.tsx`
- **SensitiveCover** — `frontend/src/components/Media/SensitiveCover.tsx`
- **SensitiveHideButton** — `frontend/src/components/Media/SensitiveHideButton.tsx`

### `components/Message` (31)

- **AttachmentDisplay** — props: attachment, tile, testId, roll — `frontend/src/components/Message/AttachmentDisplay.tsx`
- **AttachmentNotice** — `frontend/src/components/Message/AttachmentNotice.tsx`. What `AttachmentDisplay` draws, in place of the file, for an attachment it cannot open (#2109): one the operator removed ("File removed", `kind="removed"`) or one from a newer app version ("Update Pollis to open this file", `kind="update"`). No retry. Mobile: `MediaStatus` / `MediaImage` / `AttachmentTile` with `lib/media/removed.ts`.
- **DownloadStatusIcon** — props: status — `frontend/src/components/Message/DownloadStatusIcon.tsx`. Download / spinner / check glyph of `AttachmentDisplay`'s download buttons (#1731).
- **ImportedAuthorAvatar** — props: avatar, name, size — `frontend/src/components/Message/ImportedAuthorAvatar.tsx`. A moved group's unclaimed Discord author (#1180): their picture in the Discord server, which the move stored as a shared object, opened through `getMediaUrl` like a shared attachment; the letter tile while it opens or when there is none. Mobile: `mobile/components/chat/ImportedAuthorAvatar.tsx`.
- **KeyChangeNoticeRow** — props: noticeId, peerUserId, peerLabel, at, skin, onVerify — `frontend/src/components/Message/KeyChangeNoticeRow.tsx`
- **LastMessagePreview** — props: message, isLoading, aliases — `frontend/src/components/Message/LastMessagePreview.tsx`
- **LightboxActions** — props: status, downloadDisabled, onDownload, onClose — `frontend/src/components/Message/LightboxActions.tsx`
- **LightboxDownloadLabel** — `frontend/src/components/Message/LightboxDownloadLabel.tsx`
- **LinkPreviewCard** — props: host, title, description, thumb, href, onOpen, onRemove, loading, testId — `frontend/src/components/Message/LinkPreviewCard.tsx`. The one link-preview card (#1987), composer and timeline: fixed height (host, one title line, two description lines) so a late thumbnail never moves the log; a received card is an anchor opening the body link, a composer card carries ×. Mobile: `mobile/components/chat/LinkPreviewCard.tsx`.
- **MediaLinkUnfurl** — props: text, exceptHref — `frontend/src/components/Message/MediaLinkUnfurl.tsx`. Inline previews for image/video URLs found in message text. **Every host is click-to-load, with no allowlist.** Painting `<img src>` from message text makes merely opening a message fetch from a host the SENDER chose — a read receipt and an IP disclosure in one, from any message including an unaccepted DM request. There was an exception for `cdn.pollis.com`; it is gone, because the hostname comes out of the message (so the sender picks what the check is run against, and the path was never checked at all) and because a webview image request is the renderer's own, not `http_client`'s, so it cannot ride the relay overlay. The reveal is per-URL and deliberately not remembered.
- **MediaSpotlight** — props: items, startIndex, openedUrl, onClose — `frontend/src/components/Message/MediaSpotlight.tsx`. The image/video lightbox `AttachmentDisplay` opens (#1788). A card given `roll` (the message's attachments, passed by `MessageItem`, `ThreadMessageRow` and `PinnedPanel`) steps through that message's images and videos: prev/next buttons, ← / → (direction-aware, `horizontalArrowStep`) and an `n / total` position, wrapping at both ends. The roll is `spotlightRoll` in `utils/mediaRoll.ts`, mobile's `collectViewerItems` scoped to one message — same kinds (audio and files open alone), same attachment order, same wrap; `frontend/tests/media-roll.test.ts` runs both on the same message. The arrow listener exists only while a spotlight with more than one item is open, on the window's capture phase, so the log's arrow navigation never also moves. Each item mounts fresh (keyed by id): its URL resolves on arrival, and a still-covered sensitive neighbour shows its cover, revealed by a click. One difference is deliberate: mobile's roll carries on across the whole conversation, while desktop's stops at the message, as #1788 asks. The root carries `data-window-viewer` (as do the audio viewer in `AttachmentDisplay` and the Vault's `MediaGalleryView` viewer): while one is in the document, `index.css` makes every scrollbar transparent, because the Linux webview draws thin overlay scrollbars in a last pass above every stacking order and the chat's would otherwise show over the viewer (#1915). Any new full-window viewer needs the attribute. Coverage: `e2e/media-spotlight.spec.ts`.
- **MentionToken** — props: name, label, isSelf, isBot, groupName, skin — `frontend/src/components/Message/MentionToken.tsx`
- **MessageActions** — props: messageId, variant, pending, isOwn, canModerate, isSaved, isPinned, copyLinkState, onReply, onOpenThread, onToggleSave, onTogglePin, onCopyLink, onEdit, onDelete, onReport, onClaim — `frontend/src/components/Message/MessageActions.tsx`. The per-message hover toolbar, shared by both skins: Reply, Edit (own messages), and a "more" trigger whose anchored menu (icon + label rows, Delete last) carries thread/save/copy-link/delete. Non-modal — `absolute` inside its own `relative` wrapper, same shape as `EmojiPickerButton`. Its Escape claim uses `stopImmediatePropagation` so closing the menu never also fires the window-level `nav.back` Escape shortcut. Keyboard selection **inverts** the focused control (`focus:bg-accent focus:text-bg`; menu rows too, with Delete inverting to `bg-danger` instead of borrowing the affirmative accent) — a recolor alone was invisible in the terminal skin, and it replaces the browser's default focus ring on the menu rows. The inversion is on plain `focus:`, not `focus-visible:`, because `MessageList` projects nav state with a programmatic `.focus()` that WebKitGTK does not reliably treat as focus-visible — the row's own `focus-within:bg-hover` is plain-focus for the same reason. The one row that does **not** take the plain inversion is Copy link: it keeps focus after the click (the menu stays open so the copied/failed feedback lands where the pointer is, #897), so a solid accent fill would paint over its tone (#1059). Copied, the row steps its focus fill down to the selected-row tint (`focus:bg-active focus:text-accent`) so the accent text shows — a pressed button releasing; failed, it inverts to `bg-danger` like Delete. Focus never moves off the row: a keyboard user would lose their place in the menu. The "more" trigger rests one step brighter (`text-dim`) than Reply/Edit: three dots carry less ink than the arrow or pencil, so at a shared `text-muted` it read as disabled.
- **MessageAvatar** — props: userId, username, aliasKey, size — `frontend/src/components/Message/MessageAvatar.tsx`
- **MessageBody** — props: text, ctx, senderId — `frontend/src/components/Message/MessageBody.tsx`. Renders the formatting tree (#2142, "Message formatting" above), resolving `@mentions` as tokens in each run and delegating the rest to `LinkifiedText`. Used by `MessageItem`, `PinnedPanel`, `ThreadMessageRow` and the Vault. Plain `React.memo`, not `observer()` — it reads no observables, taking skin and the mention roster from `ctx`.
- **MessageItem** — props: message, ctx, replyToMessage, authorUsername, isAuthorAdmin, isAuthorNew, canModerate, isGroupStart, onReply, onOpenThread, threadReplyCount, onEdit, onDelete, onToggleSave, onCopyLink, onReport, onClaim, onTogglePin, copyLinkState, isSaved, isPinned, onScrollToReply, receipt, peerCount, isDm — `frontend/src/components/Message/MessageItem.tsx`. Memoised via `observer()`. `ctx` is the list-wide `MessageRenderContext`; `replyToMessage` and `receipt` are resolved per row BY THE LIST, replacing an `allMessages.find()` (O(N^2)) and a whole-`Map` receipts prop that re-rendered every row whenever any one receipt landed. The row's `hover:bg-hover focus-within:bg-hover` is its pointer/keyboard feedback; mobile's counterpart (`mobile/components/chat/MessageRow.tsx`, #1282) fades a touched row from `bg` to `raised` (`accentFaint` to `accentSoft` on a mention or jump-to tint) after a 100 ms delay, held through the long press and cleared on release, scroll or swipe, on the UI thread (timings in `mobile/lib/pressFeedback.ts`). The long press that opens the sheet also plays a haptic (#1286). Mobile gives tactile feedback for every significant non-navigation action — mutations through one `MutationCache` keyed on `meta.haptic` (`mobile/lib/queryClient.ts`), plus gestures, switches, two-tap confirms and copies; the rules are in `mobile/CLAUDE.md` → Haptics (desktop has no haptic surface). Layout parity (#1970, rule in `docs/design/README.md` → "Message rows"): mobile's header is one non-wrapping line, name in `semantic.text` then the time, as here; its attachments go through `mobile/components/chat/MessageAttachments.tsx` (also the Vault's entry rows), which puts several pictures and videos in a 2-up grid of equal squares (this component's wrapping 96px thumbs) ahead of the files list (`mobile/lib/media/messageAttachments.ts`), and a failed send's `UnsentActions` sit under the attachments.
- **MessageLinkPreview** — props: text, preview — `frontend/src/components/Message/MessageLinkPreview.tsx`. A received sender preview (#1987), drawn only through `matchPreviewLink`; thumbnail via `getMediaUrl` like an image attachment, blurhash until then. Modern look only (`MessageItem`, `PinnedPanel` and `ThreadMessageRow` through `MessageUnfurls`). Mobile: `mobile/components/chat/MessageLinkPreview.tsx` (thumbnail through `MediaImage`).
- **MessageList** — props: messages, conversationId, groupIdForNames, adminUserIds, viewerIsAdmin, onReply, onOpenThread, threadReplyCounts, onEdit, onDelete, onScrollToMessage, getAuthorUsername, hasMore, isFetchingMore, onLoadMore, hasNewer, isFetchingNewer, onLoadNewer, windowEpoch, focusComposer, linkPreviews, pinsConversationId, onVerifyKeyChange — `frontend/src/components/Message/MessageList.tsx`. Passing `focusComposer` opts the list into arrow-key log navigation (bash-history style): ArrowUp from an empty/first-line composer walks the log, Left/Right walk the focused row's action bar, ArrowDown past the newest (or Tab/Escape) returns to the composer. The pure state machine lives in `utils/messageNav.ts` (unit-pinned by `frontend/tests/message-nav.test.ts`), the live state in `stores/messageNavStore.ts`, and rows style keyboard focus purely via CSS `focus-within` so keystrokes re-render nothing; browser-level coverage is `e2e/message-nav.spec.ts`. Windowed via `@tanstack/react-virtual` — see "The windowed log" above; `components/Message/messageWindow.ts` (not a `.tsx`, so not listed here) is the only door from a message id to a live row, and owns the rem-based row estimates and load-more threshold (#934).
- **MessageQueue** — `frontend/src/components/Message/MessageQueue.tsx`
- **MessageReactions** — props: messageId, className — `frontend/src/components/Message/MessageReactions.tsx`. The reaction pills, rendered by **both** skins from `MessageItem` and gated on `!isDeleted`. Placement is the row's: both skins render them **inside** the body column. Terminal's body column is everything after the timestamp gutter: the name, `:` and text flow there as one inline line whose wrapped text continues under the name (#2130; #1489 had the text as a hanging block after `name :`), and the media unfurl, the attachment strip/file rows and the pills follow on their own lines, starting at the name. The `:` is selectable, so a copied line reads `name: text`; spacing sits on the `:` and badge spans, never on the name's `<bdi>`, which would resolve `me-*` in the name's own direction and push a Latin name off a right-to-left line's edge (`e2e/terminal-message-line.spec.ts`). Modern needs the same: as a third child of the `[3.5rem_minmax(0,1fr)]` grid they fell into the avatar gutter of the next row and stacked one per line. Writes are optimistic (`useReactions.ts`): `add_reaction` / `remove_reaction` patch the `["reactions", id]` cache in `onMutate`, roll back on error, and refetch on settle, so a pill appears the instant the emoji is picked; `useToggleReaction` decides add-vs-remove from the cache at click time, so a second quick click takes the reaction back rather than adding it twice. Returns `null` — no wrapper, no reserved height — until the message has a reaction: the previous permanent row with a hover-revealed `+` put a blank line under every message. So the pills must land with their row (#2115): the messages query reads the whole page's reactions in one `get_reactions_for_messages` and seeds each row's cache (a first open waits up to 150 ms for it), rows never refetch on mount, each pill's emoji sits in a fixed slot so a custom image arriving later never resizes it, and a pill row or custom image that still arrives after first paint fades in over 120 ms (`motion-late-fade` in `components/ui/motion.css`, decided by `hooks/useLateArrival.ts`; none under reduced motion). Mobile does the same with `LATE_FADE_IN` (`mobile/theme/motion.ts`). A pill that joins a row already showing pills pops in, a changed count rolls up and a tapped pill bumps (#2125, `useReactionMotion.ts`; mobile `lib/reactionMotion.ts`). Adding a reaction is `ReactionAddButton` in the hover bar. Restored in #931 after #874 deleted it as a dead path: the Rust commands survived and mobile still called them, so the feature was live with no desktop UI. A pill toggles — clicking one you are already in removes your reaction, keyed on `(message, user, emoji)` so it never touches anyone else's (`useToggleReaction`, shared with the bar). The emoji is run through `splitEmojiSegments` and a custom one renders via `CustomEmojiImage`, which is what lets a `<:name:hash>` reaction display as an image for a viewer who is not in the group that owns it (#848); reactions are stored as opaque strings, so a custom reaction simply *is* its wire token. **Who reacted (#1684):** hovering a pill names who reacted in its native tooltip ("Ann, Bo and You reacted with 👍", the first three named and the rest counted) and right-clicking it — or the context-menu key / Shift+F10 on a focused pill — opens `ReactionBreakdownPanel` anchored above the row (below when there is no room; outside click or Escape closes). Names come from ONE batched `get_user_profiles` read (`useUserProfiles`, a Tauri shim over the core command mobile's avatars already use), fired only once a pill is hovered/focused or the panel opens; it also seeds each `otherProfile` cache entry. The reactor ids were always on the wire (`get_reactions` → `user_ids`, oldest first, since the DS reads `message_reaction ORDER BY created_at`), so no core or DS change. Grouping is `utils/reactionBreakdown.ts`, which `mobile/lib/reactionBreakdown.ts` copies verbatim (pinned by `frontend/tests/reaction-breakdown.test.ts`). Mobile's counterpart is a long press on a pill (`mobile/components/chat/ReactionPills.tsx` → `ReactionBreakdownSheet.tsx`): a half-height `SheetOverlay` with the same tabs and rows, draggable up to expand and down to collapse or close by its tab strip; a short tap still toggles, the pill is the touch responder so the row's long press (message sheet) never fires, and the row offers "View reactions" as an accessibility action. The chat screen's roster names members with their display names on the first frame (#2085: the roster rows carry them); the sheet's one batched read covers only reactors the roster cannot name (a sender who has left, known by handle alone).
- **MessageUnfurls** — props: text, preview, ctx — `frontend/src/components/Message/MessageUnfurls.tsx`. What follows a message body wherever one is drawn (#2127: `MessageItem` and `PinnedPanel`; #2143: `ThreadMessageRow`): the sender's card (Modern look, `ctx.linkPreviews`), then `MediaLinkUnfurl` for the other media links. Mobile draws `MessageLinkPreview` directly in `MessageRow` (so the conversation and the thread screen) and the pins page.
- **NewMessagesButton** — props: count, skin, onClick — `frontend/src/components/Message/NewMessagesButton.tsx`. "N new messages" (#2125): rendered by `MessageList` when live arrivals land while the reader is scrolled up (`liveAppend.ts` decides, pinned by `frontend/tests/live-append.test.ts`); a zero-height sticky strip at the log's bottom, so it takes no room; a click goes to the newest, reaching the bottom by hand clears it. `e2e/message-motion.spec.ts`.
- **OriginReactions** — props: origin, className — `frontend/src/components/Message/OriginReactions.tsx`
- **ReactionAddButton** — props: messageId, iconSize, className, onOpenChange — `frontend/src/components/Message/ReactionAddButton.tsx`. The add-reaction trigger in the message hover bar, second from the left (reply, **react**, edit, more — the Discord order). A thin skin over `EmojiPickerButton`, so the panel is lazy-loaded, anchored, non-modal, and flipped to whichever side of the row has room (a row at the top of the log opens downward). `onOpenChange` lets `MessageActions` hold the bar visible while the panel is up, exactly as it does for its own menu; `data-nav-action="react"` puts it on the arrow-key path.
- **ReactionBreakdownPanel** — props: tabs, initialEmoji, resolving, onClose — `frontend/src/components/Message/ReactionBreakdownPanel.tsx`. Discord's "View reactions": a `tablist` of filled emoji tabs (All first when there are several, its count the total; the right-clicked emoji selected; ←/→ move between tabs, mirrored under RTL) over the people who used that emoji in reaction order — avatar, display name, `@handle` when it differs, a "You" chip for yourself, the emojis each person used on the All tab. A row opens `/user/$userId` (not for yourself or an unknown user). A user no profile read can name (left, deleted) is "Unknown user" with the default avatar, never a raw id; while the read is out an unnamed row shows "…". Not a modal: anchored `absolute` by `MessageReactions` like the emoji picker, no portal, no backdrop.
- **ReactionEmoji** — `frontend/src/components/Message/ReactionEmoji.tsx`. A reaction's face (Unicode, or a custom `<:name:hash>` token as `CustomEmojiImage`) plus `spokenEmoji`, which labels a custom one as `:name:` in tooltips and ARIA labels instead of the raw token.
- **ReceiptLine** — props: messageId, receipt, peerCount — `frontend/src/components/Message/ReceiptLine.tsx`. The DM status line (#2140), Modern skin only; Terminal shows no receipts (the query still runs). One line in words under the viewer's newest own message a peer has received: "Delivered", then "Read <time>" (`read_at`, the reader's own timestamp), or "Read by n of m" in a larger DM (`utils/receiptLine.ts`). `MessageList` hands a receipt only to the message `receiptTargetId` picks (`frontend/src/utils/receiptTarget.ts`; mobile's copy is `mobile/lib/receiptTarget.ts`, pinned identical by `frontend/tests/receipt-target.test.ts`); a window anchored on older history (`hasNewer`) shows none. Every own DM row holds one, shut; when it moves the old one folds as the new one opens on the same `--motion-base` timing, so the log height holds, and a state change cross-fades two stacked faces (`.motion-fold` and `.receipt-line-faces` in `ui/motion.css`, instant under reduced motion). Mobile differs on purpose: a read-up-to avatar on a rail (`mobile/components/chat/ReadRail.tsx`) in one-to-one DMs, the count tick (`ReceiptIndicator`) in larger ones. `e2e/receipts.spec.ts`.
- **ReplyPreview** — props: messageId, allMessages, onDismiss, onScrollToMessage — `frontend/src/components/Message/ReplyPreview.tsx`. Mobile's counterpart is `mobile/components/chat/ReplyBar.tsx` (#1270), where a reply starts from a swipe toward the start edge or a double tap on the row (`SwipeToReply.tsx`) as well as the message sheet's Reply.
- **ThreadReplyCount** — props: count, onOpen — `frontend/src/components/Message/ThreadReplyCount.tsx`
- **UndecryptableMessage** — props: message, skin — `frontend/src/components/Message/UndecryptableMessage.tsx`
- **UnsentMessageActions** — props: message — `frontend/src/components/Message/UnsentMessageActions.tsx`. "[Not sent]", one line on why (`unsentReason`: the outbox will resend a `failed` row; a `rejected` or never-stored one "couldn't be delivered", #1668), then Retry / Discard beside an own message the durable outbox has not delivered (#1335), rendered by both skins' `MessageItem` and by the thread panel's `ThreadMessageRow`; Retry is absent when the send failed before the core stored it (an upload). Mobile's counterpart is `mobile/components/chat/UnsentActions.tsx`.

### `components/Move` (7)

- **DiscordInviteJoin** — props: token, groupId, groupName, serverName, onJoined — `frontend/src/components/Move/DiscordInviteJoin.tsx`. A moved group's Discord invite (#1180): Connect Discord (`discord_claim_begin` with `inviteToken`) joins and claims at once; "Ask an admin" is the ordinary join request. Replaces the Join button in `JoinByInvite`.
- **DiscordWaitingActions** — props: url, onCheckAgain, checking, size, testIdPrefix — `frontend/src/components/Move/DiscordWaitingActions.tsx`. While a Discord page is open in the system browser (#2545): Check again and Copy link (`move.link.*`), in the waiting step's `FormActions` row. Used by Bring in history's linking step and every Connect Discord wait.
- **ImportedAuthorsSection** — props: groupId, isAdmin — `frontend/src/components/Move/ImportedAuthorsSection.tsx`. The member list's "From Discord, not claimed" and "assigned by an admin" sections (#1180), from `imported_authors`. An admin's Assign opens an inline panel in the row (a member `RadioList`), never a dialog; Unassign sends `userId: null`.
- **MoveJoinPrompt** — props: groupId, channelId — `frontend/src/components/Move/MoveJoinPrompt.tsx`. The strip above a moved group's channel (#1180): "Connect Discord to show your old messages as yours". Gone once the member holds a claim or assignment; "Not now" is remembered per account and group (`utils/movePrompt.ts`).
- **MoveProgress** — props: groupId, status — `frontend/src/components/Move/MoveProgress.tsx`. Bring in history's progress card (#1180), live from the realtime `discord_move_status` wake: channels, messages, files, people, ETA, invite pinned; Remind; Finish move (lock switch, on by default) and "Delete copied history" (the undo; nothing on Discord changes), both confirmed in the page.
- **MoveReview** — props: preview, pollisChannels, isPending, error, onSubmit, cancel — `frontend/src/components/Move/MoveReview.tsx`. The review step (#1180, #2545): a table, the Discord channel with its `Switch` on the left (private ones start off) and a `Select` for where it goes on the right (label kept for screen readers, `hideLabel`), categories as section rows; the count under "From <server>"; the retention warning; Start copying sends `utils/discordMove.ts`'s mapping.
- **MoveSourceList** — props: sources, status, onOpen — `frontend/src/components/Move/MoveSourceList.tsx`. Bring in history's sources (#1180, #2545) as `NavRow`s, from `move_sources`: Discord in its own `SettingsSection` (runs in the page), then Slack/Telegram/Matrix under "Or from an export on this device" (open `ImportPage` with `?source=&group=`).

### `components/Preferences` (5)

- **HexColorField** — props: color, hexInput, onHexInputChange, onColor, title, outlined — `frontend/src/components/Preferences/HexColorField.tsx`. Swatch + hex box of the accent and background rows in `PreferencesPage` (#1731).
- **LanguageSection** — `frontend/src/components/Preferences/LanguageSection.tsx`. Preferences' Language heading and one `NavRow` (`pref-language-row`) naming the current language by its endonym; opens `LanguagePage` (#1944).
- **LinkPreviewsSection** — props: overlayMode — `frontend/src/components/Preferences/LinkPreviewsSection.tsx`. "Generate link previews" (#1987), per device; shown off and disabled with a note under `strict` network privacy.
- **RelayServingSection** — props: config, status, applyError, onChange — `frontend/src/components/Preferences/RelayServingSection.tsx`
- **SkinPicker** — props: value, onChange — `frontend/src/components/Preferences/SkinPicker.tsx`. The Terminal / Modern `RadioList`, shared by Preferences and the first-run step; row test ids carry the skin (`pref-skin-modern`, `pref-skin-terminal`), Modern first.

### `components/Profile` (1)

- **GroupAliasesSection** — props: mainName, mainAvatarKey — `frontend/src/components/Profile/GroupAliasesSection.tsx`

### `components/Roles` (2)

- **MemberRolesSection** — props: groupId, userId, name, isAdmin, isSelf — `frontend/src/components/Roles/MemberRolesSection.tsx`
- **RoleMentionChoice** — props: value, onChange, disabled, testId, showLabel — `frontend/src/components/Roles/RoleMentionChoice.tsx`. Who may mention a role (#294), the labelled `RadioList` of New channel: Anyone in the group / Only admins.

### `components/Saved` (1)

- **SavedMessageRow** — props: item, conversationLabel, senderLabel — `frontend/src/components/Saved/SavedMessageRow.tsx`

### `components/Search` (2)

- **ResultThumbnails** — `frontend/src/components/Search/ResultThumbnails.tsx`
- **SearchView** — props: onOpenResult, onOpenRetentionSettings, initialQuery — `frontend/src/components/Search/SearchView.tsx`

### `components/Security` (5)

- **AccountKeyAuditLine** — props: status, detail, testId — `frontend/src/components/Security/AccountKeyAuditLine.tsx`. The account-key audit as ONE line in every state (#2114): `accountKeyDisplayStatus` (`accountKeyAuditStatus.ts`, byte-copied to `mobile/lib/`) maps the query to `checking` (display-only, never in the wire `AuditStatus`) while it runs, `unavailable` on failure, else the verdict; an `alarm` reason follows the label on the same line, truncated, in full on hover. Rendered for every peer on the profile and always on Security, so nothing below moves when the audit lands (`e2e/account-key-audit.spec.ts`). Mobile twin: `mobile/components/AccountKeyAuditLine.tsx` on `app/user/[id].tsx`.
- **BuildVerifyLine** — props: status, detail, testId — `frontend/src/components/Security/BuildVerifyLine.tsx`
- **ExportArchiveButton** — `frontend/src/components/Security/ExportArchiveButton.tsx`
- **SecurityEventRow** — `frontend/src/components/Security/SecurityEventRow.tsx`. One read-only audit row (heading, detail, time read as UTC); copy per kind from `describeSecurityEvent` in `securityEvents.ts`, which also holds the quick-filter table. Mobile twin: `mobile/components/self/SecurityEventRow.tsx`, whose relative time never shrinks or wraps (#1548: "just now" lost "now").
- **SecurityStatusLine** — props: testId, status, icon, label, color, reason, singleLine, children — `frontend/src/components/Security/SecurityStatusLine.tsx`. Icon + label + reason layout shared by `AccountKeyAuditLine` and `BuildVerifyLine` (#1731).

### `components/ui` (62)

- **AudioPlayer** — props: src, title, className, autoPlay, loop, preload — `frontend/src/components/ui/AudioPlayer.tsx`
- **Avatar** — props: avatarKey, size, alt, testId, variant, presence, letter, imageUrl — `frontend/src/components/ui/Avatar.tsx`
- **BackMenu** — props: items, onBack — `frontend/src/components/ui/BackMenu.tsx`. `TerminalMenu` ending in "Go back" (Esc too); `DMs`, `Groups`, `Group` (#1731).
- **BotBadge** — props: groupName — `frontend/src/components/ui/BotBadge.tsx`. The Bot badge (#1182): a quiet `surface-high` tag in `text-dim` (Terminal `[bot]`) beside a bot's name in the member list and right panel, on its messages, after an `@mention` of it and in the mention picker; tooltip "Managed by the admins of <group>". Driven by `isBotUser` (`utils/bots.ts`). Mobile twin: lane E.
- **Button** — props: children, onClick, disabled, isLoading, loadingText, className, variant, size, type, onKeyDown, onPointerEnter, onFocus, autoFocus, title, activateOn — `frontend/src/components/ui/Button.tsx`. Mobile's `Button` (`mobile/components/ui.tsx`) takes `loading`: disabled, spinner in place of its icons (`<testID>-busy`), announced busy. Slow submits pair it with `mobile/hooks/useSubmitLock.ts`, which claims the action synchronously so a double tap cannot submit twice (pinned by `mobile/tests/busy-feedback.test.ts`).
- **Card** — props: children, className, style, padding — `frontend/src/components/ui/Card.tsx`
- **ChatInput** — props: onSend, placeholder, disabled, autoFocus, className, maxAttachments, onValueChange, draftKey, canNotifyAll, onHistoryUp, linkPreviews — `frontend/src/components/ui/ChatInput.tsx`
- **CheckList** — props: options, selected, onToggle, disabled, optionTestId — `frontend/src/components/ui/CheckList.tsx`
- **Chip** — props: children, onClick, selected, disabled, title, machine, style — `frontend/src/components/ui/Chip.tsx`
- **ChoiceRow** — props: kind, label, detail, selected, disabled, lang, value, tabIndex, onClick, onKeyDown — `frontend/src/components/ui/ChoiceRow.tsx`
- **CodeSnippet** — props: value, labels, ariaLabels, copyTestId, singleLine — `frontend/src/components/ui/CodeSnippet.tsx`. A read-only value (shell command, link) with a copy `Button` beside it; the value wraps instead of scrolling. Copies through the clipboard bridge with the idle/copied/failed `data-copy-state` (#898). Used by the Software Update page's managed-install command and the created invite-link card.
- **CommandSuggestList** — props: commands, activeIndex, query, onSelect, onHover — `frontend/src/components/ui/CommandSuggestList.tsx`. The `/command` list (#2018) on the `SuggestList` shell: name, argument hint, description, and the App's name with the Bot badge when two Apps share the name.
- **ComposerBarHeader** — props: heading, onCancel, cancelLabel, cancelTestId, focusCancel — `frontend/src/components/ui/ComposerBarHeader.tsx`. The heading row (and optional cancel `X`) of every bar that replaces the chat input: `EditMessageBar`, `ConfirmBar`, the DM-request bar.
- **ComposerLinkPreview** — props: state, onRemove — `frontend/src/components/ui/ComposerLinkPreview.tsx`. The draft's preview above `ChatInput` and inside `EditMessageBar` (#1987): loading on the same frame as a paste, then the card with ×. Mobile: `mobile/components/chat/ComposerLinkPreview.tsx`.
- **ConfirmBar** — props: testId, heading, body, cancelLabel, cancelTestId, onCancel, confirmLabel, confirmTestId, onConfirm, isPending, pendingLabel — `frontend/src/components/ui/ConfirmBar.tsx`. The one confirmation inside a conversation (#1968): replaces the chat input with the consequence and a `danger` action that holds focus (Enter confirms; Escape, handled by the caller, or the `X` cancels). Delete message / channel in `MainContent`, delete in the Vault.
- **ConfirmBlock** — props: question, consequence, children, error, errorTestId, confirmLabel, onConfirm, isPending, pendingLabel, confirmDisabled, confirmTestId, cancel, testId — `frontend/src/components/ui/ConfirmBlock.tsx`. The one confirmation in a page column (#1968): the question naming its object, the consequence, an optional field (a typed name), the error, then the page's only `danger` button and a ghost Cancel, which is the default focus unless a field takes it. Used by `ConfirmPage`, Conversation settings, and the Security page's in-place revokes.
- **CopyButton** — props: value, labels, ariaLabels, variant, size, className — `frontend/src/components/ui/CopyButton.tsx`. Copy a value through the clipboard bridge with the idle/copied/failed `data-copy-state` (#898); `CodeSnippet` and `DiscordWaitingActions` use it.
- **DotMatrix** — props: algorithm, dotSize, spacing, speed, className, style — `frontend/src/components/ui/DotMatrix.tsx`
- **EditMessageBar** — props: heading, cancelLabel, hint, value, onChange, onSave, onCancel, isSaving, testId, inputTestId, cancelTestId, preview — `frontend/src/components/ui/EditMessageBar.tsx`. The bar that replaces the composer while a message is being edited: heading row with a cancel `X`, a textarea that inverts to accent-on-focus like the composer (`is-focused`), and the Enter/Shift+Enter/Esc hint. The channel/DM log (`MainContent`) and the Vault both render it — they used to carry two divergent inline copies (the Vault's had a Save button and no focus inversion). Enter saves; Escape is the caller's, handled at page level in capture phase. Mounting focuses with the caret at the end, so callers `key` it by the edited message id.
- **EmojiSuggestList** — props: entries, activeIndex, query, onSelect, onHover — `frontend/src/components/ui/EmojiSuggestList.tsx`
- **EmptyState** — props: children, testId, messageTestId, tone, background, actions, fadeIn — `frontend/src/components/ui/EmptyState.tsx`. The one "nothing here" treatment for every empty list (#874, #1969): one centred sentence in `text-muted`, and the action that fills the space under it when there is one (Join on an empty voice room; the reasons under search's no-results). Not a loading or error state. `NavigableList`/`NavigableGrid` render it for their `emptyLabel`, so every list page gets it, and `PageShell`'s body is a flex column so a page's `flex-1` list (and the sentence) fills and centres in the pane. Sets `data-empty-state` (`e2e/empty-states.spec.ts`). Mobile twin: `EmptyState` in `mobile/components/ui.tsx` (one sentence, an optional `icon` only where the list is the whole screen, an `action`); the copy key is the same wherever the screens match (`dms:blocked.empty`, `nav:pins.empty`, `nav:thread.empty`, `settings:security.eventsEmpty`, `emoji:manage.empty`, `settings:historyTransfer.noSources`, …). Maestro: `flows/empty-states.yaml`.
- **Fold** — props: open, children, testId — `frontend/src/components/ui/Fold.tsx`. A list that folds open and shut (#2125; the sidebar's channels under a group): closed is unmounted, as before; while shutting the rows stay, inert, for `MOTION.baseMs` on a timer. Nothing moves on first paint or under reduced motion. `e2e/message-motion.spec.ts`.
- **FormActions** — props: children, cancel — `frontend/src/components/ui/FormActions.tsx`. The one actions row (#1968): left-aligned, natural-width buttons, the action first, an optional ghost Cancel (`cancel` prop) last.
- **FormLead** — props: title, children, testId, titleTestId — `frontend/src/components/ui/FormLead.tsx`. A form step's heading (`<h2>`, `text-title`) and its sentence (#1968); never a second page title. Join a group, Change PIN, Report, Copy history, Link device.
- **IconButton** — props: size, activateOn, destructive — `frontend/src/components/ui/IconButton.tsx`
- **IconSpinner** — `frontend/src/components/ui/IconSpinner.tsx`
- **InlineAudioPlayer** — props: src, title, className, autoPlay, onClick, activateOn — `frontend/src/components/ui/InlineAudioPlayer.tsx`
- **InlineInput** — props: value, onChange, onSubmit, onCancel, ariaLabel, placeholder, disabled, maxLength — `frontend/src/components/ui/InlineInput.tsx`. A one-line field edited in place in a list row (a category name, #2031): no label, no border, the raised fill; focused and selected on mount, Enter submits, Escape cancels. A form's field is `TextInput`.
- **InputOtp** — props: length, value, onChange, disabled, autoFocus, mask — `frontend/src/components/ui/InputOtp.tsx`
- **Kbd** — props: children — `frontend/src/components/ui/Kbd.tsx`
- **LinkButton** — props: children, onClick, tone, size, color, disabled — `frontend/src/components/ui/LinkButton.tsx`
- **LinkifiedText** — props: text — `frontend/src/components/ui/LinkifiedText.tsx`. URL detection and `ensureProtocol` live in `frontend/src/utils/links.ts`, shared with `MediaLinkUnfurl`; the `/g` regex is reset inside the single shared scanner, which is what makes it safe to share (#874). `href`, `title` and the click all go through `parseLink`; the rules are under "Message links" above (#1682). Mobile's counterpart is `mobile/components/chat/MessageLink.tsx`.
- **LoadingSpinner** — props: size, className, tone — `frontend/src/components/ui/LoaderSpinner.tsx`
- **MentionSuggestList** — props: candidates, activeIndex, query, onSelect, onHover — `frontend/src/components/ui/MentionSuggestList.tsx`
- **NameTag** — props: label, terminalLabel, title — `frontend/src/components/ui/NameTag.tsx`. The quiet tag beside a name (`surface-high` fill, `text-dim`, chip radius; Terminal a bracketed word): the Bot badge's shell and a forwarded message's source tag (#1180).
- **NavigableGrid** — props: items, getKey, renderCell, onActivate, minCellWidth, maxCellWidth, aspect, gap, autoFocus, emptyLabel, testId — `frontend/src/components/ui/NavigableGrid.tsx`
- **NavigableList** — props: items, getKey, renderRow, controls, trailing, onEnterRow, onClickRow, activateRowOn, isLoading, loadingLabel, emptyLabel, rowTestId, testId, autoFocus, cursorOnlyWhenFocused — `frontend/src/components/ui/NavigableList.tsx`
- **NavRow** — props: children, onClick, lang, textId — `frontend/src/components/ui/NavRow.tsx`. A filled, unbordered row with a trailing chevron (mirrored under RTL) that opens another page; acts on press (#1529). Styled as an unselected `RadioList` row so a setting's row and its page's list read as one family.
- **PageColumn** — props: children, as, spacing, paneTestId, onSubmit, className — `frontend/src/components/ui/PageColumn.tsx`. The one page column (#1968): a scrolling pane with a top-aligned column at most 420px (`max-w-md`), centred, no card. `as="form"` when the column is the form; `spacing` `fields` (gap-5) or `sections` (gap-8). Every form, settings and confirmation page.
- **PanelCloseRow** — props: label, shortcut, ariaLabel, onClick, activateOn — `frontend/src/components/ui/PanelCloseRow.tsx`
- **PeerShield** — props: state, testIdPrefix, id, size, iconClassName — `frontend/src/components/ui/PeerShield.tsx`. The peer's shield in the DM lists and member lists (#2481): `text-warning` alert while their key changed, `text-accent` check while verified. Mobile twin: `mobile/components/PeerShield.tsx`. Rules: `safety.md` → "Verification UX".
- **PillButton** — props: accent, onClick, title, square, children — `frontend/src/components/ui/PillButton.tsx`
- **PollisLogo** — props: size, color — `frontend/src/components/ui/PollisLogo.tsx`
- **PresenceAvatar** — props: userId, avatarKey, size, alt, testId, variant — `frontend/src/components/ui/PresenceAvatar.tsx`
- **PresenceDot** — props: userId, testId — `frontend/src/components/ui/PresenceDot.tsx`. Bare online/offline dot for rows with no avatar to anchor it (terminal sidebar DMs, right-panel members).
- **PressButton** — props: activateOn — `frontend/src/components/ui/PressButton.tsx`. An unstyled `<button>` that acts on a plain mouse pointer-down and keeps `onClick` for the keyboard and assistive tech (#1529; see [Act on press](#act-on-press-where-an-accidental-press-is-free-to-undo-1529)). Only for chrome whose accidental press is free to undo.
- **ProgressBar** — props: percent — `frontend/src/components/ui/ProgressBar.tsx`. The thin determinate bar (accent over a hairline track) shared by the import history, history transfer and the Discord move.
- **RadioList** — props: options, value, onChange, optionTestId — `frontend/src/components/ui/RadioList.tsx`
- **RangeSlider** — props: label, value, onChange, min, max, step, disabled, className, id, sublabel, description — `frontend/src/components/ui/RangeSlider.tsx`
- **RichTextInput** — props: value, onChange, onSelectionChange, onKeyDown, onPaste, onFocus, onBlur, placeholder, disabled, autoFocus, className, style, ariaLabel, testId, ghost, ghostTestId, ghostClassName — `frontend/src/components/ui/RichTextInput.tsx`
- **SasCodeInput** — props: label, description, value, onChange, disabled, autoFocus — `frontend/src/components/ui/SasCodeInput.tsx`. The typed-code field (#1096 rule: typed, never pre-filled; `normalizeSasInput`), shared by `EnrollmentApprovalPrompt` and bot pairing (#1182).
- **ScrambleText** — props: text, placeholderLength, typeSpeed, scrambleInterval, className — `frontend/src/components/ui/ScrambleText.tsx`
- **SectionHeader** — props: children, bordered — `frontend/src/components/ui/SectionHeader.tsx`. A panel section's title (#1964): Terminal's sticky sidebar-style bar in spaced capitals, Modern a sentence-case `text-muted` label. Members, Pinned.
- **Select** — props: value, onChange, options, label, hideLabel, disabled — `frontend/src/components/ui/Select.tsx`. A pick-one dropdown with its `<label>` (#1964), drawn like `TextInput`: the UI face, `border-line-strong`, `rounded-control`, the shared focus ring (`ui/focusRing.ts`).
- **SettingsSection** — props: title, description, children, testId, titleTestId — `frontend/src/components/ui/SettingsSection.tsx`
- **SuggestList** — props: items, activeIndex, query, testId, label, matchingKey, itemKey, optionTestId, renderItem, onSelect, onHover — `frontend/src/components/ui/SuggestList.tsx`. Generic composer autocomplete shell behind `EmojiSuggestList` and `MentionSuggestList` (#1731).
- **Switch** — props: label, checked, onChange, disabled, className, id, description — `frontend/src/components/ui/Switch.tsx`
- **TerminalMenu** — props: items, onEsc, className, autoFocus — `frontend/src/components/ui/TerminalMenu.tsx`
- **TextArea** — props: label, value, onChange, placeholder, description, error, disabled, rows, className, id, onKeyDown — `frontend/src/components/ui/TextArea.tsx`
- **TextInput** — props: label, ariaLabel, value, onChange, placeholder, description, error, disabled, type, className, id, required, autoFocus, autoComplete — `frontend/src/components/ui/TextInput.tsx`
- **ThemedQr** — props: value, size, title — `frontend/src/components/ui/ThemedQr.tsx`
- **WindowLayer** — props: children — `frontend/src/components/ui/WindowLayer.tsx`

### `components/Voice` (16)

- **CameraPicker** — `frontend/src/components/Voice/CameraPicker.tsx`
- **ChannelCallBar** — `frontend/src/components/Voice/ChannelCallBar.tsx`
- **MicLevelMeter** — props: subscribe, label, testId — `frontend/src/components/Voice/MicLevelMeter.tsx`
- **RemoteUserVolumeSlider** — props: identity, participantName — `frontend/src/components/Voice/RemoteUserVolumeSlider.tsx`
- **RemoteVideoTile** — `frontend/src/components/Voice/RemoteVideoTile.tsx`
- **ResolutionSelect** — props: track, value, onChange, showHint — `frontend/src/components/Voice/ResolutionSelect.tsx`
- **ScreenSharePicker** — `frontend/src/components/Voice/ScreenSharePicker.tsx`
- **ScreenShareViewer** — props: tile, onClose — `frontend/src/components/Voice/ScreenShareViewer.tsx`
- **SidebarVoiceControls** — `frontend/src/components/Voice/SidebarVoiceControls.tsx`. Mic (four-state) + deafen for Modern's sidebar voice strip; shares `micIndicatorOf` and `voiceControlLabels` with `VoiceBar` / `VoiceStage`.
- **SignalBars** — props: quality, testId, className — `frontend/src/components/Voice/SignalBars.tsx`
- **SourceCard** — props: disabled, onPick, testId, title, subtitle, thumbnail, icon — `frontend/src/components/Voice/SourceCard.tsx`
- **SpeakingAnnouncer** — `frontend/src/components/Voice/SpeakingAnnouncer.tsx`
- **StartChannelCallButton** — `frontend/src/components/Voice/StartChannelCallButton.tsx`
- **VoiceBar** — props: channelId, channelName — `frontend/src/components/Voice/VoiceBar.tsx`
- **VoiceChannelMembers** — props: channelId, groupId, enabled — `frontend/src/components/Voice/VoiceChannelMembers.tsx`
- **VoiceInputModeSelect** — props: value, onChange — `frontend/src/components/Voice/VoiceInputModeSelect.tsx`

### `components/Voice/stage` (3)

- **ResolutionPanel** — props: shareActive, cameraActive — `frontend/src/components/Voice/stage/ResolutionPanel.tsx`
- **StageTile** — `frontend/src/components/Voice/stage/StageTile.tsx`
- **VoiceStage** — props: channelName, isInCall, onJoin, onLeave, onBack, onOpenSettings, observerParticipants, headerActions, footer, callMode — `frontend/src/components/Voice/stage/VoiceStage.tsx`

### `pages` (77)

- **AddBotHostPage** — `frontend/src/pages/AddBotHostPage.tsx`
- **AddBotPage** — `frontend/src/pages/AddBotPage.tsx`
- **AddRoleMembersPage** — `frontend/src/pages/AddRoleMembersPage.tsx`
- **AddSecretChannelMembersPage** — `frontend/src/pages/AddSecretChannelMembersPage.tsx`
- **AllJoinRequestsPage** — `frontend/src/pages/AllJoinRequestsPage.tsx`
- **ArcadePage** — `frontend/src/pages/ArcadePage.tsx`
- **BlockedPage** — `frontend/src/pages/BlockedPage.tsx`
- **BotPage** — `frontend/src/pages/BotPage.tsx`
- **BotsPage** — `frontend/src/pages/BotsPage.tsx`
- **BringInHistoryPage** — `frontend/src/pages/BringInHistoryPage.tsx`. Group settings → Bring in history (`/groups/$groupId/history`, #1180): a state machine over `discord_move_status` (sources → intro → linking, with Discord's page in the system browser → review → progress → finished). The relay page's `pollis://discord-move` link is caught app-wide by `useDiscordMoveReturns` in `AppShell`.
- **CallPage** — `frontend/src/pages/Call.tsx`
- **ChangePinPage** — `frontend/src/pages/ChangePinPage.tsx`
- **ChannelPage** — `frontend/src/pages/Channel.tsx`
- **ConnectedAccountsPage** — `frontend/src/pages/ConnectedAccountsPage.tsx`. Connected accounts (`/connected-accounts`, #1180): each group that moved from Discord, with Connect Discord to claim the member's messages there.
- **CopyHistoryPage** — `frontend/src/pages/CopyHistoryPage.tsx`
- **CreateChannel** — props: onSuccess — `frontend/src/pages/CreateChannel.tsx`
- **CreateChannelPage** — `frontend/src/pages/CreateChannelPage.tsx`
- **CreateGroup** — props: onSuccess — `frontend/src/pages/CreateGroup.tsx`
- **CreateGroupPage** — `frontend/src/pages/CreateGroupPage.tsx`
- **DeleteBotPage** — `frontend/src/pages/DeleteBotPage.tsx`
- **DiagnosticsPage** — `frontend/src/pages/DiagnosticsPage.tsx`
- **DiscordClaimsPage** — `frontend/src/pages/DiscordClaimsPage.tsx`
- **DMPage** — `frontend/src/pages/DM.tsx`
- **DMSettingsPage** — `frontend/src/pages/DMSettings.tsx`
- **DMsPage** — `frontend/src/pages/DMs.tsx`
- **GroupAliasPage** — `frontend/src/pages/GroupAliasPage.tsx`
- **GroupEmoji** — props: groupId — `frontend/src/pages/GroupEmoji.tsx`. Add/list/remove a group's custom emoji. Adding is image-first: an `EmojiDropZone` takes the file, the shortcode is auto-filled from the filename sanitised to `[a-z0-9_]`, and a field the user has already typed in is never clobbered — either order works. Preview is a blob URL of the source file (gifs animate), shown both at 4rem and at the 1.375rem it renders at inline; the size shown before upload is the SOURCE size, since the 48 KB re-encode runs in Rust during `upload_group_emoji`. Empty/invalid/duplicate shortcodes and unsupported files are validated inline and disable the add button.
- **GroupEmojiPage** — `frontend/src/pages/GroupEmojiPage.tsx`
- **GroupPage** — `frontend/src/pages/Group.tsx`
- **GroupsPage** — `frontend/src/pages/Groups.tsx`
- **HiddenSecretChannelsPage** — `frontend/src/pages/HiddenSecretChannelsPage.tsx`
- **HistoryTransferApprovalPage** — `frontend/src/pages/HistoryTransferApprovalPage.tsx`
- **ImportPage** — `frontend/src/pages/ImportPage.tsx`
- **IncomingCallPage** — `frontend/src/pages/IncomingCallPage.tsx`
- **InviteLinkLandingPage** — `frontend/src/pages/InviteLinkLandingPage.tsx`
- **InviteMember** — props: groupId, groupName — `frontend/src/pages/InviteMember.tsx`
- **InviteMemberPage** — `frontend/src/pages/InviteMemberPage.tsx`
- **InvitesPage** — `frontend/src/pages/InvitesPage.tsx`
- **JoinByInvite** — props: initialToken — `frontend/src/pages/JoinByInvite.tsx`
- **JoinByInvitePage** — `frontend/src/pages/JoinByInvitePage.tsx`
- **JoinRequests** — props: groupId, groupName — `frontend/src/pages/JoinRequests.tsx`
- **JoinRequestsPage** — `frontend/src/pages/JoinRequestsPage.tsx`
- **KeyboardShortcutsPage** — `frontend/src/pages/KeyboardShortcutsPage.tsx`
- **KickMemberPage** — `frontend/src/pages/KickMemberPage.tsx`
- **LanguagePage** — `frontend/src/pages/LanguagePage.tsx`. `/preferences/language` (#1944): the language `RadioList` (`pref-language-<code>`) and the device-only note; a pick applies at once.
- **LeaveGroupPage** — `frontend/src/pages/LeaveGroup.tsx`
- **LinkDevicePage** — `frontend/src/pages/LinkDevicePage.tsx`
- **Members** — props: groupId, groupName, isAdmin — `frontend/src/pages/Members.tsx`
- **MembersPage** — `frontend/src/pages/MembersPage.tsx`
- **NewRolePage** — `frontend/src/pages/NewRolePage.tsx`
- **OpenSourceLicensePage** — `frontend/src/pages/OpenSourceLicensePage.tsx`
- **OpenSourcePage** — `frontend/src/pages/OpenSourcePage.tsx`
- **PreferencesPage** — `frontend/src/pages/PreferencesPage.tsx`
- **RenameChannelPage** — `frontend/src/pages/RenameChannelPage.tsx`
- **RenameEntity** — props: kind — `frontend/src/pages/RenameEntity.tsx`. One form for both routes; `RenameGroup`/`RenameChannel` were eleven normalised lines apart and are gone (#874). A viewer who is not the group's admin (the page left open across a demotion — every entry point is admin-only) gets a read-only view instead of the form: name as text, the description as text only when there is one, no Save (#1281). The rule is `identityFieldMode` in `frontend/src/utils/identityFields.ts`, mirrored by `mobile/lib/identityFields.ts`, which mobile's `group/settings` uses the same way (`ReadOnlyField` for a non-admin, nothing for an empty description).
- **RenameGroupPage** — `frontend/src/pages/RenameGroupPage.tsx`
- **ReportPage** — `frontend/src/pages/ReportPage.tsx`
- **RequestsPage** — `frontend/src/pages/RequestsPage.tsx`
- **ResetAliasPage** — `frontend/src/pages/ResetAliasPage.tsx`
- **RolePage** — `frontend/src/pages/RolePage.tsx`
- **RolesPage** — `frontend/src/pages/RolesPage.tsx`
- **RootPage** — `frontend/src/pages/Root.tsx`
- **SavedPage** — `frontend/src/pages/SavedPage.tsx`
- **SearchGroupPage** — `frontend/src/pages/SearchGroupPage.tsx`
- **SearchPage** — `frontend/src/pages/Search.tsx`
- **SecretChannelMembersPage** — `frontend/src/pages/SecretChannelMembersPage.tsx`
- **SecurityEventsPage** — `frontend/src/pages/SecurityEventsPage.tsx`, route `/security/events` (#1548). The whole security-event log: keyset pages via `useSecurityEventPages` (`hooks/queries/useSecurityEvents.ts`), the next one fetched when the sentinel under the list nears the viewport (or its "Load older events" button), and All / Devices / Identity & keys / Account filter buttons (`aria-pressed`); while a new filter's first page is in flight the old rows stay, dimmed, `data-stale="true"`. Rows are `components/Security/SecurityEventRow`. Mobile twin: `mobile/app/self/security-events.tsx` (a `FlatList` with `onEndReached`, `Chip` filters).
- **SecurityPage** — `frontend/src/pages/SecurityPage.tsx`. Shows only the newest three security events (`useSecurityEventsPreview`, asks the DS for three) and a "View all" button to **SecurityEventsPage** (#1548); mobile's `self/security` does the same with a `row-security-events-all` row. Also carries the **Terminal** switch: the in-app terminal pane spawns the user's login shell, so it ships OFF and this is where it is turned on. The switch only writes the preference — the authority is Rust's device-local `device-settings.json` (`pollis-core/src/commands/terminal_gate.rs`), which `terminal_open` reads on every call, so a renderer that never touched this page still cannot start a shell. Absent or unparseable file reads as off. Desktop only — mobile has no terminal pane.
- **SettingsHubPage** — `frontend/src/pages/SettingsHub.tsx`
- **SettingsPage** — `frontend/src/pages/SettingsPage.tsx`
- **StartDM** — props: onSuccess — `frontend/src/pages/StartDM.tsx`
- **StartDMPage** — `frontend/src/pages/StartDMPage.tsx`
- **UpdatePage** — `frontend/src/pages/UpdatePage.tsx`. Under the status block, a "What's new in <version>" section with the newest release's notes (`useLatestReleaseNotes` → `get_latest_release_notes`, see commands.md → release_notes); absent when there are none.
- **UserProfilePage** — `frontend/src/pages/UserProfile.tsx`
- **VaultPage** — `frontend/src/pages/Vault.tsx`
- **VoiceChannelPage** — `frontend/src/pages/VoiceChannel.tsx`
- **VoiceSettingsPage** — `frontend/src/pages/VoiceSettingsPage.tsx`
<!-- END GENERATED: component inventory -->

---

_Back to [index.md](./index.md)_

## Linux window corners

On Linux the window has an alpha channel but its webview must never be transparent, not even briefly: with compositing off (our default, `main.rs`), WebKitGTK 2.54 drops everything outside the damaged area of a webview that has ever had a transparent background, so the window vanishes except for what was last hovered or animating. Tauri's `transparent` covers both, so `tauri.linux.conf.json` keeps it off and creates the window hidden; `src-tauri/src/linux_corners.rs` then gives the GTK window an alpha visual, clears its four corners after each draw at the radius `#root` has in `index.css` (change both together), and shows it. Coverage: `e2e/window-repaint-linux.js`, and a unit test in the module.
