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
import { rolePick, type GroupRole } from "../../lib/roles";
import type { GroupMember } from "../../hooks/queries";

/** One checkbox row of the picker: a person, or a role that picks its people (#294). */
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
 * Pick people of a group for a secret channel (#2555) or a role (#294): every member who is not
 * you (unless `includeMe`), not a bot and not already in it, each a checkbox row; a search field
 * once the list is long. `roles` (an admin's) come first: a role's row picks all of its people the
 * picker offers, and un-picks them once they are all picked. `surface` is the box the rows sit on
 * (a sheet's `high`, a page's `raised`).
 */
export function MemberPicker({
  roster,
  me,
  includeMe = false,
  exclude,
  selected,
  onToggle,
  tags,
  onPickRole,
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
  tags?: readonly GroupRole[];
  onPickRole?: (userIds: string[], on: boolean) => void;
  disabled?: boolean;
  surface?: "raised" | "high";
  emptyText: string;
}) {
  const { t } = useTranslation("mobile");
  const [query, setQuery] = useState("");
  const viewer = includeMe ? null : me;
  const everyone = useMemo(() => pickableMembers(roster, { me: viewer, exclude }), [roster, viewer, exclude]);
  const shown = useMemo(() => pickableMembers(roster, { me: viewer, exclude, query }), [roster, viewer, exclude, query]);
  const pickableIds = useMemo(() => everyone.map((m) => m.user_id), [everyone]);
  // A role none of whose people can be picked here offers nothing.
  const roleRows = useMemo(
    () =>
      (onPickRole ? (tags ?? []) : [])
        .map((tag) => ({ tag, pick: rolePick(tag, pickableIds, selected) }))
        .filter((row) => row.pick.ids.length > 0),
    [tags, onPickRole, pickableIds, selected],
  );

  if (everyone.length === 0) {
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
        <Group surface={surface} testID="list-role-picker">
          {roleRows.map(({ tag, pick }) => (
            <PickRow
              key={tag.id}
              testID={`row-pick-role-${tag.name}`}
              glyph={<Icon.users size={20} color={semantic.dim} />}
              label={`@${tag.name}`}
              sub={t("channels:roles.people", { count: pick.ids.length })}
              checked={pick.all}
              disabled={disabled}
              onPress={() => onPickRole?.(pick.ids, !pick.all)}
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
      {shown.length === 0 ? (
        <Text style={[ty.secondary, { paddingHorizontal: space.sm }]}>{t("secretChannel.picker.noMatch")}</Text>
      ) : (
        <Group surface={surface} testID="list-member-picker">
          {shown.map((m) => {
            const label = personName({ username: m.username, preferred_name: m.display_name }, m.user_id.slice(0, 8));
            return (
              <PickRow
                key={m.user_id}
                testID={`row-pick-member-${m.user_id}`}
                glyph={
                  <UserAvatar userId={m.user_id} avatarKey={m.avatar_url} label={m.username || m.user_id} size="sm" on={surface} />
                }
                label={m.user_id === me ? `${label.name} ${t("channels:members.self")}` : label.name}
                ellipsizeMiddle={label.isHandle}
                checked={selected.has(m.user_id)}
                disabled={disabled}
                onPress={() => onToggle(m.user_id)}
              />
            );
          })}
        </Group>
      )}
    </View>
  );
}
