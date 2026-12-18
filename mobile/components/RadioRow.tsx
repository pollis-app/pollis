import { joinList } from "../i18n/list";
import { ActivityIndicator, Pressable, View } from "react-native";
import { Text } from "./Text";
import { Icon } from "./icons";
import { semantic, type as ty, fonts, space, typeSize } from "../theme/tokens";

/**
 * One full-width single-select row, for a radio list inside a `Group` (wrap the list in an
 * `accessibilityRole="radiogroup"` view). The selected row is tinted, bold and carries a check:
 * selection is never colour alone. `busy` replaces the check with a spinner while a pick that
 * takes time lands; `disabled` refuses presses meanwhile.
 */
export function RadioRow({
  label,
  sub,
  selected,
  onPress,
  testID,
  busy = false,
  disabled = false,
}: {
  label: string;
  sub?: string;
  selected: boolean;
  onPress: () => void;
  testID?: string;
  busy?: boolean;
  disabled?: boolean;
}) {
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      disabled={disabled || busy}
      accessibilityRole="radio"
      accessibilityLabel={joinList(label, sub)}
      accessibilityState={{ checked: selected, selected, busy, disabled: disabled || busy }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: space.lg,
        minHeight: 52,
        paddingVertical: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.xl,
        backgroundColor: selected
          ? semantic.accentSoft
          : pressed
            ? semantic.high
            : "transparent",
      })}
    >
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={{
            fontFamily: selected ? fonts.bold : fonts.medium,
            fontSize: typeSize.rowTitle,
            // An option that cannot be picked reads dim; its `sub` says why.
            color: selected ? semantic.accent : disabled ? semantic.dim : semantic.text,
          }}
        >
          {label}
        </Text>
        {sub ? <Text style={ty.secondary}>{sub}</Text> : null}
      </View>
      <View style={{ width: 20, alignItems: "center" }}>
        {busy ? (
          <ActivityIndicator
            testID={testID ? `${testID}-busy` : undefined}
            size="small"
            color={semantic.accent}
          />
        ) : selected ? (
          <Icon.check size={20} color={semantic.accent} />
        ) : null}
      </View>
    </Pressable>
  );
}
