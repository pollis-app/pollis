import { joinList } from "../../i18n/list";
import { Pressable, View } from "react-native";
import { Text } from "../Text";
import { Toggle } from "../ui";
import { semantic, type as ty, fonts, space, layout, typeSize } from "../../theme/tokens";
import { haptic } from "../../lib/haptics";

/** A settings row that IS a switch: one control for screen readers, `toggle-<name>` on the row. */
export function ToggleRow({
  label,
  sub,
  on,
  onToggle,
  testID,
  disabled,
}: {
  label: string;
  sub?: string;
  on: boolean;
  onToggle: () => void;
  testID?: string;
  disabled?: boolean;
}) {
  return (
    <Pressable
      testID={testID}
      onPress={
        disabled
          ? undefined
          : () => {
              // The whole row ticks like the knob (#1286).
              haptic("toggle");
              onToggle();
            }
      }
      disabled={disabled}
      accessibilityRole="switch"
      accessibilityLabel={joinList(label, sub)}
      accessibilityState={{ checked: on, disabled: !!disabled }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: space.xl,
        minHeight: Math.max(layout.touchMin, 52),
        paddingVertical: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.xl,
        // Disabled is solid colours, never a fade (review #3/#4).
        backgroundColor: pressed && !disabled ? semantic.high : "transparent",
      })}
    >
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={{
            fontFamily: fonts.medium,
            fontSize: typeSize.rowTitle,
            color: disabled ? semantic.dim : semantic.text,
          }}
        >
          {label}
        </Text>
        {sub ? <Text style={ty.secondary}>{sub}</Text> : null}
      </View>
      <View importantForAccessibility="no-hide-descendants" accessibilityElementsHidden>
        <Toggle on={on} onPress={disabled ? undefined : onToggle} disabled={disabled} />
      </View>
    </Pressable>
  );
}
