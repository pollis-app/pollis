import { joinList } from "../../i18n/list";
import { Pressable, View } from "react-native";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { Badge } from "../ui";
import { useLateArrival } from "../../hooks/useLateArrival";
import { appStore } from "../../stores/appStore";
import { UserAvatar } from "../UserAvatar";
import {
  semantic,
  type as ty,
  fonts,
  r,
  space,
  layout,
  typeSize,
} from "../../theme/tokens";

/** One conversation in the Direct list; unread is said three ways, never colour alone. One control. */
export function ConversationRow({
  name,
  nameIsHandle,
  avatars,
  preview,
  own,
  time,
  unread = 0,
  selected,
  onPress,
  onPressIn,
  testID,
  unreadTestID,
  shield,
  shieldLabel,
}: {
  name: string;
  // A handle is truncated in the middle, a display name at the end (#1971).
  nameIsHandle?: boolean;
  // Two or more draws the overlapped group avatar.
  avatars: ConversationAvatarPerson[];
  preview?: string | null;
  own?: boolean;
  time?: string | null;
  unread?: number;
  selected?: boolean;
  onPress: () => void;
  // Touch down, never an action: a row in a scroller may become a scroll (#1610 prefetch).
  onPressIn?: () => void;
  testID?: string;
  unreadTestID?: string;
  // The peer's verification shield (#2481), beside the name; `shieldLabel` is what it says.
  shield?: React.ReactNode;
  shieldLabel?: string | null;
}) {
  const { t } = useTranslation("mobile");
  const isUnread = unread > 0;
  const badgePops = useLateArrival(isUnread, appStore.unreadHydrated);
  const shownPreview = preview
    ? own
      ? t("direct.ownPreview", { text: preview })
      : preview
    : null;
  const spoken = joinList(
    isUnread ? t("tabs.withUnread", { label: name, count: unread }) : name,
    shieldLabel,
    shownPreview,
    time,
  );

  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      onPressIn={onPressIn}
      accessible
      accessibilityRole="button"
      accessibilityLabel={spoken}
      accessibilityState={{ selected: !!selected }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: space.lg,
        minHeight: 64,
        paddingVertical: space.sm,
        paddingHorizontal: space.lg,
        borderRadius: r.box,
        backgroundColor: selected
          ? semantic.accentSoft
          : pressed
            ? semantic.raised
            : "transparent",
      })}
    >
      <ConversationAvatar people={avatars} testID={testID ? `${testID}-avatar` : undefined} />
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <View
          style={{
            flexDirection: "row",
            alignItems: "baseline",
            gap: space.sm,
          }}
        >
          <Text
            numberOfLines={1}
            ellipsizeMode={nameIsHandle ? "middle" : "tail"}
            style={{
              flex: 1,
              fontFamily: isUnread ? fonts.bold : fonts.semibold,
              fontSize: typeSize.rowTitle,
              color: selected ? semantic.accent : semantic.text,
            }}
          >
            {name}
          </Text>
          {shield}
          {time ? (
            <Text
              style={[
                ty.meta,
                isUnread
                  ? { color: semantic.accent, fontFamily: fonts.semibold }
                  : null,
              ]}
            >
              {time}
            </Text>
          ) : null}
        </View>
        {shownPreview || isUnread ? (
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: space.sm,
            }}
          >
            <Text
              numberOfLines={1}
              style={[
                ty.secondary,
                { flex: 1, minWidth: 0 },
                isUnread
                  ? { color: semantic.text, fontFamily: fonts.semibold }
                  : null,
              ]}
            >
              {shownPreview ?? ""}
            </Text>
            {isUnread ? (
              <Badge testID={unreadTestID} pop={badgePops}>
                {unread > 99 ? "99+" : unread}
              </Badge>
            ) : null}
          </View>
        ) : null}
      </View>
    </Pressable>
  );
}

export interface ConversationAvatarPerson {
  label: string;
  userId?: string;
  avatarKey?: string | null;
}

function ConversationAvatar({
  people,
  testID,
}: {
  people: ConversationAvatarPerson[];
  testID?: string;
}) {
  if (people.length < 2) {
    return (
      <UserAvatar
        testID={testID}
        userId={people[0]?.userId}
        avatarKey={people[0]?.avatarKey}
        label={people[0]?.label}
        size={layout.touchMin}
      />
    );
  }
  return (
    <View
      accessible={false}
      importantForAccessibility="no-hide-descendants"
      style={{ width: layout.touchMin, height: layout.touchMin }}
    >
      <UserAvatar
        userId={people[0].userId}
        avatarKey={people[0].avatarKey}
        label={people[0].label}
        size={30}
        presence={false}
        style={{ position: "absolute", top: 0, start: 0 }}
      />
      <UserAvatar
        userId={people[1].userId}
        avatarKey={people[1].avatarKey}
        label={people[1].label}
        size={30}
        presence={false}
        style={{
          position: "absolute",
          bottom: 0,
          end: 0,
          borderWidth: 2,
          borderColor: semantic.bg,
        }}
      />
    </View>
  );
}
