import { useCallback, useEffect, useMemo, useState } from "react";
import { View } from "react-native";
import { useFocusEffect, useRouter } from "expo-router";
import { useTranslation } from "react-i18next";
import { FadeInAfterLoad } from "../../components/FadeInAfterLoad";
import {
  Screen,
  Header,
  IconButton,
  Body,
  Field,
  Button,
  Divider,
  Txt,
  EmptyState,
} from "../../components/ui";
import { ConversationRow } from "../../components/direct/ConversationRow";
import { RequestsRow } from "../../components/direct/RequestsRow";
import { VaultRow } from "../../components/direct/VaultRow";
import { conversationTime } from "../../components/direct/conversationTime";
import { Icon } from "../../components/icons";
import { semantic, space, layout } from "../../theme/tokens";
import { usePrefetchAvatars } from "../../components/UserAvatar";
import {
  useDMChannels,
  useDMRequests,
  useLastMessages,
  previewText,
  markConversationRead,
  usePrefetchConversation,
  usePeerVerificationMap,
} from "../../hooks/queries";
import { PeerShield, peerShieldLabel } from "../../components/PeerShield";
import { personName } from "../../lib/personName";
import { appStore } from "../../stores/appStore";
import { observer } from "mobx-react-lite";
import { OfflineNotice } from "../../components/OfflineNotice";
import { useLayoutClass } from "../../hooks/useLayoutClass";
import {
  TwoPane,
  DetailPlaceholder,
  DetailPane,
  PaneProvider,
  CenteredColumn,
} from "../../components/MasterDetail";
import { usePaneStack } from "../../components/pane/paneContext";
import { ChatView } from "../chat/[id]";
import { useThemeRerender } from "../../components/theme";

function Direct() {
  useThemeRerender();
  const router = useRouter();
  const prefetch = usePrefetchConversation();
  const { t } = useTranslation("mobile");
  const { data: dms = [], isLoading, isError } = useDMChannels();
  const { data: requests = [] } = useDMRequests();
  // The peer's shield on each row (#2481), the same flags as desktop's DM list.
  const verificationByPeer = usePeerVerificationMap();
  const setSelectedConversationId = appStore.setSelectedConversationId;
  const selectedConversationId = appStore.selectedConversationId;
  const unreadCounts = appStore.unreadCounts;
  const currentUserId = appStore.currentUser?.id;
  const isRegular = useLayoutClass() === "regular";
  // The right pane's page stack; another conversation starts it over.
  const pane = usePaneStack();
  const resetPane = pane.api.reset;
  useEffect(() => {
    resetPane();
  }, [selectedConversationId, resetPane]);
  const selectedDm = dms.find((d) => d.id === selectedConversationId);
  const selectedHandle = selectedDm?.user2_preferred_name || selectedDm?.user2_identifier || undefined;
  const [query, setQuery] = useState("");
  const needle = query.trim().toLowerCase();

  // One batched preview fetch for every row (#874/#936).
  const dmIds = useMemo(() => dms.map((d) => d.id), [dms]);
  const { data: lastMessages = {} } = useLastMessages(dmIds);

  // Display names (#1971) arrive with the list itself (#2085), so a row is named once.
  const rowName = useCallback(
    (d: (typeof dms)[number]) =>
      personName(
        { username: d.user2_identifier, preferred_name: d.user2_preferred_name },
        t("dms:profile.fallbackName"),
        { at: false },
      ),
    [t],
  );

  // Warm every row's picture before it scrolls into view.
  usePrefetchAvatars(
    dms.flatMap((d) => (d.user2_id ? [{ userId: d.user2_id, key: d.user2_avatar_url }] : [])),
    layout.touchMin,
  );

  const shown = useMemo(() => {
    if (!needle) {
      return dms;
    }
    return dms.filter((d) => {
      const preview = previewText(lastMessages[d.id]) ?? "";
      return (
        d.user2_identifier.toLowerCase().includes(needle) ||
        rowName(d).name.toLowerCase().includes(needle) ||
        preview.toLowerCase().includes(needle)
      );
    });
  }, [dms, lastMessages, needle, rowName]);

  // On compact, this list means nothing is open: clear the selection so realtime counts unread again.
  useFocusEffect(
    useCallback(() => {
      if (!isRegular) {
        appStore.setSelectedConversationId(null);
      }
    }, [isRegular]),
  );

  const openNew = () => router.push("/dm/new");

  const listColumn = (
    <>
      <Header
        variant="large"
        title={t("tabs.direct")}
        actions={
          // Touch-down (#1529).
          <IconButton
            testID="btn-new-dm"
            pressIn
            filled
            accessibilityLabel={t("direct.newMessage")}
            icon={<Icon.pencil size={20} color={semantic.text} />}
            onPress={openNew}
          />
        }
      />
      <OfflineNotice />
      {dms.length > 0 ? (
        <View style={{ paddingHorizontal: space.xxl, paddingBottom: space.lg }}>
          <Field
            testID="input-dm-search"
            accessibilityLabel={t("direct.searchLabel")}
            placeholder={t("direct.searchLabel")}
            value={query}
            onChangeText={setQuery}
            returnKeyType="search"
            icon={<Icon.search size={18} color={semantic.muted} />}
          />
        </View>
      ) : null}
      {/* Rows share the search field's edges (#2087). */}
      <Body contentContainerStyle={{ paddingHorizontal: space.xxl, gap: 2 }}>
        {/* The Vault (#1316) heads the list; hidden while searching. */}
        {!needle ? (
          <>
            <VaultRow onPress={() => router.push("/vault")} />
            <Divider style={{ marginVertical: space.sm }} />
          </>
        ) : null}
        {requests.length > 0 ? (
          <>
            <RequestsRow
              testID="row-dm-requests"
              count={requests.length}
              onPress={() => router.push("/dm/requests")}
            />
            <Divider style={{ marginVertical: space.sm }} />
          </>
        ) : null}
        {isLoading ? (
          <Txt
            variant="secondary"
            style={{ paddingHorizontal: space.lg, paddingTop: space.lg }}
          >
            {t("direct.loading")}
          </Txt>
        ) : null}
        {isError ? (
          <Txt
            variant="secondary"
            style={{ paddingHorizontal: space.lg, paddingTop: space.lg }}
          >
            {t("direct.loadFailed")}
          </Txt>
        ) : null}
        {/* Fades in where the loading line was (#2125). */}
        <FadeInAfterLoad loading={isLoading} style={{ gap: 2 }}>
        {!isError && dms.length === 0 ? (
          <EmptyState
            testID="direct-empty"
            icon="messageCircle"
            action={
              <Button
                testID="btn-new-dm-empty"
                variant="primary"
                icon={<Icon.pencil size={18} color={semantic.onAccent} />}
                onPress={openNew}
              >
                {t("direct.newMessage")}
              </Button>
            }
          >
            {t("direct.empty")}
          </EmptyState>
        ) : null}
        {needle && dms.length > 0 && shown.length === 0 ? (
          <Txt
            variant="secondary"
            style={{ paddingHorizontal: space.lg, paddingTop: space.lg }}
          >
            {t("direct.noMatches")}
          </Txt>
        ) : null}
        {shown.map((d) => {
          const label = rowName(d);
          const last = lastMessages[d.id];
          const preview = previewText(last);
          const unread = unreadCounts[d.id] ?? 0;
          const verification = d.user2_id ? verificationByPeer.get(d.user2_id) : undefined;
          return (
            <ConversationRow
              key={d.id}
              testID={`row-dm-${d.id}`}
              unreadTestID={`unread-${d.id}`}
              shield={<PeerShield flags={verification} testIDPrefix="icon-dm" id={d.id} />}
              shieldLabel={peerShieldLabel(verification, t)}
              name={label.name}
              nameIsHandle={label.isHandle}
              avatars={[{ label: label.name, userId: d.user2_id, avatarKey: d.user2_avatar_url }]}
              preview={preview}
              own={
                !!last && !!currentUserId && last.sender_id === currentUserId
              }
              time={last ? conversationTime(last.created_at) : null}
              unread={unread}
              selected={isRegular && selectedConversationId === d.id}
              onPressIn={() => prefetch(d.id, "dm")}
              onPress={() => {
                setSelectedConversationId(d.id);
                // Re-opening the shown conversation closes any page over it.
                resetPane();
                markConversationRead(d.id);
                if (!isRegular) {
                  router.push({
                    pathname: "/chat/[id]",
                    params: { id: d.id, kind: "dm", name: label.name },
                  });
                }
              }}
            />
          );
        })}
        </FadeInAfterLoad>
      </Body>
    </>
  );

  // Regular width: two-pane once there is something to pick; else one centred column.
  const hasList =
    dms.length > 0 || requests.length > 0 || !!selectedConversationId;
  let body: React.ReactNode = listColumn;
  if (isRegular && hasList) {
    body = (
      <PaneProvider pane={pane}>
        <TwoPane
          list={listColumn}
          detail={
            <DetailPane
              pane={pane}
              root={
                selectedConversationId ? (
                  <ChatView
                    conversationId={selectedConversationId}
                    kind="dm"
                    embedded
                    name={selectedHandle}
                  />
                ) : (
                  <DetailPlaceholder />
                )
              }
            />
          }
        />
      </PaneProvider>
    );
  } else if (isRegular) {
    body = <CenteredColumn>{listColumn}</CenteredColumn>;
  }

  return (
    <Screen testID="screen-direct" aboveTabBar wide>
      {body}
    </Screen>
  );
}

export default observer(Direct);
