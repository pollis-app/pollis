import { joinList } from "../i18n/list";
import React from "react";
import {
  ActivityIndicator,
  View,
  TextInput,
  Pressable,
  ScrollView,
  Platform,
  StyleProp,
  ViewStyle,
  TextStyle,
  TextInputProps,
  AccessibilityRole,
  useWindowDimensions,
} from "react-native";
import { Text } from "./Text";
import { SafeAreaView, useSafeAreaInsets } from "react-native-safe-area-context";
import { KeyboardAvoidingView } from "react-native-keyboard-controller";
import { useRouter } from "expo-router";
import { useTranslation } from "react-i18next";
import { semantic, type as ty, fonts, r, space, layout, currentTheme, typeSize } from "../theme/tokens";
import { buttonColors, checkboxColors, controlDisabled, type ControlSurface } from "../theme/button";
import { useTheme } from "./theme";
import { ThemeProbe } from "./ThemeProbe";
import { EmojiProbe } from "./emoji/EmojiProbe";
import { AvatarProbe } from "./AvatarProbe";
import { KeyboardProbe } from "./KeyboardProbe";
import { useLayoutClass } from "../hooks/useLayoutClass";
import { PaneEntryContext } from "./pane/paneContext";
import { activeLocale } from "../i18n";
import { Icon, isIconElement } from "./icons";
import { haptic } from "../lib/haptics";
import { createPressInGuard, pressInAllowed, pressInSupported } from "../lib/pressIn";
import Animated from "react-native-reanimated";
import { POP_IN, REDUCED_FADE_IN } from "../theme/motion";
import { useReduceMotion } from "../hooks/useReduceMotion";
import { useLateArrival } from "../hooks/useLateArrival";
import { appStore } from "../stores/appStore";

type TypeKey =
  | "display"
  | "title"
  | "heading"
  | "body"
  | "secondary"
  | "section"
  | "meta";

export function Txt({
  children,
  style,
  numberOfLines,
  variant = "body",
  testID,
  accessibilityRole,
  accessibilityLiveRegion,
}: {
  children: React.ReactNode;
  style?: StyleProp<TextStyle>;
  numberOfLines?: number;
  variant?: TypeKey;
  testID?: string;
  accessibilityRole?: AccessibilityRole;
  accessibilityLiveRegion?: "none" | "polite" | "assertive";
}) {
  const v = ty[variant];
  return (
    <Text
      testID={testID}
      accessibilityRole={accessibilityRole}
      accessibilityLiveRegion={accessibilityLiveRegion}
      numberOfLines={numberOfLines}
      style={[
        {
          fontFamily: v.fontFamily,
          fontSize: v.fontSize,
          lineHeight: v.lineHeight,
          color: v.color,
        },
        style,
      ]}
    >
      {children}
    </Text>
  );
}

// Android floors the bottom inset at ANDROID_MIN_BOTTOM: some devices report 0 (review #5).
const ANDROID_MIN_BOTTOM = space.lg;

export function useBottomInset(): number {
  const insets = useSafeAreaInsets();
  if (Platform.OS === "android") {
    return Math.max(insets.bottom, ANDROID_MIN_BOTTOM);
  }
  return insets.bottom;
}

// How far a full-bleed hairline must reach past each side of the column.
const ScreenBleedContext = React.createContext(0);

// True under a <Screen>: a nested <Screen> must not avoid the keyboard again.
const KeyboardAvoidedContext = React.createContext(false);

function useScreenBleed(): number {
  return React.useContext(ScreenBleedContext);
}

/** A full-screen-width hairline, even inside the centred column. The parent must not clip. */
function BleedHairline({ edge }: { edge: "top" | "bottom" }) {
  const bleed = useScreenBleed();
  return (
    <View
      accessible={false}
      pointerEvents="none"
      style={{
        position: "absolute",
        start: -bleed,
        end: -bleed,
        height: 1,
        ...(edge === "top" ? { top: 0 } : { bottom: 0 }),
        backgroundColor: semantic.hairSoft,
      }}
    />
  );
}

// A PIN-keypad screen never shows the system keyboard, so it gets no keyboard padding at all (#1642).
function KeyboardFrame({ avoid, children }: { avoid: boolean; children: React.ReactNode }) {
  if (!avoid) {
    return <View style={{ flex: 1 }}>{children}</View>;
  }
  // No automaticOffset (#1432): its async window position can be stale on Android.
  return (
    <KeyboardAvoidingView style={{ flex: 1 }} behavior="padding">
      {children}
    </KeyboardAvoidingView>
  );
}

// Root of every route. On regular width content sits in a screenMaxWidth column unless `wide`.
export function Screen({
  children,
  testID,
  centered,
  wide,
  aboveTabBar,
  avoidKeyboard = true,
}: {
  children: React.ReactNode;
  testID?: string;
  // Auth steps only: the narrower authMaxWidth column.
  centered?: boolean;
  wide?: boolean;
  // The tab bar already pads the bottom safe area.
  aboveTabBar?: boolean;
  // false: no KeyboardAvoidingView at all, for screens whose only input is the PIN keypad (#1642).
  avoidKeyboard?: boolean;
}) {
  // Does not re-render `children`; every route subscribes itself (#1447).
  useTheme();
  const cls = useLayoutClass();
  const { width: windowWidth } = useWindowDimensions();
  const [measured, setMeasured] = React.useState<number | null>(null);
  const width = measured ?? windowWidth;
  const inPane = React.useContext(PaneEntryContext) !== null;
  const maxWidth = centered && !inPane ? layout.authMaxWidth : layout.screenMaxWidth;
  const column = !wide && cls === "regular";
  const bleed = column ? Math.max(0, (width - maxWidth) / 2) : 0;
  const nested = React.useContext(KeyboardAvoidedContext);
  const bottomInset = useBottomInset();
  // Bottom padded by hand to share useBottomInset's Android floor.
  return (
    <SafeAreaView
      testID={testID}
      onLayout={(e) => setMeasured(e.nativeEvent.layout.width)}
      style={{
        flex: 1,
        backgroundColor: semantic.bg,
        paddingBottom: aboveTabBar ? 0 : bottomInset,
      }}
      edges={["top"]}
    >
      <ThemeProbe />
      <EmojiProbe />
      <AvatarProbe />
      <KeyboardProbe />
      <KeyboardFrame avoid={avoidKeyboard && !nested}>
        <KeyboardAvoidedContext.Provider value={true}>
          <ScreenBleedContext.Provider value={bleed}>
            {column ? (
              <View
                style={{
                  flex: 1,
                  width: "100%",
                  maxWidth,
                  alignSelf: "center",
                }}
              >
                {children}
              </View>
            ) : (
              children
            )}
          </ScreenBleedContext.Provider>
        </KeyboardAvoidedContext.Provider>
      </KeyboardFrame>
    </SafeAreaView>
  );
}

function isTintableGlyph(node: React.ReactNode): node is React.ReactElement<{ color?: string }> {
  return React.isValidElement<{ color?: string }>(node) && isIconElement(node);
}

function disabledGlyph(node: React.ReactNode, disabled: boolean | undefined): React.ReactNode {
  if (!disabled || !isTintableGlyph(node)) {
    return node;
  }
  return React.cloneElement(node, { color: controlDisabled(currentTheme()).fg });
}

function tintGlyph(node: React.ReactNode, color: string): React.ReactNode {
  if (!isTintableGlyph(node)) {
    return node;
  }
  return React.cloneElement(node, { color });
}

export const InSheetContext = React.createContext(false);

// Opt-in touch-down activation (#1529; rules in lib/pressIn.ts). Never on a scroller row or with a long press.
function usePressIn(
  onPress: (() => void) | undefined,
  enabled: boolean | undefined,
): { onPress?: () => void; onPressIn?: () => void; onPressOut?: () => void } {
  const guard = React.useRef<ReturnType<typeof createPressInGuard> | null>(null);
  const latest = React.useRef(onPress);
  latest.current = onPress;
  const inSheet = React.useContext(InSheetContext);
  if (!enabled || !onPress || !pressInSupported(Platform.OS, inSheet)) {
    return { onPress };
  }
  if (!guard.current) {
    guard.current = createPressInGuard();
  }
  const g = guard.current;
  const run = () => latest.current?.();
  return {
    onPressIn: () => g.onPressIn(run),
    onPress: () => g.onPress(run),
    onPressOut: () => g.onPressOut(),
  };
}

export function PressInPressable({
  onPress,
  pressIn,
  ...rest
}: Omit<React.ComponentProps<typeof Pressable>, "onPress" | "onPressIn" | "onPressOut" | "onLongPress"> & {
  onPress?: () => void;
  pressIn?: boolean;
}) {
  const press = usePressIn(rest.disabled ? undefined : onPress, pressIn);
  return <Pressable {...rest} {...press} />;
}

// 44×44 icon-only control. The glyph is recoloured to the accent unless `tone` says otherwise.
export function IconButton({
  icon,
  onPress,
  accessibilityLabel,
  testID,
  filled,
  disabled,
  tone = "accent",
  style,
  pressIn,
  selected,
  surface = "base",
}: {
  icon: React.ReactNode;
  // What it sits on: on a `raised` card a `raised` fill would vanish (as Button and Field).
  surface?: ControlSurface;
  onPress?: () => void;
  // Act on touch-down (#1529); see usePressIn.
  pressIn?: boolean;
  // A tab-like button (#1972): announced as selected; the look is the caller's.
  selected?: boolean;
  accessibilityLabel: string;
  testID?: string;
  filled?: boolean;
  disabled?: boolean;
  tone?: "accent" | "neutral" | "inherit";
  style?: StyleProp<ViewStyle>;
}) {
  const glyph = disabled
    ? disabledGlyph(icon, true)
    : tone === "inherit"
      ? icon
      : tintGlyph(icon, tone === "neutral" ? semantic.text : semantic.accent);
  const press = usePressIn(disabled ? undefined : onPress, pressIn);
  return (
    <Pressable
      {...press}
      disabled={disabled}
      testID={testID}
      accessibilityRole="button"
      accessibilityLabel={accessibilityLabel}
      accessibilityState={{ disabled: !!disabled, selected }}
      style={({ pressed }) => [
        {
          width: layout.touchMin,
          height: layout.touchMin,
          borderRadius: layout.touchMin / 2,
          alignItems: "center",
          justifyContent: "center",
          // Disabled is never a fade: Android fades children separately (#3/#4).
          backgroundColor: disabled
            ? controlDisabled(currentTheme(), surface).fill
            : filled
              ? pressed
                ? surface === "raised"
                  ? semantic.accentSoft
                  : semantic.high
                : surface === "raised"
                  ? semantic.high
                  : semantic.raised
              : pressed
                ? surface === "raised"
                  ? semantic.high
                  : semantic.raised
                : "transparent",
        },
        style,
      ]}
    >
      {glyph}
    </Pressable>
  );
}

// Top bar for every screen. Leave out `title` for a back-only bar.
const LARGE_HEADER_PAD_TOP = 4;

export function Header({
  title,
  subtitle,
  titleIcon,
  actions,
  variant = "bar",
  onBack,
  backTo,
  hideBack,
  bordered = true,
  onTitlePress,
  titleAccessibilityLabel,
  backLabel: backLabelProp,
  backTestID = "btn-back",
  testID,
  titleTestID,
  subtitleTestID,
}: {
  title?: string;
  subtitle?: string;
  titleTestID?: string;
  subtitleTestID?: string;
  titleIcon?: React.ReactNode;
  actions?: React.ReactNode;
  variant?: "bar" | "large";
  onBack?: () => void;
  backTo?: string;
  hideBack?: boolean;
  bordered?: boolean;
  onTitlePress?: () => void;
  titleAccessibilityLabel?: string;
  backLabel?: string;
  backTestID?: string;
  testID?: string;
}) {
  const router = useRouter();
  const { t } = useTranslation(["common", "mobile"]);
  const large = variant === "large";
  const showBack = !large && !hideBack;
  const backLabel =
    backLabelProp ??
    (backTo ? t("mobile:ui.backTo", { name: backTo }) : t("common:actions.back"));
  // The title opens a menu or sheet, free to undo: touch-down (#1529).
  const titlePress = usePressIn(onTitlePress, true);

  const titleBlock = title === undefined ? (
    <View style={{ flex: 1 }} />
  ) : (
    <View style={{ flex: 1, minWidth: 0, justifyContent: "center" }}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: space.xs }}>
        {titleIcon}
        <Text
          testID={titleTestID}
          accessibilityRole="header"
          numberOfLines={1}
          style={[
            large ? ty.display : ty.heading,
            { color: semantic.text, flexShrink: 1 },
          ]}
        >
          {title}
        </Text>
      </View>
      {subtitle ? (
        <Text
          testID={subtitleTestID}
          numberOfLines={1}
          style={[ty.meta, { fontSize: typeSize.section, color: semantic.muted }]}
        >
          {subtitle}
        </Text>
      ) : null}
    </View>
  );

  return (
    <View
      testID={testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: large ? space.sm : 4,
        // Large: tall enough for a 44 pt action, so tab headers with and without one match (#2087).
        minHeight: large ? layout.touchMin + LARGE_HEADER_PAD_TOP + space.lg : layout.header,
        paddingStart: large ? space.xxl : 4,
        paddingEnd: large ? space.lg : space.sm,
        paddingTop: large ? LARGE_HEADER_PAD_TOP : 0,
        paddingBottom: large ? space.lg : space.sm,
      }}
    >
      {!large && bordered ? <BleedHairline edge="bottom" /> : null}
      {showBack ? (
        <IconButton
          testID={backTestID}
          accessibilityLabel={backLabel}
          onPress={onBack ?? (() => router.back())}
          pressIn
          tone="neutral"
          icon={<Icon.chevronLeft size={24} color={semantic.text} />}
        />
      ) : !large ? (
        <View style={{ width: space.md }} />
      ) : null}
      {onTitlePress ? (
        <Pressable
          {...titlePress}
          accessibilityRole="button"
          accessibilityLabel={titleAccessibilityLabel ?? title ?? ""}
          style={{ flex: 1, minWidth: 0, minHeight: layout.touchMin, justifyContent: "center" }}
        >
          {titleBlock}
        </Pressable>
      ) : (
        titleBlock
      )}
      {actions ? (
        <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
          {actions}
        </View>
      ) : null}
    </View>
  );
}

/* ── Section title ────────────────────────────────────────────────── */
// Inside a padded column pass `paddingHorizontal: 0` to share its edge (review #11).
export function SectionTitle({
  children,
  right,
  testID,
  style,
}: {
  children: string;
  right?: React.ReactNode;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}) {
  return (
    <View
      style={[
        {
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: space.md,
          paddingHorizontal: space.xxxl,
          paddingTop: space.xxxl,
          paddingBottom: space.sm,
        },
        style,
      ]}
    >
      <Text testID={testID} accessibilityRole="header" style={[ty.section, { flexShrink: 1 }]}>
        {children}
      </Text>
      {right}
    </View>
  );
}

export function Dot({ size = 8, color }: { size?: number; color?: string }) {
  return (
    <View
      accessible={false}
      style={{
        width: size,
        height: size,
        borderRadius: size / 2,
        backgroundColor: color ?? semantic.text,
      }}
    />
  );
}

export function Divider({ inset = 0, style }: { inset?: number; style?: StyleProp<ViewStyle> }) {
  return (
    <View
      style={[{ height: 1, marginStart: inset, backgroundColor: semantic.hairSoft }, style]}
    />
  );
}

// Rounded pill with a ≥44×44 hit area. Never a border. `loading` keeps its colours, shows a
// spinner and takes no press, so a slow action cannot be submitted twice.
export function Chip({
  children,
  variant = "default",
  selected,
  onPress,
  style,
  testID,
  accessibilityLabel,
  disabled,
  loading,
  leading,
  trailing,
  pressIn,
}: {
  children: React.ReactNode;
  // `danger`: a destructive action (remove, revoke, reject), the one red filled.
  variant?: "default" | "on" | "solid" | "subtle" | "outline" | "danger";
  // Touch-down (#1529): fixed chrome only, never inside a scroller.
  pressIn?: boolean;
  selected?: boolean;
  onPress?: () => void;
  style?: StyleProp<ViewStyle>;
  testID?: string;
  accessibilityLabel?: string;
  disabled?: boolean;
  loading?: boolean;
  leading?: React.ReactNode;
  trailing?: React.ReactNode;
}) {
  const inert = !!disabled || !!loading;
  // A destructive chip stays red when armed (a two-tap confirm): its label says Confirm, and the
  // accent would make it read as the affirmative choice (one red, docs/design/README.md).
  const v = selected && variant !== "danger" ? "on" : variant;
  const surface: ControlSurface = variant === "outline" ? "raised" : "base";
  const off = disabled ? controlDisabled(currentTheme(), surface) : null;
  const accentFill = v === "on" || v === "solid";
  const dangerFill = v === "danger";
  const bg = off
    ? off.fill
    : dangerFill
      ? semantic.danger
      : accentFill
      ? semantic.accent
      : v === "subtle"
        ? "transparent"
        : v === "outline"
          ? semantic.high
          : semantic.raised;
  // A disabled chip that is selected keeps an accent label (accent passes
  // 4.5:1 on raised and high), so selection survives the disabled look.
  const fg = off
    ? v === "on"
      ? semantic.accent
      : off.fg
    : dangerFill
      ? semantic.onDanger
      : accentFill
      ? semantic.onAccent
      : v === "subtle"
        ? semantic.dim
        : semantic.accent;
  const label = typeof children === "string" ? children : undefined;
  const press = usePressIn(inert ? undefined : onPress, pressIn);
  return (
    <Pressable
      {...press}
      disabled={inert || !onPress}
      testID={testID}
      accessibilityRole={onPress ? "button" : undefined}
      accessibilityLabel={accessibilityLabel ?? label}
      accessibilityState={{ disabled: inert, busy: !!loading, selected: v === "on" }}
      style={[
        {
          // 44×44 hit area in both dimensions (review6 #7).
          minHeight: onPress ? layout.touchMin : undefined,
          minWidth: onPress ? layout.touchMin : undefined,
          justifyContent: "center",
        },
        style,
      ]}
    >
      <View
        style={{
          minHeight: 32,
          flexDirection: "row",
          alignItems: "center",
          gap: space.xs,
          paddingStart: space.lg,
          paddingEnd: trailing ? space.xs : space.lg,
          borderRadius: 16,
          backgroundColor: bg,
        }}
      >
        {loading ? (
          <ActivityIndicator testID={testID ? `${testID}-busy` : undefined} size="small" color={fg} />
        ) : off ? (
          disabledGlyph(leading, disabled)
        ) : dangerFill || accentFill ? (
          // On a fill the glyph is ink, the label's colour, as on Button.
          tintGlyph(leading, fg)
        ) : (
          leading
        )}
        {label !== undefined ? (
          <Text
            numberOfLines={1}
            style={{
              fontFamily: v === "subtle" ? fonts.medium : fonts.semibold,
              fontSize: typeSize.secondary,
              color: fg,
            }}
          >
            {children}
          </Text>
        ) : (
          children
        )}
        {trailing}
      </View>
    </Pressable>
  );
}

// Text button. `loading` disables it and shows a spinner, so it cannot be submitted twice.
export function Button({
  children,
  variant = "secondary",
  full,
  onPress,
  icon,
  iconRight,
  disabled,
  loading,
  align = "center",
  testID,
  accessibilityLabel,
  surface = "base",
  pressIn,
}: {
  children: string;
  // Touch-down (#1529): navigation only.
  pressIn?: boolean;
  variant?: "primary" | "secondary" | "subtle" | "danger" | "default";
  full?: boolean;
  onPress?: () => void;
  icon?: React.ReactNode;
  iconRight?: React.ReactNode;
  disabled?: boolean;
  loading?: boolean;
  // "left" is kept for old call sites; it means the start edge.
  align?: "center" | "start" | "left";
  testID?: string;
  accessibilityLabel?: string;
  surface?: ControlSurface;
}) {
  const off = !!disabled || !!loading;
  const c = buttonColors(currentTheme(), variant, off, surface);
  const press = usePressIn(off ? undefined : onPress, pressIn);
  return (
    <Pressable
      {...press}
      disabled={off}
      testID={testID}
      accessibilityRole="button"
      accessibilityLabel={accessibilityLabel ?? children}
      accessibilityState={{ disabled: off, busy: !!loading }}
      style={({ pressed }) => ({
        opacity: !off && pressed ? 0.85 : 1,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: align === "center" ? "center" : "flex-start",
        gap: space.sm,
        minHeight: full ? 52 : layout.touchMin,
        paddingHorizontal: space.xxl,
        paddingVertical: space.sm,
        borderRadius: full ? r.box : layout.touchMin / 2,
        backgroundColor: (pressed && !off ? c.pressedFill : c.fill) ?? "transparent",
        width: full ? "100%" : undefined,
      })}
    >
      {loading ? (
        <ActivityIndicator testID={testID ? `${testID}-busy` : undefined} size="small" color={c.label} />
      ) : (
        tintGlyph(icon, c.label)
      )}
      <Text
        style={{
          ...(full ? ty.rowTitle : ty.button),
          color: c.label,
        }}
      >
        {children}
      </Text>
      {loading ? null : tintGlyph(iconRight, c.label)}
    </Pressable>
  );
}

export function Avatar({
  label,
  size = "md",
  variant = "default",
  shape = "circle",
  style,
  testID,
}: {
  label?: string;
  testID?: string;
  // sm 30 · md 40 · lg 64, or an explicit size in points.
  size?: "sm" | "md" | "lg" | number;
  variant?: "default" | "self" | "amber" | "solid";
  shape?: "circle" | "rounded";
  style?: StyleProp<ViewStyle>;
}) {
  const dim =
    typeof size === "number" ? size : size === "sm" ? 30 : size === "lg" ? 64 : 40;
  const self = variant === "self" || variant === "amber";
  const solid = variant === "solid";
  const fg = solid ? semantic.onAccent : self ? semantic.accent : semantic.dim;
  const initial = label?.trim()
    ? Array.from(label.trim())[0].toLocaleUpperCase(activeLocale())
    : null;
  return (
    <View
      testID={testID}
      accessible={false}
      importantForAccessibility="no-hide-descendants"
      style={[
        {
          width: dim,
          height: dim,
          borderRadius: shape === "rounded" ? r.lg : dim / 2,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: solid
            ? semantic.accent
            : self
              ? semantic.accentMid
              : semantic.high,
        },
        style,
      ]}
    >
      {initial ? (
        <Text
          allowFontScaling={false}
          style={{
            fontFamily: fonts.bold,
            fontSize: Math.round(dim * 0.38),
            color: fg,
          }}
        >
          {initial}
        </Text>
      ) : (
        <Icon.user size={Math.round(dim * 0.5)} color={fg} />
      )}
    </View>
  );
}

// Count pill, hidden from screen readers: the row's label says the count.
export function Badge({
  children,
  tone = "accent",
  size = "md",
  testID,
  pop = false,
}: {
  children: React.ReactNode;
  tone?: "accent" | "neutral";
  // md 22pt (rows) · sm 18pt (tab bar, pills).
  size?: "sm" | "md";
  testID?: string;
  /** It appeared while on screen (`useLateArrival`): pops in (#2125). Read when it mounts. */
  pop?: boolean;
}) {
  const h = size === "sm" ? 18 : 22;
  const reduceMotion = useReduceMotion();
  return (
    <Animated.View
      entering={pop ? (reduceMotion ? REDUCED_FADE_IN : POP_IN) : undefined}
      testID={testID}
      accessible={false}
      importantForAccessibility="no-hide-descendants"
      style={{
        minWidth: h,
        height: h,
        paddingHorizontal: size === "sm" ? 4 : space.xs,
        borderRadius: h / 2,
        backgroundColor: tone === "accent" ? semantic.accent : semantic.high,
        alignItems: "center",
        justifyContent: "center",
      }}
    >
      <Text
        maxFontSizeMultiplier={1.2}
        style={{
          fontFamily: fonts.bold,
          fontSize: size === "sm" ? 11 : typeSize.meta,
          color: tone === "accent" ? semantic.onAccent : semantic.text,
        }}
      >
        {children}
      </Text>
    </Animated.View>
  );
}

// `pressIn` (#1529) is refused with `onLongPress`, and never belongs in a scroller.
type ListRowPressProps =
  | { pressIn?: false; onLongPress?: () => void }
  | { pressIn: true; onLongPress?: undefined };

export function ListRow({
  glyph,
  name,
  sub,
  end,
  value,
  badge,
  chevron,
  unread,
  selected,
  minHeight = 52,
  onPress,
  onLongPress,
  nameStyle,
  nameIsHandle,
  testID,
  accessibilityLabel,
  accessibilityHint,
  disabled,
  pressIn,
}: ListRowPressProps & {
  glyph?: React.ReactNode;
  name: React.ReactNode;
  sub?: React.ReactNode;
  end?: React.ReactNode;
  value?: string;
  badge?: number;
  chevron?: boolean;
  unread?: boolean;
  selected?: boolean;
  minHeight?: number;
  onPress?: () => void;
  nameStyle?: StyleProp<TextStyle>;
  // A handle never wraps mid-word: one line, truncated in the middle (#1971).
  nameIsHandle?: boolean;
  testID?: string;
  accessibilityLabel?: string;
  accessibilityHint?: string;
  disabled?: boolean;
}) {
  const badgePops = useLateArrival(badge !== undefined && badge > 0, appStore.unreadHydrated);
  const parts = [name, sub, value].filter(
    (p): p is string => typeof p === "string" && p.length > 0,
  );
  const spoken = accessibilityLabel ?? (parts.length ? joinList(...parts) : undefined);
  const press = usePressIn(disabled ? undefined : onPress, pressInAllowed(pressIn, !!onLongPress));
  return (
    <Pressable
      {...press}
      onLongPress={
        disabled || !onLongPress
          ? undefined
          : () => {
              // Every long press confirms itself by touch (#1286).
              haptic("longPress");
              onLongPress();
            }
      }
      disabled={disabled || (!onPress && !onLongPress)}
      testID={testID}
      accessible
      accessibilityRole={onPress ? "button" : undefined}
      accessibilityLabel={spoken}
      accessibilityHint={accessibilityHint}
      accessibilityState={{ selected: !!selected, disabled: !!disabled }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: space.xl,
        minHeight: Math.max(layout.touchMin, minHeight),
        paddingVertical: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.xl,
        borderRadius: selected ? r.box : 0,
        backgroundColor: selected
          ? semantic.accentSoft
          : pressed && onPress
            ? semantic.high
            : "transparent",
      })}
    >
      {glyph !== undefined && (
        <View style={{ minWidth: 22, alignItems: "center" }}>
          {disabledGlyph(glyph, disabled)}
        </View>
      )}
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        {typeof name === "string" ? (
          <Text
            numberOfLines={nameIsHandle ? 1 : 2}
            ellipsizeMode={nameIsHandle ? "middle" : "tail"}
            style={[
              {
                fontFamily: unread || selected ? fonts.bold : fonts.medium,
                fontSize: typeSize.rowTitle,
                color: selected ? semantic.accent : semantic.text,
              },
              nameStyle,
              disabled ? { color: semantic.dim } : null,
            ]}
          >
            {name}
          </Text>
        ) : (
          name
        )}
        {sub !== undefined &&
          (typeof sub === "string" ? (
            <Text numberOfLines={1} style={ty.secondary}>
              {sub}
            </Text>
          ) : (
            sub
          ))}
      </View>
      {value !== undefined ? (
        <Text numberOfLines={1} style={[ty.secondary, { color: semantic.muted }]}>
          {value}
        </Text>
      ) : null}
      {badge !== undefined && badge > 0 ? <Badge pop={badgePops}>{badge > 99 ? "99+" : badge}</Badge> : null}
      {end !== undefined && (
        <View style={{ flexDirection: "row", alignItems: "center", gap: space.sm }}>
          {end}
        </View>
      )}
      {chevron && !disabled ? <Icon.chevronRight size={18} color={semantic.muted} /> : null}
    </Pressable>
  );
}

// A row with its own separately focusable button; the text block is one element.
export function ActionRow({
  glyph,
  name,
  sub,
  action,
  testID,
  accessibilityLabel,
  minHeight = 64,
}: {
  glyph?: React.ReactNode;
  name: string;
  sub?: string;
  action?: React.ReactNode;
  testID?: string;
  accessibilityLabel?: string;
  minHeight?: number;
}) {
  return (
    <View
      testID={testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: space.xl,
        minHeight: Math.max(layout.touchMin, minHeight),
        paddingVertical: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.lg,
      }}
    >
      {glyph !== undefined ? (
        <View style={{ minWidth: 22, alignItems: "center" }}>{glyph}</View>
      ) : null}
      <View
        accessible
        accessibilityLabel={accessibilityLabel ?? joinList(name, sub)}
        style={{ flex: 1, minWidth: 0, gap: 2 }}
      >
        <Text numberOfLines={2} style={{ fontFamily: fonts.medium, fontSize: typeSize.rowTitle, color: semantic.text }}>
          {name}
        </Text>
        {sub ? <Text style={ty.secondary}>{sub}</Text> : null}
      </View>
      {action}
    </View>
  );
}

export function Group({
  children,
  title,
  surface = "raised",
  style,
  testID,
}: {
  children: React.ReactNode;
  title?: string;
  surface?: "raised" | "high" | "panel";
  style?: StyleProp<ViewStyle>;
  testID?: string;
}) {
  const rows = React.Children.toArray(children).filter(React.isValidElement);
  const box = (
    <View
      testID={testID}
      style={[
        {
          borderRadius: r.box,
          overflow: "hidden",
          backgroundColor: semantic[surface],
        },
        title ? null : style,
      ]}
    >
      {rows.map((row, i) => (
        <React.Fragment key={row.key ?? i}>
          {i > 0 ? <View style={{ height: 1, backgroundColor: semantic.hairSoft }} /> : null}
          {row}
        </React.Fragment>
      ))}
    </View>
  );
  if (!title) {
    return box;
  }
  return (
    <View style={[{ gap: space.sm }, style]}>
      <SectionTitle style={{ paddingHorizontal: 0, paddingTop: 0, paddingBottom: 0 }}>
        {title}
      </SectionTitle>
      {box}
    </View>
  );
}

export function Card({
  children,
  style,
  surface = "raised",
  testID,
}: {
  children: React.ReactNode;
  style?: StyleProp<ViewStyle>;
  surface?: "raised" | "high" | "panel";
  testID?: string;
}) {
  return (
    <View
      testID={testID}
      style={[
        {
          backgroundColor: semantic[surface],
          padding: space.xxl,
          borderRadius: r.box,
        },
        style,
      ]}
    >
      {children}
    </View>
  );
}

/**
 * The one "nothing here" treatment for every empty list (#1969): one plain sentence, centred,
 * an optional icon, and the action that fills the space when there is one. Not a loading or
 * error state. Desktop's twin is `frontend/src/components/ui/EmptyState.tsx`; the copy keys
 * are shared where the screens match.
 */
export function EmptyState({
  children,
  icon,
  action,
  testID,
  style,
}: {
  children: React.ReactNode;
  /** Only where the empty list is the whole screen; never inside a section of a longer one. */
  icon?: keyof typeof Icon;
  action?: React.ReactNode;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}) {
  const Glyph = icon ? Icon[icon] : null;
  return (
    <View
      testID={testID}
      style={[
        {
          alignItems: "center",
          gap: space.lg,
          paddingHorizontal: space.xxl,
          paddingVertical: space.xxxl * 2,
        },
        style,
      ]}
    >
      {Glyph ? <Glyph size={28} color={semantic.dim} /> : null}
      <Txt variant="secondary" style={{ color: semantic.muted, textAlign: "center" }}>
        {children}
      </Txt>
      {action ? <View style={{ gap: space.md, alignSelf: "stretch", alignItems: "center" }}>{action}</View> : null}
    </View>
  );
}

// Borderless filled text input. `ref` reaches the TextInput (React 19 plain prop).
export function Field({
  ref,
  icon,
  trailing,
  amber,
  testID,
  accessibilityLabel,
  containerStyle,
  style,
  surface = "base",
  autoCapitalize = "none",
  ...rest
}: Omit<TextInputProps, "selectionColor" | "cursorColor" | "placeholderTextColor"> & {
  ref?: React.Ref<TextInput>;
  icon?: React.ReactNode;
  trailing?: React.ReactNode;
  amber?: boolean;
  surface?: ControlSurface;
  testID?: string;
  accessibilityLabel?: string;
  containerStyle?: StyleProp<ViewStyle>;
}) {
  return (
    <View
      style={[
        {
          flexDirection: "row",
          alignItems: rest.multiline ? "flex-start" : "center",
          gap: space.sm,
          minHeight: layout.touchMin,
          backgroundColor: amber
            ? semantic.accentSoft
            : surface === "raised"
              ? semantic.high
              : semantic.raised,
          paddingVertical: rest.multiline ? space.md : 0,
          paddingHorizontal: space.lg,
          borderRadius: r.box,
        },
        containerStyle,
      ]}
    >
      {icon}
      <TextInput
        ref={ref}
        testID={testID}
        accessibilityLabel={accessibilityLabel}
        placeholderTextColor={semantic.muted}
        selectionColor={semantic.accent}
        cursorColor={semantic.accent}
        autoCapitalize={autoCapitalize}
        {...rest}
        style={[
          {
            flex: 1,
            minHeight: layout.touchMin,
            fontFamily: fonts.regular,
            fontSize: typeSize.body,
            color: semantic.text,
            paddingVertical: 0,
            paddingHorizontal: 0,
          },
          style,
        ]}
      />
      {trailing}
    </View>
  );
}

export function Toggle({
  on,
  onPress,
  testID,
  accessibilityLabel,
  disabled,
}: {
  on?: boolean;
  onPress?: () => void;
  testID?: string;
  accessibilityLabel?: string;
  disabled?: boolean;
}) {
  return (
    <Pressable
      onPress={
        disabled || !onPress
          ? undefined
          : () => {
              // A switch ticks as it flips (#1286).
              haptic("toggle");
              onPress();
            }
      }
      disabled={disabled}
      testID={testID}
      accessibilityRole="switch"
      accessibilityLabel={accessibilityLabel}
      accessibilityState={{ checked: !!on, disabled: !!disabled }}
      hitSlop={{ top: 9, bottom: 9 }}
      style={{
        width: 44,
        height: 26,
        borderRadius: 13,
        backgroundColor: disabled
          ? controlDisabled(currentTheme(), "raised").fill
          : on
            ? semantic.accent
            : semantic.high,
        justifyContent: "center",
        alignItems: on ? "flex-end" : "flex-start",
        paddingHorizontal: 2,
      }}
    >
      <View
        style={{
          width: 20,
          height: 20,
          borderRadius: 10,
          backgroundColor: disabled ? semantic.dim : on ? semantic.onAccent : semantic.text,
        }}
      />
    </Pressable>
  );
}

// 24pt checkbox; without `onPress` it is a silent visual (see <CheckRow>).
export function Checkbox({
  checked,
  onPress,
  testID,
  accessibilityLabel,
  disabled,
}: {
  checked: boolean;
  onPress?: () => void;
  testID?: string;
  accessibilityLabel?: string;
  disabled?: boolean;
}) {
  const c = checkboxColors(currentTheme(), checked);
  const box = (
    <View
      accessible={false}
      style={{
        width: 24,
        height: 24,
        borderRadius: 6,
        backgroundColor: c.fill,
        alignItems: "center",
        justifyContent: "center",
      }}
    >
      {checked ? <Icon.check size={16} color={c.glyph} /> : null}
    </View>
  );
  if (!onPress) {
    return box;
  }
  return (
    <Pressable
      onPress={disabled ? undefined : onPress}
      disabled={disabled}
      testID={testID}
      accessibilityRole="checkbox"
      accessibilityLabel={accessibilityLabel}
      accessibilityState={{ checked, disabled: !!disabled }}
      style={{
        minWidth: layout.touchMin,
        minHeight: layout.touchMin,
        alignItems: "center",
        justifyContent: "center",
      }}
    >
      {box}
    </Pressable>
  );
}

export function CheckRow({
  checked,
  onPress,
  label,
  accessibilityLabel,
  testID,
  disabled,
}: {
  checked: boolean;
  onPress: () => void;
  label: string;
  accessibilityLabel?: string;
  testID?: string;
  disabled?: boolean;
}) {
  return (
    <Pressable
      onPress={disabled ? undefined : onPress}
      disabled={disabled}
      testID={testID}
      accessibilityRole="checkbox"
      accessibilityLabel={accessibilityLabel ?? label}
      accessibilityState={{ checked, disabled: !!disabled }}
      style={({ pressed }) => ({
        flexDirection: "row",
        alignItems: "center",
        gap: space.xl,
        minHeight: 56,
        paddingHorizontal: space.xxl,
        paddingVertical: space.lg,
        borderRadius: r.box,
        backgroundColor: pressed && !disabled ? semantic.high : semantic.raised,
      })}
    >
      <Checkbox checked={checked} />
      <Text style={[ty.body, { flex: 1 }, disabled ? { color: semantic.dim } : null]}>
        {label}
      </Text>
    </Pressable>
  );
}

export function BottomAction({ children }: { children: React.ReactNode }) {
  return (
    <View
      style={{
        gap: space.md,
        paddingVertical: space.xl,
        paddingHorizontal: space.xxl,
        backgroundColor: semantic.bg,
      }}
    >
      <BleedHairline edge="top" />
      {children}
    </View>
  );
}

export function Body({
  children,
  contentContainerStyle,
  testID,
}: {
  children: React.ReactNode;
  contentContainerStyle?: StyleProp<ViewStyle>;
  testID?: string;
}) {
  return (
    <ScrollView
      testID={testID}
      style={{ flex: 1 }}
      contentContainerStyle={[{ paddingBottom: space.xxxl }, contentContainerStyle]}
      keyboardShouldPersistTaps="handled"
    >
      {children}
    </ScrollView>
  );
}
