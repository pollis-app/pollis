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
import type { GroupMember } from "../../hooks/queries";

/**
 * Pick people of a group for a secret channel (#2555): every member who is not you, not a bot and
 * not already in it, each a checkbox row; a search field once the list is long. `surface` is the
 * box the rows sit on (a sheet's `high`, a page's `raised`).
 */
export function MemberPicker({
  roster,
  me,
  exclude,
  selected,
  onToggle,
  disabled = false,
  surface = "raised",
  emptyText,
}: {
  roster: readonly GroupMember[];
  me: string | null | undefined;
  exclude?: ReadonlySet<string>;
  selected: ReadonlySet<string>;
  onToggle: (userId: string) => void;
  disabled?: boolean;
  surface?: "raised" | "high";
  emptyText: string;
}) {
  const { t } = useTranslation("mobile");
  const [query, setQuery] = useState("");
  const everyone = useMemo(() => pickableMembers(roster, { me, exclude }), [roster, me, exclude]);
  const shown = useMemo(() => pickableMembers(roster, { me, exclude, query }), [roster, me, exclude, query]);

  if (everyone.length === 0) {
    return <EmptyState testID="picker-no-members">{emptyText}</EmptyState>;
  }
  return (
    <View style={{ gap: space.md }}>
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
            const checked = selected.has(m.user_id);
            return (
              <Pressable
                key={m.user_id}
                testID={`row-pick-member-${m.user_id}`}
                onPress={() => onToggle(m.user_id)}
                disabled={disabled}
                accessibilityRole="checkbox"
                accessibilityLabel={label.name}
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
                <UserAvatar userId={m.user_id} avatarKey={m.avatar_url} label={m.username || m.user_id} size="sm" on={surface} />
                <Text
                  numberOfLines={1}
                  ellipsizeMode={label.isHandle ? "middle" : "tail"}
                  style={{ flex: 1, minWidth: 0, fontFamily: fonts.medium, fontSize: typeSize.rowTitle, color: semantic.text }}
                >
                  {label.name}
                </Text>
                <Checkbox checked={checked} />
              </Pressable>
            );
          })}
        </Group>
      )}
    </View>
  );
}
