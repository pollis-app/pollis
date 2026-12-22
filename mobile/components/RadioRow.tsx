import { joinList } from "../i18n/list";
import type React from "react";
import { ActivityIndicator, Pressable, View } from "react-native";
import { Text } from "./Text";
import { Icon } from "./icons";
import { semantic, type as ty, fonts, space, typeSize } from "../theme/tokens";

/**
 * One full-width choice row inside a `Group`, the one look for every list choice (#2580): the
 * picked row is tinted, its label bold in the accent, with a check at its end; selection is never
 * colour alone. `kind="radio"` for a pick-one list (wrap it in an `accessibilityRole="radiogroup"`
 * view), `kind="checkbox"` for a pick-any one (the secret-channel and role pickers, an
 * acknowledgement). `glyph` leads the row (a person's avatar, a role's icon). `busy` replaces the
 * check with a spinner while a pick that takes time lands; `disabled` refuses presses meanwhile.
 * Desktop's twin is `ChoiceRow`.
 */
export function RadioRow({
  label,
  sub,
  selected,
  onPress,
  testID,
  kind = "radio",
  glyph,
  ellipsizeMiddle = false,
  accessibilityLabel,
  busy = false,
  disabled = false,
}: {
  label: string;
  sub?: string;
  selected: boolean;
  onPress: () => void;
  testID?: string;
  kind?: "radio" | "checkbox";
  glyph?: React.ReactNode;
  /** A handle: one line, truncated in the middle so both ends stay readable (#1971). */
  ellipsizeMiddle?: boolean;
  /** Spoken instead of the label and `sub`, when the visible label is long. */
  accessibilityLabel?: string;
  busy?: boolean;
  disabled?: boolean;
}) {
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      disabled={disabled || busy}
      accessibilityRole={kind}
      accessibilityLabel={accessibilityLabel ?? joinList(label, sub)}
      accessibilityState={{ checked: selected, selected, busy, disabled: disabled || busy }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: glyph ? space.xl : space.lg,
        minHeight: glyph ? 56 : 52,
        paddingVertical: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.xl,
        backgroundColor: selected
          ? semantic.accentSoft
          : pressed && !disabled
            ? semantic.high
            : "transparent",
      })}
    >
      {glyph}
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          numberOfLines={ellipsizeMiddle ? 1 : undefined}
          ellipsizeMode={ellipsizeMiddle ? "middle" : undefined}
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
