import { joinList } from "../../i18n/list";
import { Pressable, View } from "react-native";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { UserAvatar } from "../UserAvatar";
import { semantic, type as ty, fonts, space, typeSize } from "../../theme/tokens";
import { activeLocale } from "../../i18n";
import type { SearchMessageResult } from "../../hooks/queries/useSearch";
import { HighlightedSnippet } from "./HighlightedSnippet";

/** One message hit: who and when, where, and the highlighted snippet; one control. */
export function SearchResultRow({
  result,
  isSelf = false,
  conversationLabel,
  onPress,
}: {
  result: SearchMessageResult;
  isSelf?: boolean;
  conversationLabel: string | null;
  onPress: () => void;
}) {
  const { t } = useTranslation("search");
  // #2085: the display name when the sender set one, else the handle.
  const sender = result.sender_display_name || result.sender_username || result.sender_id;
  const where = [
    conversationLabel,
    result.thread_id ? t("view.inThread") : null,
    result.has_attachment ? t("view.hasAttachment") : null,
  ]
    .filter(Boolean)
    .join(" · ");
  const when = new Date(result.sent_at).toLocaleString(activeLocale(), {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });

  const snippet = result.snippet.text
    ? result.snippet
    : { text: result.content, highlights: [] };

  return (
    <Pressable
      testID={`row-message-${result.message_id}`}
      accessibilityRole="button"
      accessibilityLabel={joinList(sender, snippet.text, where, when)}
      onPress={onPress}
      style={({ pressed }) => ({
        flexDirection: "row",
        gap: space.lg,
        minHeight: 64,
        paddingVertical: space.lg,
        paddingStart: space.xxl,
        paddingEnd: space.xl,
        backgroundColor: pressed ? semantic.high : "transparent",
      })}
    >
      <UserAvatar userId={result.sender_id} label={sender} size="md" variant={isSelf ? "self" : "default"} on="raised" />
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
            style={{
              flex: 1,
              fontFamily: fonts.bold,
              fontSize: typeSize.rowTitle,
              color: semantic.accent,
            }}
          >
            {sender}
          </Text>
          <Text style={ty.meta}>{when}</Text>
        </View>
        {where ? (
          <Text numberOfLines={1} style={[ty.meta, { marginBottom: 4 }]}>
            {where}
          </Text>
        ) : null}
        <HighlightedSnippet snippet={snippet} />
      </View>
    </Pressable>
  );
}
