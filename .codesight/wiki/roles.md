# Group roles (#294)

A role is a named set of a group's members, such as `@moderators` or `@raid-team`. Slack and
Discord call these roles, and so does Pollis. Every group has one built-in role, **Admin**, and
any number of its own, made by its admins.

## The Admin role

- Its members are the group's admins. It is stored as admin always was, `group_member.role =
  'admin'`, so nothing about how admin is checked or enforced changed: the role is that column,
  read as a role (`pollis_api::roles::ADMIN_ROLE_ID`, the id `admin`, never a row of the role
  tables).
- It is listed first in every group's Roles, with the same role page as any other role, minus the
  name field and Delete, plus one line: admins manage the group.
- Only admins add or remove people. Adding someone is the Members page's set-member-role write
  (`set_member_role`), so the Members page's admin toggle and the Admin role are one thing and
  always agree. A bot is never an admin (that write refuses it). As on the Members page, the role
  page offers no Remove on yourself (mobile also not on the group's owner).
- **A group always has an admin (#2580).** Demoting the only one is refused under every write by
  `000079_keep_an_admin`'s trigger (`group_member_keeps_an_admin`, BEFORE UPDATE OF role), so two
  admins demoting each other, even at once, leave one. The DS answers it as a 400 `last_admin`
  (`pollis_api::groups::LAST_ADMIN`), the core as `UserError::LastAdmin`, and the apps say "A group
  needs at least one admin. Make someone else an admin first." wherever the write starts (the
  Members page's toggle, the Admin role's Remove, a profile's roles). Leaving, removal and group
  deletion delete the row and are not affected (account deletion hands the group on first).
  Tests: `pollis-delivery/tests/group_roles.rs` (`a_group_always_keeps_an_admin`),
  `src-tauri/tests/flows/group_roles.rs`.
- `@admin` mentions work as any role's. Who may mention it is the one setting it has,
  `groups.admin_role_mentionable` (migration `000077_admin_role`), default **only admins**, and an
  admin changes it like any role's.
- A move from Discord makes admins of claimers who own the server or hold Administrator or Manage
  Server there (`docs/discord-move.md`), so they land in the Admin role. Holding a Discord role
  named "Admin" makes nobody an admin: that role comes across as its own role, `admin-discord`.

## The group's own roles

They do exactly three things, and grant no permission:

1. **Mentions.** `@name` in a channel mentions, and notifies, every member of the role who can see
   that channel.
2. **Secret channels that follow a role (#2581).** An admin in a secret channel can give it to
   roles, the Admin role included (New channel, or the channel's Members page → Add people or
   roles; a role is taken off on the Members page). Everyone holding one is a member, whoever is
   given it later joins, and whoever loses every one of them leaves, unless they were added
   directly. Discord's role-based channel access. The member list says who is there through a
   role ("through @mods"); someone a role keeps in a channel cannot leave it (only losing the role
   takes them out). Details below.
3. **Nothing else.** No permission follows from a role. Reading a secret channel needs
   membership, which a role gives only through the rows above. A move from Discord makes roles
   from the server's roles, but Discord's permissions are not mapped onto anything
   (`docs/discord-move.md` → "Discord roles come across as roles").

## Secret channels given to roles (#2581)

- **Where.** `secret_channel_role(channel_id, role_id)` (migration `000078`); `role_id` is `admin`
  or a role of the channel's group. The roster stays `secret_channel_member`: the migration's
  triggers add a `direct = 0` row for every holder and delete it when they hold none of the
  channel's roles, on every write path (`database.md` → `secret_channel_role`). So every gate,
  retention floor and MLS reconcile reads one roster, and an app that predates this sees a
  role-synced channel's members as ordinary members.
- **Who sets them.** An admin of the group who is in the channel (`POST /v1/channels/secret/roles`,
  `set_secret_channel_roles`; or `role_ids` on create). An admin outside it may not: giving it to a
  role they hold would let themselves in. Any admin can still change who holds a role, which is
  the point of the feature; the picker's line says so ("anyone given that role later joins it").
- **Joining (MLS).** The channel's keys never reach the DS. A joiner's own device external-joins,
  as a Discord claimer's does (#2555): the DS wakes the group's room (`membership_changed` with
  `group_id`) after any role write that moved someone, and the device joins every listed secret
  channel it holds no group for (desktop in the core's realtime loop; mobile through
  `join_new_secret_channels`). The membership-version bump also makes the next sender add any
  device still missing before it seals, which is how an app before #2581 gets in; and the launch
  sweep catches up every listed conversation. A joiner reads from the join (loss 1).
- **Leaving (MLS).** A removal needs a commit from a device in the channel. The DS sends the
  channel's room the `leave` wake (`kind: "leave"`) after a role write that took someone out, so
  any member device online, an app before #2581 included (the handler is the leave's), stages the
  removal at once; the bumped membership version makes every sender commit it before its next
  seal regardless; and the launch / foreground backstop removes a stale leaf. If no member device
  is online, the removal lands on the first one to come online or send. Mobile, whose realtime
  does not stage removals, relies on the seal-time and foreground backstops, as for a leave.
- **Emptied.** A role change that leaves a channel with nobody deletes it, history and all, as the
  last member's leave does.
- **From Discord.** A move does not give the secret channels it makes to roles at configure: on
  Discord, who may view a private channel is not a function of roles alone (member overwrites,
  denies, Administrator), so syncing to the roles that have an allow overwrite would admit people
  Discord kept out. Claimers join the channels their signed proof lists, as before; an admin can
  give a moved channel to roles afterwards.

## In the apps (#2580)

- **Every member sees them.** Group menu → Roles (desktop) and Group settings → Roles (mobile) are
  open to every member: the roles, and on each role's page who has it and who may mention it,
  read-only. Admins get the same pages with the edit controls (New role, Add people, Remove, the
  mention choice, the name, Delete).
- **On a profile.** A member's profile seen from a group lists their roles (desktop
  `Roles/MemberRolesSection`, mobile `groups/MemberRoles`); for an admin it is a pick-any list of
  every role, each pick the role's add or remove, shown at once.
- **On the Members page.** Under each name, their roles in the group's order, e.g.
  `Admin · Moderators` (`roleLine`), truncated at the end.
- **Picking.** People and roles are picked with the one list-choice row (`docs/design/README.md`
  → "List choices"); a secret channel's or role's picker is one list, the roles first.

## Where they live

Group metadata on the DS, as the member list is. The group's own roles are the rows of
`group_tag` / `group_tag_member` (migration `000075_group_tags`; the tables kept the feature's
first name, and migrations are immutable; `database.md` → `group_tag`). Every member of the group
reads every role and who is in it; only admins write. Wire types and the name rule:
`pollis-api/src/roles.rs`. DS: `pollis-delivery/src/roles.rs` (`/v1/read/roles`,
`/v1/roles/create|update|delete|members`; every query's plan is pinned to an index by
`tests/group_roles_query_plan.rs`). Core: `pollis-core/src/commands/groups/roles.rs`
(`list_group_roles`, `create_group_role`, `update_group_role`, `delete_group_role`,
`set_group_role_members`; `commands.md`). Every write, and every set-member-role write, wakes the
group's rooms with `{"type":"roles_changed","group_id"}` (desktop: `RealtimeEvent::RolesChanged`),
and the apps read the roles again.

## Names

1–32 of `a-z`, `0-9`, `_`, `-`, starting and ending with a letter or digit (so the mention parser,
which trims a trailing `-`/`_`/`.`, reads it whole); never `all`, `everyone` or `here` (they mean
everyone), nor `admin` or `admins` (the built-in role). Unique in the group. The core normalizes
what an admin types with the channel-slug rule (`role_name_from`: `Raid Team` → `raid-team`,
other scripts transliterated) and refuses a reserved one with `role_name_reserved`. The DS checks
the same rule, the schema's CHECK holds the shape, and `000077_admin_role`'s triggers refuse
`admin` / `admins` on any insert or rename.

## Mentions

The sender's device resolves them, as it resolves `@username` (#843), in
`commands/messages/send.rs`: the message's `@` tokens (`Mentions::tokens`) that match a role name
reach the role's members **in the channel's roster** (a public channel: the group's members; a
secret channel: its own members only), the sender left out. The group's roles are read only when a
token names no member, so ordinary `@username` mentions cost nothing extra. Those members join the
direct mentions: they get the `user_mention` inbox ping, and `push_mentions` lets the push through
a channel mute, exactly as a named `@username`. The DS still sees only the push audience, never
the text or the role.

`mentionable = false` (Discord's "Allow anyone to @mention this role" off, and the Admin role's
default): only the group's admins' mentions of it resolve; anyone else's is plain text. The
composer offers such a role to admins only, and the apps draw `@name` of one as a mention only in a
message whose sender is an admin of the group, for every reader, the sender included (#2580;
desktop `mentionDraws`, mobile `mentionNamesFor`, both reading the roster's `role`). A member
whose handle takes the role's name keeps their mention, as the core resolves it. The
rich-push fetch (`notify/fetch.rs`) applies the same rule when it decides whether a muted
channel's message mentions this user.

## From Discord

At configure the admin's device makes one role per role of the server (not `@everyone`, not a role
an integration manages: a bot's own, the booster role, a linked role; not a name with nothing
usable; a reserved name gets `-discord`), mentionable as on Discord, with `discord_role_id` set.
Members join as they claim: the relay signs the Discord roles each claimer holds into the guild
proof, and the DS adds them to the roles made from them. An admin assigning a Discord author to a
member adds the member to the roles made from the author's Discord roles (the relay reads them).
While the move is live, a role change on Discord follows for claimed members, when the relay runs
with the Server Members intent. Details: `docs/discord-move.md` → "Discord roles come across as
roles".
