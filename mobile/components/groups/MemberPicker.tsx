import { joinList } from "../../i18n/list";
import { useMemo, useState } from "react";
import { Pressable, View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Checkbox, EmptyState, Field, Group } from "../ui";
import { UserAvatar } from "../UserAvatar";
import { Icon } from "../icons";
import { fonts, semantic, space, type as ty, typeSize } from "../../theme/tokens";
import { personName } from "../../lib/personName";
import { PICKER_SEARCH_FROM, pickableMembers } from "../../lib/secretChannels";
import { peopleOfRoles, type GroupRole } from "../../lib/roles";
import type { GroupMember } from "../../hooks/queries";

/** One checkbox row of the picker: a person, or a role the channel is given to (#2581). */
function PickRow({
  testID,
  glyph,
  label,
  sub,
  ellipsizeMiddle = false,
  checked,
  disabled,
  onPress,
}: {
  testID: string;
  glyph: React.ReactNode;
  label: string;
  sub?: string;
  ellipsizeMiddle?: boolean;
  checked: boolean;
  disabled: boolean;
  onPress: () => void;
}) {
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      disabled={disabled}
      accessibilityRole="checkbox"
      accessibilityLabel={joinList(label, sub)}
      accessibilityState={{ checked, disabled }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: space.xl,
        minHeight: 56,
        paddingVertical: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.xl,
        backgroundColor: pressed && !disabled ? semantic.accentSoft : "transparent",
      })}
    >
      {glyph}
      <View style={{ flex: 1, minWidth: 0 }}>
        <Text
          numberOfLines={1}
          ellipsizeMode={ellipsizeMiddle ? "middle" : "tail"}
          style={{ fontFamily: fonts.medium, fontSize: typeSize.rowTitle, color: semantic.text }}
        >
          {label}
        </Text>
        {sub ? (
          <Text numberOfLines={1} style={ty.secondary}>
            {sub}
          </Text>
        ) : null}
      </View>
      <Checkbox checked={checked} />
    </Pressable>
  );
}

/**
 * #2581: the roles a secret channel is given to, picked above the people (an admin's). Everyone
 * holding one is in the channel, now and whenever they are given it later.
 */
export interface RolesPick {
  tags: readonly GroupRole[];
  selected: ReadonlySet<string>;
  onToggle: (roleId: string) => void;
  /** Roles the channel already has: not offered again. */
  exclude?: ReadonlySet<string>;
}

/**
 * Pick people of a group for a secret channel (#2555) or a role (#294): every member who is not
 * you (unless `includeMe`), not a bot and not already in it, each a checkbox row; a search field
 * once the list is long. `roles` (an admin's, for a secret channel) come first: each row gives the
 * channel to that role, and the people a picked role brings in show as chosen, theirs to change
 * only through the role (#2581). `surface` is the box the rows sit on (a sheet's `high`, a page's
 * `raised`).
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
  const throughRoles = useMemo(
    () => (roles ? peopleOfRoles(roles.tags, roles.selected) : new Set<string>()),
    [roles],
  );

  if (everyone.length === 0 && roleRows.length === 0) {
    return <EmptyState testID="picker-no-members">{emptyText}</EmptyState>;
  }
  return (
    <View style={{ gap: space.md }}>
      {roleRows.length > 0 ? (
        <Text style={ty.section} accessibilityRole="header">
          {t("channels:roles.picker.heading")}
        </Text>
      ) : null}
      {roleRows.length > 0 ? (
        <Text style={ty.secondary}>{t("channels:secret.picker.rolesLead")}</Text>
      ) : null}
      {roleRows.length > 0 && roles ? (
        <Group surface={surface} testID="list-role-picker">
          {roleRows.map((tag) => (
            <PickRow
              key={tag.id}
              testID={`row-pick-role-${tag.name}`}
              glyph={<Icon.users size={20} color={semantic.dim} />}
              label={`@${tag.name}`}
              sub={t("channels:roles.people", { count: tag.member_ids.length })}
              checked={roles.selected.has(tag.id)}
              disabled={disabled}
              onPress={() => roles.onToggle(tag.id)}
            />
          ))}
        </Group>
      ) : null}
      {/* With roles above, the people are named too, as desktop's picker does. */}
      {roleRows.length > 0 ? (
        <Text style={[ty.section, { paddingTop: space.sm }]} accessibilityRole="header">
          {t("channels:roles.picker.peopleHeading")}
        </Text>
      ) : null}
      {everyone.length > PICKER_SEARCH_FROM ? (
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
      {everyone.length === 0 ? (
        <EmptyState testID="picker-no-members">{emptyText}</EmptyState>
      ) : shown.length === 0 ? (
        <Text style={[ty.secondary, { paddingHorizontal: space.sm }]}>{t("secretChannel.picker.noMatch")}</Text>
      ) : (
        <Group surface={surface} testID="list-member-picker">
          {shown.map((m) => {
            const label = personName({ username: m.username, preferred_name: m.display_name }, m.user_id.slice(0, 8));
            // Brought in by a picked role: chosen, and theirs to change only through the role.
            const viaRole = throughRoles.has(m.user_id);
            return (
              <PickRow
                key={m.user_id}
                testID={`row-pick-member-${m.user_id}`}
                glyph={
                  <UserAvatar userId={m.user_id} avatarKey={m.avatar_url} label={m.username || m.user_id} size="sm" on={surface} />
                }
                label={m.user_id === me ? `${label.name} ${t("channels:members.self")}` : label.name}
                ellipsizeMiddle={label.isHandle}
                sub={viaRole ? t("channels:secret.picker.throughRoleSub") : undefined}
                checked={viaRole || selected.has(m.user_id)}
                disabled={disabled || viaRole}
                onPress={() => onToggle(m.user_id)}
              />
            );
          })}
        </Group>
      )}
    </View>
  );
}
