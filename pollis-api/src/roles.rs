//! Group roles (#294): named sets of a group's members (`@moderators`, `@raid-team`).
//!
//! Every group has one built-in role, **Admin** ([`ADMIN_ROLE_ID`]): its members are the group's
//! admins, stored as they always were (`group_member.role = 'admin'`), so it is never a row of the
//! role tables, cannot be renamed or deleted, and only admins put people in it or take them out
//! (the set-member-role write). Its one setting, who may mention `@admin`, is
//! `groups.admin_role_mentionable` (migration `000077_admin_role`; default: only admins).
//!
//! Every other role is the group's own, made by its admins, and grants nothing:
//!   - `@name` in a channel mentions, and notifies, every member of the role who can see the
//!     channel (the sender's device resolves it, as it does `@username`);
//!   - an admin choosing members for a secret channel may pick a role to choose all of its members.
//!
//! These roles live in the tables migration `000075_group_tags` made (`group_tag`,
//! `group_tag_member`, named before the feature was called roles). A move from Discord (#1180)
//! seeds them from the server's roles, and a member's claim puts them in the ones made from the
//! Discord roles they hold (`discord_role_id`).
//!
//! The name rule is enforced three times: [`is_role_name`] on the DS, the same shape as a CHECK in
//! migration `000075_group_tags`, and (the reserved names) triggers in `000077_admin_role`.

use serde::{Deserialize, Serialize};

/// The longest role name, in characters (ASCII, so also bytes).
pub const ROLE_NAME_MAX_LEN: usize = 32;

/// The built-in Admin role's id and its name after `@`. A group's own roles have ULID ids, so this
/// one never clashes with them.
pub const ADMIN_ROLE_ID: &str = "admin";

/// Names a group's own role may never take: `@all` already means everyone, `@everyone` / `@here`
/// are what people coming from Discord or Slack expect to mean the same, and `@admin` (with its
/// plural, which would read as the same thing) is the built-in Admin role.
pub const RESERVED_ROLE_NAMES: &[&str] = &["all", "everyone", "here", "admin", "admins"];

/// Whether `name` is one of [`RESERVED_ROLE_NAMES`].
pub fn is_reserved_role_name(name: &str) -> bool {
    RESERVED_ROLE_NAMES.contains(&name)
}

/// The suffix a Discord role whose name is reserved gets on import (`Admin` → `admin-discord`),
/// so it comes across as a role of its own and never as the built-in Admin role: holding a role
/// called Admin on Discord makes nobody a Pollis admin (Administrator and Manage Server do).
pub const IMPORTED_RESERVED_SUFFIX: &str = "-discord";

/// The most roles one group holds. Discord allows 250 roles a server.
pub const MAX_ROLES_PER_GROUP: usize = 250;

/// The most people one create or membership change names at once.
pub const MAX_ROLE_MEMBERS_PER_REQUEST: usize = 1000;

/// `group_tag_member.added_by` for a row a Discord role put there: only Discord takes it away
/// again (a role removed on Discord while the move is live). An admin's own add or remove of the
/// same person replaces it.
pub const ADDED_BY_DISCORD: &str = "discord";

/// The name a role lacking any usable character from its source gets (an emoji-only Discord role).
pub const ROLE_NAME_FALLBACK: &str = "role";

/// A valid role name: 1 to [`ROLE_NAME_MAX_LEN`] of `a-z`, `0-9`, `_` and `-`, starting and ending
/// with a letter or digit (so the mention parser, which trims a trailing `-`/`_`, reads it
/// whole), and not one of [`RESERVED_ROLE_NAMES`].
pub fn is_role_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    bytes.len() <= ROLE_NAME_MAX_LEN
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
        && first.is_ascii_alphanumeric()
        && last.is_ascii_alphanumeric()
        && !is_reserved_role_name(name)
}

/// A role name from free text (a name an admin typed, a Discord role's name): the channel-slug
/// rule ([`crate::channel_slug::derive_channel_slug`]: lower case, other scripts transliterated,
/// every other run of characters one `-`), cut to [`ROLE_NAME_MAX_LEN`]. `None` when nothing usable
/// is left, or the result is reserved.
pub fn role_name_from(raw: &str) -> Option<String> {
    role_slug(raw).filter(|n| is_role_name(n))
}

/// [`role_name_from`] without the refusal: what the name would be, reserved or not.
pub fn role_slug(raw: &str) -> Option<String> {
    let slug = crate::channel_slug::derive_channel_slug(raw);
    // The slug rule's fallback means "nothing usable": a name that really says it has the word.
    if slug == crate::channel_slug::CHANNEL_SLUG_FALLBACK
        && !raw.to_ascii_lowercase().contains(crate::channel_slug::CHANNEL_SLUG_FALLBACK)
    {
        return None;
    }
    let mut name = slug;
    name.truncate(ROLE_NAME_MAX_LEN);
    let name = name.trim_matches('-').to_string();
    (!name.is_empty()).then_some(name)
}

/// The name a Discord role comes across with: [`role_name_from`], except that a reserved one
/// (`Admin`, `Everyone`) gets [`IMPORTED_RESERVED_SUFFIX`].
pub fn imported_role_name(raw: &str) -> Option<String> {
    let slug = role_slug(raw)?;
    if is_reserved_role_name(&slug) {
        let name = format!("{slug}{IMPORTED_RESERVED_SUFFIX}");
        return is_role_name(&name).then_some(name);
    }
    is_role_name(&slug).then_some(slug)
}

/// `base`, or `base-2`, `base-3`, … (cut so the suffix fits), the first that `taken` does not
/// refuse and that is a valid name.
pub fn unique_role_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if is_role_name(base) && !taken(base) {
        return base.to_string();
    }
    let mut n: u32 = 2;
    loop {
        let suffix = format!("-{n}");
        let mut stem = base.to_string();
        stem.truncate(ROLE_NAME_MAX_LEN - suffix.len());
        let candidate = format!("{}{suffix}", stem.trim_end_matches('-'));
        if is_role_name(&candidate) && !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// One role, as members read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRoleWire {
    pub id: String,
    pub name: String,
    /// `false`: only the group's admins may mention it (Discord's "Allow anyone to @mention this
    /// role" off). Members may still see it and who is in it.
    pub mentionable: bool,
    /// The Discord role a move seeded it from (#1180).
    #[serde(default)]
    pub discord_role_id: Option<String>,
    /// Its members, all current members of the group, oldest first.
    pub member_ids: Vec<String>,
    /// The built-in Admin role ([`ADMIN_ROLE_ID`]): listed first, its members the group's
    /// admins; no rename, no delete.
    #[serde(default)]
    pub builtin: bool,
}

/// `POST /v1/read/roles` — every role of a group, with its members. A current member only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupRolesBody {
    pub group_id: String,
    /// Must equal the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRolesResponse {
    /// `false`: the caller is not a current member; `roles` is empty.
    pub authorized: bool,
    /// The built-in Admin role first, then the group's own, oldest first.
    pub roles: Vec<GroupRoleWire>,
}

/// `POST /v1/roles/create` — a new role (admins). The client picks the id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGroupRoleBody {
    pub id: String,
    pub group_id: String,
    pub name: String,
    pub mentionable: bool,
    /// Seeded from this Discord role, for a move (#1180): the group must be moving from Discord.
    #[serde(default)]
    pub discord_role_id: Option<String>,
    /// Its first members, all current members of the group.
    #[serde(default)]
    pub member_ids: Vec<String>,
    /// The admin; bound to the authenticated user when signed.
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/roles/update` — rename a role, or change who may mention it (admins). The Admin role
/// takes `mentionable` only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGroupRoleBody {
    pub group_id: String,
    /// A role of `group_id`, or [`ADMIN_ROLE_ID`].
    pub role_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub mentionable: Option<bool>,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/roles/delete` — delete a role (admins). Its members stay in the group. Never the
/// Admin role.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteGroupRoleBody {
    pub group_id: String,
    /// A role of `group_id`, or [`ADMIN_ROLE_ID`].
    pub role_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/roles/members` — add and remove members of a role (admins). Adding someone already in
/// it, or removing someone not in it, changes nothing. Not for the Admin role, whose members change
/// through the set-member-role write.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupRoleMembersBody {
    pub group_id: String,
    /// A role of `group_id`, or [`ADMIN_ROLE_ID`].
    pub role_id: String,
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/relay/member-roles` — the relay reports a claimed member's roles changed on Discord
/// while the move is live (#294, `GUILD_MEMBER_UPDATE`). The DS sets that member's Discord-made
/// role rows to match: in the roles of `roles`, out of the other Discord-seeded roles it put them in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayMemberRolesBody {
    pub group_id: String,
    pub discord_user_id: String,
    pub roles: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_rule_takes_slugs_and_refuses_everything_else() {
        for ok in ["mods", "raid-team", "a", "x_1", "0day", &"a".repeat(32)] {
            assert!(is_role_name(ok), "{ok}");
        }
        for bad in ["", "Mods", "raid team", "-mods", "mods-", "mods_", "@mods", "mods.", "all", "everyone", "here", "admin", "admins", &"a".repeat(33), "café"] {
            assert!(!is_role_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_discord_role_name_becomes_a_role_name() {
        assert_eq!(role_name_from("Raid Team").as_deref(), Some("raid-team"));
        assert_eq!(role_name_from("  Moderators!! ").as_deref(), Some("moderators"));
        assert_eq!(role_name_from("Café Crew").as_deref(), Some("cafe-crew"));
        assert_eq!(role_name_from("🎮").as_deref(), None);
        assert_eq!(role_name_from("Everyone"), None);
        assert_eq!(role_name_from("Admin"), None, "the built-in Admin role's name");
        assert_eq!(role_name_from("channel helpers").as_deref(), Some("channel-helpers"));
        let long = role_name_from(&"word ".repeat(20)).unwrap();
        assert!(long.len() <= ROLE_NAME_MAX_LEN && is_role_name(&long), "{long}");
    }

    #[test]
    fn a_taken_name_gets_the_next_free_suffix() {
        let taken = ["mods", "mods-2"];
        assert_eq!(unique_role_name("mods", |n| taken.contains(&n)), "mods-3");
        assert_eq!(unique_role_name("free", |n| taken.contains(&n)), "free");
        let long = "a".repeat(32);
        let next = unique_role_name(&long, |n| n == long);
        assert!(is_role_name(&next) && next.ends_with("-2") && next.len() <= ROLE_NAME_MAX_LEN);
        assert_eq!(unique_role_name("all", |_| false), "all-2");
        assert_eq!(unique_role_name("admin", |_| false), "admin-2");
    }

    #[test]
    fn a_discord_role_with_a_reserved_name_comes_across_as_its_own_role() {
        assert_eq!(imported_role_name("Admin").as_deref(), Some("admin-discord"));
        assert_eq!(imported_role_name("ADMINS").as_deref(), Some("admins-discord"));
        assert_eq!(imported_role_name("here").as_deref(), Some("here-discord"));
        assert_eq!(imported_role_name("Raid Team").as_deref(), Some("raid-team"));
        assert_eq!(imported_role_name("🎮"), None);
        assert!(!is_role_name(ADMIN_ROLE_ID), "the Admin role's id is never a role's own name");
    }
}
