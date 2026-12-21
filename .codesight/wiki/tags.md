# Group tags (#294)

A tag is a named subset of a group's members, such as `@moderators` or `@raid-team`, that the
group's admins manage. It does exactly two things, and grants nothing:

1. **Mentions.** `@name` in a channel mentions, and notifies, every member of the tag who can see
   that channel.
2. **Secret channel members.** An admin choosing the members of a secret channel (creating one,
   or adding to one) can pick a tag to choose all of its members at once.

No permission, role or read access follows from a tag: no gate on the DS reads the tag tables.
A move from Discord seeds tags from the server's roles, but Discord's permissions are not
mapped onto anything (`docs/discord-move.md` → "Roles become tags").

## Where they live

Group metadata on the DS, as the member list is (migration `000075_group_tags`,
`database.md` → `group_tag`). Every member of the group reads every tag and who is in it; only
admins write. Wire types and the name rule: `pollis-api/src/tags.rs`. DS: `pollis-delivery/src/tags.rs`.
Core: `pollis-core/src/commands/groups/tags.rs` (`list_group_tags`, `create_group_tag`,
`update_group_tag`, `delete_group_tag`, `set_group_tag_members`; `commands.md`). Every write wakes
the group's rooms with `{"type":"tags_changed","group_id"}` (desktop: `RealtimeEvent::TagsChanged`),
and the apps read the tags again.

## Names

1–32 of `a-z`, `0-9`, `_`, `-`, starting and ending with a letter or digit (so the mention parser,
which trims a trailing `-`/`_`/`.`, reads it whole); never `all`, `everyone` or `here`. Unique in
the group. The core normalizes what an admin types with the channel-slug rule
(`tag_name_from`: `Raid Team` → `raid-team`, other scripts transliterated). The same CHECK is in the
schema.

## Mentions

The sender's device resolves them, as it resolves `@username` (#843), in
`commands/messages/send.rs`: the message's `@` tokens (`Mentions::tokens`) that match a tag name
reach the tag's members **in the channel's roster** (a public channel: the group's members; a
secret channel: its own members only), the sender left out. The group's tags are read only when a
token names no member, so ordinary `@username` mentions cost nothing extra. Those members join the
direct mentions: they get the `user_mention` inbox ping, and `push_mentions` lets the push through
a channel mute, exactly as a named `@username`. The DS still sees only the push audience, never
the text or the tag.

`mentionable = false` (Discord's "Allow anyone to @mention this role" off): only the group's
admins' mentions of it resolve; anyone else's is plain text. The rich-push fetch
(`notify/fetch.rs`) applies the same rule when it decides whether a muted channel's message
mentions this user.

Old app versions know nothing of tags: a tag mention is the plain text `@name` in their view,
and their own sends never resolve one.

## From Discord

At configure the admin's device makes one tag per role of the server (not `@everyone`, not a role
an integration manages: a bot's own, the booster role, a linked role; not a name with nothing
usable), mentionable as on Discord, with `discord_role_id` set. Members join as they claim:
the relay signs the roles each claimer holds into the guild proof, and the DS adds them to those
tags. An admin assigning a Discord author to a member adds the member to the author's roles' tags
(the relay reads them). While the move is live, a role change on Discord follows for claimed
members, when the relay runs with the Server Members intent. Details: `docs/discord-move.md` →
"Roles become tags".
