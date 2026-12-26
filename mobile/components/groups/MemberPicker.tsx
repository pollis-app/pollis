import { joinList } from "../../i18n/list";
import { useMemo, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { EmptyState, Field, Group } from "../ui";
import { RadioRow } from "../RadioRow";
import { UserAvatar } from "../UserAvatar";
import { Icon } from "../icons";
import { semantic, space, type as ty } from "../../theme/tokens";
import { personName } from "../../lib/personName";
import { PICKER_SEARCH_FROM, pickableMembers } from "../../lib/secretChannels";
import { roleHandles, rolesBringingIn, type GroupRole } from "../../lib/roles";
import type { GroupMember } from "../../hooks/queries";

/**
 * #2581: the roles a secret channel is given to, picked at the top of the same list (an admin's).
 * Everyone holding one is in the channel, now and whenever they are given it later.
 */
interface RolesPick {
  tags: readonly GroupRole[];
  selected: ReadonlySet<string>;
  onToggle: (roleId: string) => void;
  /** Roles the channel already has: not offered again. */
  exclude?: ReadonlySet<string>;
}

/**
 * Pick people of a group for a secret channel (#2555) or a role (#294): every member who is not
 * you (unless `includeMe`), not a bot and not already in it, each a pick-any `RadioRow` (#2580);
 * a search field once the list is long. `roles` (an admin's, for a secret channel) head the same
 * list: each row gives the channel to that role, and the people a picked role brings in show as
 * chosen, "In through @role", theirs to change only through the role (#2581). `surface` is the
 * box the rows sit on (a sheet's `high`, a page's `raised`).
 */
export function MemberPicker({
  roster,
  me,
  includeMe = false,
  exclude,
  selected,
  onToggle,
  roles,
  disabled = false,
  surface = "raised",
  emptyText,
}: {
  roster: readonly GroupMember[];
  me: string | null | undefined;
  includeMe?: boolean;
  exclude?: ReadonlySet<string>;
  selected: ReadonlySet<string>;
  onToggle: (userId: string) => void;
  roles?: RolesPick;
  disabled?: boolean;
  surface?: "raised" | "high";
  emptyText: string;
}) {
  const { t } = useTranslation("mobile");
  const [query, setQuery] = useState("");
  const viewer = includeMe ? null : me;
  const everyone = useMemo(() => pickableMembers(roster, { me: viewer, exclude }), [roster, viewer, exclude]);
  const shown = useMemo(() => pickableMembers(roster, { me: viewer, exclude, query }), [roster, viewer, exclude, query]);
  // Every role the channel is not given yet, an empty one included: whoever gets it later joins.
  const roleRows = useMemo(
    () => (roles ? roles.tags.filter((tag) => !roles.exclude?.has(tag.id)) : []),
    [roles],
  );

  if (everyone.length === 0 && roleRows.length === 0) {
    return <EmptyState testID="picker-no-members">{emptyText}</EmptyState>;
  }
  const needle = query.trim().toLowerCase().replace(/^@/, "");
  const shownRoles = roleRows.filter((tag) => needle === "" || tag.name.includes(needle));
  return (
    <View style={{ gap: space.md }}>
      {everyone.length + roleRows.length > PICKER_SEARCH_FROM ? (
        <Field
          testID="input-picker-search"
          surface={surface === "high" ? "raised" : "base"}
          accessibilityLabel={t("secretChannel.picker.search")}
          placeholder={t("secretChannel.picker.search")}
          value={query}
          onChangeText={setQuery}
          returnKeyType="search"
          icon={<Icon.search size={16} color={semantic.muted} />}
        />
      ) : null}
      {shown.length + shownRoles.length === 0 ? (
        everyone.length === 0 ? (
          <EmptyState testID="picker-no-members">{emptyText}</EmptyState>
        ) : (
          <Text style={[ty.secondary, { paddingHorizontal: space.sm }]}>{t("secretChannel.picker.noMatch")}</Text>
        )
      ) : (
        // One list under the screen's one heading (#2580): the roles first, as `@name`, then the people.
        <Group surface={surface} testID="list-member-picker">
          {[
            ...(roles
              ? shownRoles.map((tag) => (
                  <RadioRow
                    key={`role:${tag.id}`}
                    kind="checkbox"
                    testID={`row-pick-role-${tag.name}`}
                    glyph={<Icon.users size={20} color={semantic.dim} />}
                    label={`@${tag.name}`}
                    sub={t("channels:roles.people", { count: tag.member_ids.length })}
                    selected={roles.selected.has(tag.id)}
                    disabled={disabled}
                    onPress={() => roles.onToggle(tag.id)}
                  />
                ))
              : []),
            ...shown.map((m) => {
              const label = personName({ username: m.username, preferred_name: m.display_name }, m.user_id.slice(0, 8));
              // Brought in by a picked role: chosen, changed only through the role, which it names.
              const via = roles ? roleHandles(roles.tags, rolesBringingIn(roles.tags, roles.selected, m.user_id)) : [];
              return (
                <RadioRow
                  key={m.user_id}
                  kind="checkbox"
                  testID={`row-pick-member-${m.user_id}`}
                  glyph={
                    <UserAvatar userId={m.user_id} avatarKey={m.avatar_url} label={m.username || m.user_id} size="sm" on={surface} />
                  }
                  label={m.user_id === me ? `${label.name} ${t("channels:members.self")}` : label.name}
                  ellipsizeMiddle={label.isHandle}
                  sub={via.length > 0 ? t("channels:secret.members.throughRole", { roles: joinList(...via) }) : undefined}
                  selected={via.length > 0 || selected.has(m.user_id)}
                  disabled={disabled || via.length > 0}
                  onPress={() => onToggle(m.user_id)}
                />
              );
            }),
          ]}
        </Group>
      )}
      {shownRoles.length > 0 && everyone.length === 0 ? (
        <EmptyState testID="picker-no-members">{emptyText}</EmptyState>
      ) : null}
    </View>
  );
}
