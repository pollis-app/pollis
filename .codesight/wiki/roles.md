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
- `@admin` mentions work as any role's. Who may mention it is the one setting it has,
  `groups.admin_role_mentionable` (migration `000077_admin_role`), default **only admins**, and an
  admin changes it like any role's.
- A move from Discord makes admins of claimers who own the server or hold Administrator or Manage
  Server there (`docs/discord-move.md`), so they land in the Admin role. Holding a Discord role
  named "Admin" makes nobody an admin: that role comes across as its own role, `admin-discord`.

## The group's own roles

They do exactly two things, and grant nothing:

1. **Mentions.** `@name` in a channel mentions, and notifies, every member of the role who can see
   that channel.
2. **Secret channel members.** An admin choosing the members of a secret channel (creating one,
   or adding to one) can pick a role to choose all of its members at once.

No permission or read access follows from them: no gate on the DS reads the role tables. A move
from Discord makes roles from the server's roles, but Discord's permissions are not mapped onto
anything (`docs/discord-move.md` → "Discord roles come across as roles").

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
