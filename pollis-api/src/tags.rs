//! Group tags (#294): named subsets of a group's members (`@moderators`, `@raid-team`) that the
//! group's admins manage.
//!
//! A tag does two things and grants nothing:
//!   - `@name` in a channel mentions, and notifies, every member of the tag who can see the
//!     channel (the sender's device resolves it, as it does `@username`);
//!   - an admin choosing members for a secret channel may pick a tag to choose all of its members.
//!
//! A move from Discord (#1180) seeds the group's tags from the server's roles, and a member's
//! claim puts them in the tags of the roles they hold there (`discord_role_id`).
//!
//! The name rule is enforced twice: [`is_tag_name`] on the DS, and the same shape as a CHECK in
//! migration `000075_group_tags`.

use serde::{Deserialize, Serialize};

/// The longest tag name, in characters (ASCII, so also bytes).
pub const TAG_NAME_MAX_LEN: usize = 32;

/// Names a tag may never take: `@all` already means everyone, and `@everyone` / `@here` are what
/// people coming from Discord or Slack expect to mean the same.
pub const RESERVED_TAG_NAMES: &[&str] = &["all", "everyone", "here"];

/// The most tags one group holds. Discord allows 250 roles a server.
pub const MAX_TAGS_PER_GROUP: usize = 250;

/// The most people one create or membership change names at once.
pub const MAX_TAG_MEMBERS_PER_REQUEST: usize = 1000;

/// `group_tag_member.added_by` for a row a Discord role put there: only Discord takes it away
/// again (a role removed on Discord while the move is live). An admin's own add or remove of the
/// same person replaces it.
pub const ADDED_BY_DISCORD: &str = "discord";

/// The name a tag lacking any usable character from its source gets (an emoji-only Discord role).
pub const TAG_NAME_FALLBACK: &str = "role";

/// A valid tag name: 1 to [`TAG_NAME_MAX_LEN`] of `a-z`, `0-9`, `_` and `-`, starting and ending
/// with a letter or digit (so the mention parser, which trims a trailing `-`/`_`, reads it
/// whole), and not one of [`RESERVED_TAG_NAMES`].
pub fn is_tag_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    bytes.len() <= TAG_NAME_MAX_LEN
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
        && first.is_ascii_alphanumeric()
        && last.is_ascii_alphanumeric()
        && !RESERVED_TAG_NAMES.contains(&name)
}

/// A tag name from free text (a name an admin typed, a Discord role's name): the channel-slug
/// rule ([`crate::channel_slug::derive_channel_slug`]: lower case, other scripts transliterated,
/// every other run of characters one `-`), cut to [`TAG_NAME_MAX_LEN`]. `None` when nothing usable
/// is left, or the result is reserved.
pub fn tag_name_from(raw: &str) -> Option<String> {
    let slug = crate::channel_slug::derive_channel_slug(raw);
    // The slug rule's fallback means "nothing usable": a name that really says it has the word.
    if slug == crate::channel_slug::CHANNEL_SLUG_FALLBACK
        && !raw.to_ascii_lowercase().contains(crate::channel_slug::CHANNEL_SLUG_FALLBACK)
    {
        return None;
    }
    let mut name = slug;
    name.truncate(TAG_NAME_MAX_LEN);
    let name = name.trim_matches('-').to_string();
    is_tag_name(&name).then_some(name)
}

/// `base`, or `base-2`, `base-3`, … (cut so the suffix fits), the first that `taken` does not
/// refuse and that is a valid name.
pub fn unique_tag_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if is_tag_name(base) && !taken(base) {
        return base.to_string();
    }
    let mut n: u32 = 2;
    loop {
        let suffix = format!("-{n}");
        let mut stem = base.to_string();
        stem.truncate(TAG_NAME_MAX_LEN - suffix.len());
        let candidate = format!("{}{suffix}", stem.trim_end_matches('-'));
        if is_tag_name(&candidate) && !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// One tag, as members read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTagWire {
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
}

/// `POST /v1/read/tags` — every tag of a group, with its members. A current member only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupTagsBody {
    pub group_id: String,
    /// Must equal the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTagsResponse {
    /// `false`: the caller is not a current member; `tags` is empty.
    pub authorized: bool,
    pub tags: Vec<GroupTagWire>,
}

/// `POST /v1/tags/create` — a new tag (admins). The client picks the id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGroupTagBody {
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

/// `POST /v1/tags/update` — rename a tag, or change who may mention it (admins).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGroupTagBody {
    pub tag_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub mentionable: Option<bool>,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/tags/delete` — delete a tag (admins). Its members stay in the group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteGroupTagBody {
    pub tag_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/tags/members` — add and remove members of a tag (admins). Adding someone already in
/// it, or removing someone not in it, changes nothing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupTagMembersBody {
    pub tag_id: String,
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/relay/member-roles` — the relay reports a claimed member's roles changed on Discord
/// while the move is live (#294, `GUILD_MEMBER_UPDATE`). The DS sets that member's Discord-made
/// tag rows to match: in the tags of `roles`, out of the other Discord-seeded tags it put them in.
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
            assert!(is_tag_name(ok), "{ok}");
        }
        for bad in ["", "Mods", "raid team", "-mods", "mods-", "mods_", "@mods", "mods.", "all", "everyone", "here", &"a".repeat(33), "café"] {
            assert!(!is_tag_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_discord_role_name_becomes_a_tag_name() {
        assert_eq!(tag_name_from("Raid Team").as_deref(), Some("raid-team"));
        assert_eq!(tag_name_from("  Moderators!! ").as_deref(), Some("moderators"));
        assert_eq!(tag_name_from("Café Crew").as_deref(), Some("cafe-crew"));
        assert_eq!(tag_name_from("🎮").as_deref(), None);
        assert_eq!(tag_name_from("Everyone"), None);
        assert_eq!(tag_name_from("channel helpers").as_deref(), Some("channel-helpers"));
        let long = tag_name_from(&"word ".repeat(20)).unwrap();
        assert!(long.len() <= TAG_NAME_MAX_LEN && is_tag_name(&long), "{long}");
    }

    #[test]
    fn a_taken_name_gets_the_next_free_suffix() {
        let taken = ["mods", "mods-2"];
        assert_eq!(unique_tag_name("mods", |n| taken.contains(&n)), "mods-3");
        assert_eq!(unique_tag_name("free", |n| taken.contains(&n)), "free");
        let long = "a".repeat(32);
        let next = unique_tag_name(&long, |n| n == long);
        assert!(is_tag_name(&next) && next.ends_with("-2") && next.len() <= TAG_NAME_MAX_LEN);
        assert_eq!(unique_tag_name("all", |_| false), "all-2");
    }
}
