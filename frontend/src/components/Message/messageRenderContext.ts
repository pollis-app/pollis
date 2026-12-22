import type { Skin } from "../../utils/colorUtils";
import type { AliasMap } from "../../utils/groupAlias";
import type { GroupMember } from "../../types";
import type { DiscordClaim } from "../../types/discordClaim";

/** Render inputs shared by every row (#874). Build with `useMemo`: a fresh object defeats the row memo. */
export interface MessageRenderContext {
  skin: Skin;
  /** Picks the dark-on-light author colors. */
  isLightBg: boolean;
  currentUserId?: string;
  /** Lowercased names an `@mention` may resolve to. */
  mentionNames: ReadonlySet<string>;
  selfName?: string;
  /** The lower-case names of the group's roles the viewer is in (#294): a mention of one is theirs. */
  selfRoles?: ReadonlySet<string>;
  /** Roles only admins may mention (#2580): `@name` of one draws as a mention only from an admin. */
  adminOnlyRoles?: ReadonlySet<string>;
  /** The group's admins, by user id: whose mention of an admin-only role is one. */
  adminIds?: ReadonlySet<string>;
  /** When the viewer joined this group (ms), so a quote of an earlier message says so; null in DMs. */
  viewerJoinedAtMs?: number | null;
  /** Draw senders' link previews (#1987); false in an unaccepted DM request. Modern look only. */
  linkPreviews: boolean;
  /** This group's aliases (#2003); empty in DMs, where the main profile shows. */
  aliases?: AliasMap;
  /** Alias names by lowercased handle, so an `@handle` mention renders the alias. */
  mentionLabels?: ReadonlyMap<string, string>;
  /** The group's bots (#1182), by user id and by lowercased handle; empty in DMs. */
  botIds?: ReadonlySet<string>;
  botHandles?: ReadonlySet<string>;
  /** The open group's name, for the Bot badge's "Managed by the admins of …". */
  groupName?: string;
  /** The group's standing Discord claims (#2465): an accepted one shows its member on the messages. */
  discordClaims?: readonly DiscordClaim[];
  /** The group's members, to draw a claimed Discord author as the member who claimed it. */
  members?: readonly GroupMember[];
}
