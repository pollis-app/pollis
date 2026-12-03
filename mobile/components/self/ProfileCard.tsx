import { joinList } from "../../i18n/list";
import { View } from "react-native";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { IconButton } from "../ui";
import { UserAvatar } from "../UserAvatar";
import { Icon } from "../icons";
import { semantic, type as ty, r, space } from "../../theme/tokens";

/** Top of the Self tab. */
export function ProfileCard({
  displayName,
  handle,
  userId,
  avatarKey,
  onEdit,
}: {
  displayName: string;
  handle: string;
  userId?: string;
  // undefined while the profile is loading.
  avatarKey?: string | null;
  onEdit: () => void;
}) {
  const { t } = useTranslation("mobile");
  const sub = t("mobile:self.hub.profileSub", { handle });
  return (
    <View
      testID="card-self-profile"
      style={{
        padding: space.xxl,
        borderRadius: r.box,
        backgroundColor: semantic.raised,
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: space.xl }}>
        <UserAvatar
          testID="avatar-self"
          userId={userId}
          avatarKey={avatarKey}
          label={displayName}
          size="lg"
          variant="self"
          on="raised"
        />
        <View
          accessible
          accessibilityLabel={joinList(displayName, sub)}
          style={{ flex: 1, minWidth: 0, gap: 2 }}
        >
          {/* One line each, cut at the end. */}
          <Text
            accessibilityRole="header"
            numberOfLines={1}
            ellipsizeMode="tail"
            style={ty.title}
          >
            {displayName}
          </Text>
          <Text numberOfLines={1} ellipsizeMode="tail" style={ty.secondary}>
            {sub}
          </Text>
        </View>
        {/* Icon only; the spoken label keeps the full name. */}
        <IconButton
          testID="btn-edit-profile"
          filled
          surface="raised"
          accessibilityLabel={t("mobile:self.hub.editProfile")}
          onPress={onEdit}
          icon={<Icon.pencil size={20} color={semantic.text} />}
        />
      </View>
    </View>
  );
}
