import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { joinList } from "../../i18n/list";
import { fonts, semantic, type as ty, r } from "../../theme/tokens";
import type { MessageOrigin } from "../../lib/messageOrigin";

/** A word-like name (a custom emoji's), drawn as `:name:`; anything else is the emoji itself. */
const NAME = /^[a-z0-9_+-]+$/i;

/**
 * The reactions an imported message had at its source (#1179): read-only counts, never pressable,
 * above the message's own Pollis reactions. Desktop twin: frontend/src/components/Message/OriginReactions.tsx.
 */
export function OriginReactions({ origin }: { origin: MessageOrigin | null | undefined }) {
  const { t } = useTranslation("chat");
  const reactions = origin?.reactions ?? [];
  if (reactions.length === 0) {
    return null;
  }
  return (
    <View
      testID="message-origin-reactions"
      accessible
      accessibilityLabel={joinList(
        t("forwarded.reactionsLabel"),
        ...reactions.map((x) => t("forwarded.reactionCount", { emoji: x.name, count: x.count })),
      )}
      style={{ flexDirection: "row", flexWrap: "wrap", gap: 6, marginTop: 4 }}
    >
      {reactions.map((x) => (
        <View
          key={x.name}
          style={{
            flexDirection: "row",
            alignItems: "center",
            gap: 4,
            minHeight: 28,
            paddingHorizontal: 10,
            borderRadius: r.pill,
            backgroundColor: semantic.raised,
          }}
        >
          <Text style={[ty.meta, { color: semantic.dim }]}>{NAME.test(x.name) ? `:${x.name}:` : x.name}</Text>
          <Text style={[ty.meta, { fontFamily: fonts.medium, color: semantic.dim }]}>{x.count}</Text>
        </View>
      ))}
    </View>
  );
}
