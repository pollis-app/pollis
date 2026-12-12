import { joinList } from "../../i18n/list";
import { useCallback, useEffect, useRef, useState } from "react";
import { BackHandler, View, type TextInput } from "react-native";
import { Text } from "../../components/Text";
import { useFocusEffect, useLocalSearchParams, useRouter } from "expo-router";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import {
  Screen,
  Header,
  Body,
  Group,
  ListRow,
  Field,
  IconButton,
  Button,
} from "../../components/ui";
import { GlobalSearchResults } from "../../components/search/GlobalSearchResults";
import { Icon } from "../../components/icons";
import { ProfileCard } from "../../components/self/ProfileCard";
import { accentDisplayName } from "../../components/self/accentName";
import { useNotificationPermission } from "../../components/self/useNotificationPermission";
import { useSignOutSheet } from "../../components/self/SignOutSheet";
import { VersionRow, UpdateRow } from "../../components/self/BuildRows";
import { useTheme } from "../../components/theme";
import { semantic, type as ty, fonts, space } from "../../theme/tokens";
import { languageOption } from "../../i18n/languages";
import { useUserProfile, useLogout, useUserDevices } from "../../hooks/queries";
import { autoLockLabel, useAutoLockMinutes, useLockNow } from "../../lib/autolock";
import { appStore } from "../../stores/appStore";
import { onTabReselect } from "../../lib/tabReselect";

const GLYPH = 22;

function Self() {
  const { t, i18n } = useTranslation("mobile");
  const router = useRouter();
  const { accentHex } = useTheme();
  const currentUser = appStore.currentUser;
  const { data: profile } = useUserProfile();
  const { data: devices } = useUserDevices();
  const logout = useLogout();
  const { info: notif } = useNotificationPermission();
  const { minutes: autoLockMinutes } = useAutoLockMinutes();
  const lockNow = useLockNow();

  // Global search at the top of Self (#1550): the menu swaps for results in place.
  // `searchGroup` (#1972): "Search <group>" scopes the search to that group.
  const params = useLocalSearchParams<{ search?: string; searchGroup?: string }>();
  const searchRef = useRef<TextInput>(null);
  const [q, setQ] = useState("");
  const [userQuery, setUserQuery] = useState("");
  const [searchFocused, setSearchFocused] = useState(false);
  const [scopeGroupId, setScopeGroupId] = useState<string | null>(null);
  const searching = searchFocused || q.length > 0 || scopeGroupId !== null;
  const trimmed = q.trim();

  const endSearch = () => {
    setQ("");
    setUserQuery("");
    setSearchFocused(false);
    setScopeGroupId(null);
    searchRef.current?.blur();
  };

  useEffect(() => onTabReselect("self", endSearch), []);

  // Android back ends a search, only while Self is focused.
  useFocusEffect(
    useCallback(() => {
      if (!searching) {
        return undefined;
      }
      const sub = BackHandler.addEventListener("hardwareBackPress", () => {
        endSearch();
        return true;
      });
      return () => sub.remove();
    }, [searching]),
  );

  useEffect(() => {
    if (params.search) {
      setScopeGroupId(params.searchGroup ?? null);
      searchRef.current?.focus();
      router.setParams({ search: undefined, searchGroup: undefined });
    }
  }, [params.search, params.searchGroup, router]);

  const handle =
    profile?.username ?? currentUser?.username ?? t("mobile:user.fallbackHandle");
  const display = profile?.preferred_name || handle;

  const accentName = accentDisplayName(t, accentHex);
  const notifValue = notif
    ? notif.granted
      ? t("mobile:self.preferences.notificationsOn")
      : t("mobile:self.hub.off")
    : undefined;
  const languageLabel = languageOption(i18n.language)?.label;
  const autoLockValue = autoLockLabel(autoLockMinutes);
  const deviceValue = devices
    ? t("mobile:self.hub.deviceCount", { count: devices.length })
    : undefined;

  const signOutSheet = useSignOutSheet(() => logout.mutate());
  const onSignOut = () => {
    if (logout.isPending) {
      return;
    }
    signOutSheet.open();
  };

  const appearanceName = t("nav:sidebar.preferences");

  return (
    <Screen testID="screen-self" aboveTabBar>
      <Header variant="large" title={t("mobile:self.title")} />
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: space.xs,
          paddingHorizontal: space.xxl,
          paddingBottom: space.sm,
        }}
      >
        <Field
          ref={searchRef}
          testID="input-search"
          accessibilityLabel={t("search:page.title")}
          containerStyle={{ flex: 1 }}
          value={q}
          onChangeText={setQ}
          onFocus={() => setSearchFocused(true)}
          onBlur={() => setSearchFocused(false)}
          onSubmitEditing={() => {
            if (trimmed.length >= 2) {
              setUserQuery(trimmed);
            }
          }}
          returnKeyType="search"
          autoCorrect={false}
          placeholder={t("search.placeholder")}
          icon={<Icon.search size={18} color={semantic.muted} />}
          trailing={
            q.length > 0 ? (
              <IconButton
                testID="btn-search-clear"
                accessibilityLabel={t("search.clear")}
                tone="neutral"
                icon={<Icon.x size={18} />}
                onPress={endSearch}
                style={{ marginEnd: -space.md }}
              />
            ) : null
          }
        />
        {searching ? (
          <Button testID="btn-search-cancel" variant="subtle" onPress={endSearch}>
            {t("common:actions.cancel")}
          </Button>
        ) : null}
      </View>
      {searching ? (
        <GlobalSearchResults
          q={q}
          setQ={setQ}
          userQuery={userQuery}
          scopeGroupId={scopeGroupId}
          onClearScope={() => setScopeGroupId(null)}
        />
      ) : (
        <Body
          contentContainerStyle={{
            paddingHorizontal: space.xxl,
            paddingTop: 4,
            gap: space.xxxl,
          }}
        >
          <ProfileCard
            displayName={display}
            handle={handle}
            userId={appStore.currentUser?.id}
            avatarKey={profile ? profile.avatar_url ?? null : undefined}
            onEdit={() => router.push("/self/user-settings")}
          />

          {/* Same names and order as desktop's Account menu (#2086). The screen
              is already titled Account, so this group needs no heading. */}
          <Group>
            <ListRow
              testID="row-self-saved"
              glyph={<Icon.bookmark size={GLYPH} color={semantic.text} />}
              name={t("nav:sidebar.saved")}
              chevron
              onPress={() => router.push("/self/saved")}
            />
            <ListRow
              testID="row-self-user-settings"
              glyph={<Icon.user size={GLYPH} color={semantic.text} />}
              name={t("nav:sidebar.profile")}
              chevron
              onPress={() => router.push("/self/user-settings")}
            />
            {/* After Profile, as in desktop's Account menu (#1180). */}
            <ListRow
              testID="row-self-connected-accounts"
              glyph={<Icon.link size={GLYPH} color={semantic.text} />}
              name={t("import:move.accounts.pageTitle")}
              sub={t("mobile:move.accountsRowSub")}
              chevron
              onPress={() => router.push("/self/connected-accounts")}
            />
            <ListRow
              testID="row-self-aliases"
              glyph={<Icon.users size={GLYPH} color={semantic.text} />}
              name={t("settings:aliases.heading")}
              sub={t("settings:aliases.rowDescription")}
              chevron
              onPress={() => router.push("/self/aliases")}
            />
            <ListRow
              testID="row-self-security"
              glyph={<Icon.shield size={GLYPH} color={semantic.text} />}
              name={t("nav:sidebar.security")}
              value={deviceValue}
              chevron
              onPress={() => router.push("/self/security")}
            />
          </Group>

          <Group title={t("mobile:self.hub.appSection")}>
            <ListRow
              testID="row-self-preferences"
              glyph={<Icon.appearance size={GLYPH} color={semantic.text} />}
              name={appearanceName}
              accessibilityLabel={joinList(appearanceName, accentName)}
              end={
                <View style={{ flexDirection: "row", alignItems: "center", gap: space.xs }}>
                  <View
                    style={{
                      width: 14,
                      height: 14,
                      borderRadius: 7,
                      backgroundColor: semantic.accent,
                    }}
                  />
                  <Text numberOfLines={1} style={[ty.secondary, { color: semantic.muted }]}>
                    {accentName}
                  </Text>
                </View>
              }
              chevron
              onPress={() => router.push("/self/preferences")}
            />
            <ListRow
              testID="row-self-notifications"
              glyph={<Icon.bell size={GLYPH} color={semantic.text} />}
              name={t("settings:notifications.heading")}
              value={notifValue}
              chevron
              onPress={() =>
                router.push({
                  pathname: "/self/preferences",
                  params: { section: "notifications" },
                })
              }
            />
            <ListRow
              testID="row-self-language"
              glyph={<Icon.globe size={GLYPH} color={semantic.text} />}
              name={t("settings:language.heading")}
              value={languageLabel}
              chevron
              onPress={() =>
                router.push({
                  pathname: "/self/language",
                  params: { from: "self" },
                })
              }
            />
            <ListRow
              testID="row-self-autolock"
              glyph={<Icon.lock size={GLYPH} color={semantic.text} />}
              name={t("settings:security.autoLockHeading")}
              value={autoLockValue}
              chevron
              onPress={() =>
                router.push({
                  pathname: "/self/security",
                  params: { section: "autolock" },
                })
              }
            />
            <ListRow
              testID="row-self-diagnostics"
              glyph={<Icon.diagnostics size={GLYPH} color={semantic.text} />}
              name={t("settings:diagnostics.title")}
              chevron
              onPress={() => router.push("/self/diagnostics")}
            />
            <ListRow
              testID="row-self-open-source"
              glyph={<Icon.openSource size={GLYPH} color={semantic.text} />}
              name={t("settings:openSource.title")}
              chevron
              onPress={() => router.push("/self/open-source")}
            />
            <VersionRow />
            <UpdateRow />
          </Group>

          <Group>
            <ListRow
              testID="btn-lock-now"
              glyph={<Icon.lockKeyhole size={GLYPH} color={semantic.text} />}
              name={t("mobile:self.security.lockNow")}
              accessibilityHint={t("mobile:self.security.lockNowSub")}
              onPress={() => void lockNow()}
            />
            <ListRow
              testID="btn-sign-out"
              glyph={<Icon.logOut size={GLYPH} color={semantic.text} />}
              name={
                logout.isPending
                  ? t("mobile:self.hub.signingOut")
                  : t("mobile:self.hub.signOut")
              }
              nameStyle={{ fontFamily: fonts.semibold }}
              disabled={logout.isPending}
              onPress={onSignOut}
            />
          </Group>
        </Body>
      )}
      {signOutSheet.sheet}
    </Screen>
  );
}

export default observer(Self);
