import { ScrollView, View } from "react-native";
import { Text } from "../../components/Text";
import { useLocalSearchParams, useRouter } from "expo-router";
import { useObserver } from "mobx-react-lite";
import { useTranslation } from "react-i18next";
import { Screen, Header, Group, ListRow } from "../../components/ui";
import { Icon } from "../../components/icons";
import { AccentSwatch } from "../../components/self/AccentSwatch";
import { ChoiceGrid } from "../../components/self/ChoiceGrid";
import { ToggleRow } from "../../components/self/ToggleRow";
import { RadioRow } from "../../components/RadioRow";
import { accentPresetLabel } from "../../components/self/accentName";
import { useNotificationPermission } from "../../components/self/useNotificationPermission";
import { useSectionScroll } from "../../components/self/useSectionScroll";
import { useTheme } from "../../components/theme";
import { type as ty, semantic, space, ACCENT_PRESETS } from "../../theme/tokens";
import { languageOption } from "../../i18n/languages";
import {
  usePreferences,
  useNotificationContent,
  useLinkPreviewsEnabled,
  useMessageRetention,
  useReactionNotifications,
} from "../../hooks/queries";
import {
  REACTION_NOTIFICATIONS_OPTIONS,
  type ReactionNotifications,
} from "../../lib/reactionNotifications";
import { MESSAGE_RETENTION_DAYS, retentionChoice } from "../../lib/messageRetention";
import {
  NOTIFICATION_CONTENT_OPTIONS,
  type NotificationContent,
} from "../../lib/notificationContent";
import { appStore } from "../../stores/appStore";
import { ensurePushRegistration, openNotificationSettings } from "../../lib/push";
import type { TFunction } from "i18next";

const SWATCHES = ACCENT_PRESETS;

// Read receipts are NOT here: they are the synced top-level `send_read_receipts` key.
const BEHAVIOR_KEYS = [
  { key: "show_inline_timestamps", defaultOn: true },
  { key: "show_member_avatars", defaultOn: true },
  { key: "mark_verified_peers", defaultOn: true },
  { key: "reduce_motion", defaultOn: false },
] as const;

function behaviorLabel(
  t: TFunction,
  key: (typeof BEHAVIOR_KEYS)[number]["key"],
): string {
  switch (key) {
    case "show_inline_timestamps":
      return t("mobile:self.preferences.behavior.showInlineTimestamps");
    case "show_member_avatars":
      return t("mobile:self.preferences.behavior.showMemberAvatars");
    case "mark_verified_peers":
      return t("mobile:self.preferences.behavior.markVerifiedPeers");
    case "reduce_motion":
      return t("mobile:self.preferences.behavior.reduceMotion");
  }
}

// The OS permission is the source of truth: prompt while undetermined, else open Settings.
function NotificationsSetting() {
  const { t } = useTranslation("settings");
  const userId = useObserver(() => appStore.currentUser?.id ?? null);
  const { info, refresh } = useNotificationPermission();

  const granted = info?.granted ?? false;
  const sub = granted
    ? t("mobile:self.preferences.notificationsOn")
    : info && !info.canAskAgain
      ? t("mobile:self.preferences.notificationsOffSettings")
      : t("mobile:self.preferences.notificationsOffTap");

  const onPress = () => {
    void (async () => {
      if (!granted && info?.canAskAgain && userId) {
        await ensurePushRegistration(userId);
      } else {
        await openNotificationSettings();
      }
      refresh();
    })();
  };

  return (
    <ToggleRow
      testID="toggle-notifications"
      label={t("notifications.heading")}
      sub={sub}
      on={granted}
      onToggle={onPress}
    />
  );
}

function notificationContentLabel(t: TFunction, value: NotificationContent): string {
  switch (value) {
    case "full":
      return t("mobile:self.preferences.notificationContent.full");
    case "name":
      return t("mobile:self.preferences.notificationContent.name");
    case "none":
      return t("mobile:self.preferences.notificationContent.none");
  }
}

function notificationContentSub(t: TFunction, value: NotificationContent): string {
  switch (value) {
    case "full":
      return t("mobile:self.preferences.notificationContent.fullSub");
    case "name":
      return t("mobile:self.preferences.notificationContent.nameSub");
    case "none":
      return t("mobile:self.preferences.notificationContent.noneSub");
  }
}

// #1599: what a push shows. The extension decrypts on the device and reads this from the core DB.
function NotificationContentSetting() {
  const { t } = useTranslation("settings");
  const { value, set } = useNotificationContent();
  const heading = t("mobile:self.preferences.notificationContent.heading");

  return (
    <View
      testID="pref-notification-content"
      accessibilityRole="radiogroup"
      accessibilityLabel={heading}
      style={{ gap: space.sm }}
    >
      <Group title={heading}>
        {NOTIFICATION_CONTENT_OPTIONS.map((opt) => (
          <RadioRow
            key={opt}
            testID={`radio-notification-content-${opt}`}
            label={notificationContentLabel(t, opt)}
            sub={notificationContentSub(t, opt)}
            selected={value === opt}
            onPress={() => {
              if (value !== opt) {
                set.mutate(opt);
              }
            }}
          />
        ))}
      </Group>
      {/* #1231: "left" is the start edge under RTL. */}
      <Text style={[ty.meta, { textAlign: "left" }]}>
        {t("mobile:self.preferences.notificationContent.description")}
      </Text>
      <Text style={[ty.meta, { textAlign: "left" }]}>
        {t("mobile:self.preferences.notificationContent.pinNote")}
      </Text>
    </View>
  );
}

function reactionNotificationsLabel(t: TFunction, value: ReactionNotifications): string {
  switch (value) {
    case "off":
      return t("mobile:self.preferences.reactionNotifications.off");
    case "dms":
      return t("mobile:self.preferences.reactionNotifications.dms");
    case "all":
      return t("mobile:self.preferences.reactionNotifications.all");
  }
}

// #2531: which reactions to my messages notify me. An account setting in the synced blob, so the
// choice made here is desktop's too; the Delivery Service reads it before pushing a reaction.
function ReactionNotificationsSetting() {
  const { t } = useTranslation("settings");
  const { value, set, saving, loaded } = useReactionNotifications();
  const heading = t("mobile:self.preferences.reactionNotifications.heading");

  return (
    <View
      testID="pref-reaction-notifications"
      accessibilityRole="radiogroup"
      accessibilityLabel={heading}
      style={{ gap: space.sm }}
    >
      <Group title={heading}>
        {REACTION_NOTIFICATIONS_OPTIONS.map((opt) => (
          <RadioRow
            key={opt}
            testID={`radio-reaction-notifications-${opt}`}
            label={reactionNotificationsLabel(t, opt)}
            selected={value === opt}
            busy={saving && value === opt}
            disabled={!loaded || saving}
            onPress={() => {
              if (value !== opt) {
                set(opt);
              }
            }}
          />
        ))}
      </Group>
      {/* #1231: "left" is the start edge under RTL. */}
      <Text style={[ty.meta, { textAlign: "left" }]}>
        {t("mobile:self.preferences.reactionNotifications.description")}
      </Text>
    </View>
  );
}

// #1987: this device's own sends only; received previews always render.
function LinkPreviewsSetting() {
  const { t } = useTranslation("settings");
  const { enabled, set } = useLinkPreviewsEnabled();
  return (
    <Group title={t("linkPreviews.heading")}>
      <ToggleRow
        testID="toggle-link-previews"
        label={t("linkPreviews.label")}
        sub={t("linkPreviews.description")}
        on={enabled}
        onToggle={() => set.mutate(!enabled)}
      />
    </Group>
  );
}

function retentionLabel(t: TFunction, days: number): string {
  const { kind, count } = retentionChoice(days);
  switch (kind) {
    case "forever":
      return t("retention.optionForever");
    case "years":
      return t("retention.optionYears", { count });
    case "days":
      return t("retention.optionDays", { count });
  }
}

// #2292: how long messages stay on THIS device, kept in its own database and never synced. A
// change deletes what falls outside the window and gives the space back before it returns, so the
// picked row is busy and the others refuse presses until it lands.
function MessageRetentionSetting() {
  const { t } = useTranslation("settings");
  const { days, saving, set } = useMessageRetention();
  const heading = t("retention.heading");
  const shown = saving ?? days;

  return (
    <View
      testID="pref-message-retention"
      accessibilityRole="radiogroup"
      accessibilityLabel={t("retention.ariaLabel")}
      style={{ gap: space.sm }}
    >
      <Group title={heading}>
        {MESSAGE_RETENTION_DAYS.map((d) => (
          <RadioRow
            key={d}
            testID={`radio-retention-${d}`}
            label={retentionLabel(t, d)}
            selected={shown === d}
            busy={saving === d}
            disabled={saving !== undefined}
            onPress={() => {
              if (shown !== d) {
                set.mutate(d);
              }
            }}
          />
        ))}
      </Group>
      {/* #1231: "left" is the start edge under RTL. */}
      <Text style={[ty.meta, { textAlign: "left" }]}>{t("retention.description")}</Text>
    </View>
  );
}

export default function Preferences() {
  const { t, i18n } = useTranslation("settings");
  const router = useRouter();
  const { section } = useLocalSearchParams<{ section?: string }>();
  const { scrollRef, sectionLayout } = useSectionScroll(section);
  const { accentHex, setAccent } = useTheme();
  const { data: prefs, update } = usePreferences();

  const behavior = prefs?.mobile_behavior ?? {};
  const sendReadReceipts =
    typeof prefs?.send_read_receipts === "boolean"
      ? prefs.send_read_receipts
      : true;

  const isBehaviorOn = (key: string, fallback: boolean): boolean => {
    const v = behavior[key];
    return typeof v === "boolean" ? v : fallback;
  };

  const toggleBehavior = (key: string, fallback: boolean) => {
    const next = { ...behavior, [key]: !isBehaviorOn(key, fallback) };
    update({ mobile_behavior: next });
  };

  return (
    <Screen testID="screen-self-preferences">
      <Header title={t("preferences.title")} backTo={t("mobile:self.title")} />
      <ScrollView
        ref={scrollRef}
        style={{ flex: 1 }}
        keyboardShouldPersistTaps="handled"
        contentContainerStyle={{
          paddingHorizontal: space.xxl,
          paddingTop: space.xxl,
          paddingBottom: space.xxxl,
          gap: space.xxxl,
        }}
      >
        <View onLayout={sectionLayout("accent")}>
          <Group title={t("mobile:self.preferences.accentHeading")}>
            {/* A fixed 3 × 2 grid, so swatches line up on both platforms. */}
            <ChoiceGrid
              columns={3}
              gap={space.xs}
              accessibilityRole="radiogroup"
              accessibilityLabel={t("mobile:self.preferences.accentHeading")}
              style={{ padding: space.sm }}
            >
              {SWATCHES.map((s) => {
                const label = accentPresetLabel(t, s.n);
                return (
                  <AccentSwatch
                    key={s.n}
                    testID={`chip-accent-${s.n.toLowerCase()}`}
                    color={s.c}
                    label={label}
                    selected={accentHex.toLowerCase() === s.c.toLowerCase()}
                    accessibilityLabel={t("mobile:self.preferences.accentA11y", {
                      name: label,
                    })}
                    onPress={() => setAccent(s.c)}
                  />
                );
              })}
            </ChoiceGrid>
          </Group>
        </View>

        {/* #1944: one row; the list is its own page so it never pushes the rest down. */}
        <View onLayout={sectionLayout("language")}>
          <Group>
            <ListRow
              testID="row-preferences-language"
              glyph={<Icon.globe size={22} color={semantic.text} />}
              name={t("language.heading")}
              value={languageOption(i18n.language)?.label}
              chevron
              onPress={() => router.push("/self/language")}
            />
          </Group>
        </View>

        <View onLayout={sectionLayout("behavior")}>
          <Group title={t("voice:settings.behaviorHeading")}>
            {BEHAVIOR_KEYS.map((b) => (
              <ToggleRow
                key={b.key}
                testID={`toggle-${b.key.replace(/_/g, "-")}`}
                label={behaviorLabel(t, b.key)}
                on={isBehaviorOn(b.key, b.defaultOn)}
                onToggle={() => toggleBehavior(b.key, b.defaultOn)}
              />
            ))}
            <ToggleRow
              testID="toggle-read-receipts"
              label={t("readReceipts.heading")}
              sub={t("mobile:self.preferences.readReceiptsSub")}
              on={sendReadReceipts}
              onToggle={() => update({ send_read_receipts: !sendReadReceipts })}
            />
          </Group>
        </View>

        <View onLayout={sectionLayout("linkPreviews")}>
          <LinkPreviewsSetting />
        </View>

        <View onLayout={sectionLayout("messageRetention")}>
          <MessageRetentionSetting />
        </View>

        <View onLayout={sectionLayout("notifications")} style={{ gap: space.xxxl }}>
          <Group title={t("notifications.heading")}>
            <NotificationsSetting />
          </Group>
          <ReactionNotificationsSetting />
          <NotificationContentSetting />
        </View>
      </ScrollView>
    </Screen>
  );
}
