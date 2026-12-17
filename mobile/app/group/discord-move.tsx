import { useState } from "react";
import { useTranslation } from "react-i18next";
import * as Clipboard from "expo-clipboard";
import { ActivityIndicator, View } from "react-native";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, Button } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { Text } from "../../components/Text";
import { MoveProgressCard, errorText } from "../../components/move/MoveProgressCard";
import { MoveReviewForm } from "../../components/move/MoveReviewForm";
import { MoveFinishedCard } from "../../components/move/MoveFinishedCard";
import { Icon } from "../../components/icons";
import { semantic, type as ty, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useGroupChannels } from "../../hooks/queries";
import {
  useBeginDiscordMove,
  useConfigureDiscordMove,
  useDiscordMovePreview,
  useDiscordMoveStatus,
  useMoveLinkWatch,
  useUndoDiscordMove,
  authorizeUrlFor,
} from "../../hooks/queries/useDiscordMove";
import { moveStep } from "../../lib/discordMove";
import { useThemeRerender } from "../../components/theme";

/**
 * Bring in history → Discord (#1180), one page that follows the move's state: begin (Discord's
 * "Add to server" page opens where the phone opens links, the Discord app or the browser, #2545),
 * waiting on Discord (with Copy link; the status says when it is done), the review of the channel
 * matches, the live progress card, and the finished move.
 */
function DiscordMoveScreen() {
  useThemeRerender();
  const { t } = useTranslation("import");
  const router = useNav();
  const { groupId } = useRouteParams<{ groupId?: string }>();
  const gid = groupId ?? null;
  const { group, iAmAdmin } = useGroupAccess(gid);
  const status = useDiscordMoveStatus(gid);
  const step = moveStep(status.data);
  const begin = useBeginDiscordMove(gid);
  const cancel = useUndoDiscordMove(gid);
  const configure = useConfigureDiscordMove(gid);
  const preview = useDiscordMovePreview(gid, iAmAdmin && step === "review");
  const link = useMoveLinkWatch(gid, status);
  const [copied, setCopied] = useState<"copied" | "failed" | null>(null);
  const { data: channels = [] } = useGroupChannels(gid);

  // Copy link: the address this device last opened, else a fresh one (a page reopened later).
  const copyLink = async () => {
    setCopied(null);
    try {
      const url = authorizeUrlFor(gid) ?? (await begin.mutateAsync({ open: false }));
      setCopied((await Clipboard.setStringAsync(url)) ? "copied" : "failed");
    } catch {
      setCopied("failed");
    }
  };
  const textChannels = channels.filter((c) => c.channel_type !== "voice").map((c) => ({ id: c.id, name: c.name }));

  const beginButton = (label: string, testID: string, variant: "primary" | "secondary") => (
    <Button
      full
      variant={variant}
      testID={testID}
      loading={begin.isPending}
      disabled={begin.isPending || !gid}
      onPress={() => {
        link.clear();
        setCopied(null);
        begin.mutate({});
      }}
    >
      {begin.isPending ? t("move.discord.beginning") : label}
    </Button>
  );
  const beginError = begin.isError ? (
    <ErrorText testID="text-move-begin-failed">{errorText(begin.error, t("move.discord.beginFailed"))}</ErrorText>
  ) : null;

  let body: React.ReactNode;
  if (status.isError) {
    body = (
      <View style={{ gap: space.lg }}>
        <ErrorText testID="text-move-load-failed">{errorText(status.error, t("move.loadFailed"))}</ErrorText>
        <Button full testID="btn-move-retry" onPress={() => void status.refetch()}>
          {t("move.review.tryAgain")}
        </Button>
      </View>
    );
  } else if (step === "loading") {
    body = <ActivityIndicator color={semantic.accent} />;
  } else if (step === "progress" && status.data) {
    body = <MoveProgressCard groupId={gid ?? ""} status={status.data} isAdmin={iAmAdmin} />;
  } else if (step === "finished" && status.data) {
    body = <MoveFinishedCard status={status.data} />;
  } else if (!iAmAdmin) {
    body = <Hint>{t("move.adminOnly")}</Hint>;
  } else if (step === "start") {
    body = (
      <View style={{ gap: space.lg }} testID="move-start">
        <Text style={ty.heading}>{t("move.discord.introTitle")}</Text>
        <Hint>{t("move.discord.intro")}</Hint>
        <Hint>{t("move.discord.introNote")}</Hint>
        {beginError}
        {beginButton(t("move.discord.begin"), "btn-move-begin", "primary")}
      </View>
    );
  } else if (step === "linking") {
    body = (
      <View style={{ gap: space.lg }} testID="move-linking">
        <View style={{ flexDirection: "row", alignItems: "center", gap: space.md }}>
          {begin.isPending ? <ActivityIndicator color={semantic.accent} /> : null}
          <Text style={[ty.heading, { flex: 1 }]}>{t("move.linking.title")}</Text>
        </View>
        <Hint>{t("move.linking.lead")}</Hint>
        {link.error !== null ? (
          <ErrorText testID="text-move-link-failed">{link.error || t("move.linking.failed")}</ErrorText>
        ) : null}
        {beginError}
        {beginButton(t("move.linking.openAgain"), "btn-move-open-again", "primary")}
        <Button
          full
          variant="secondary"
          testID="btn-move-copy-link"
          icon={<Icon.copy size={20} />}
          disabled={begin.isPending}
          onPress={() => void copyLink()}
        >
          {t("move.link.copy")}
        </Button>
        {copied === "copied" ? (
          <View testID="text-move-link-copied">
            <Hint>{t("move.link.copied")}</Hint>
          </View>
        ) : null}
        {copied === "failed" ? <ErrorText testID="text-move-link-copy-failed">{t("move.link.copyFailed")}</ErrorText> : null}
        <Button
          full
          variant="subtle"
          testID="btn-move-cancel"
          loading={cancel.isPending}
          disabled={cancel.isPending || begin.isPending}
          onPress={() => cancel.mutate()}
        >
          {cancel.isPending ? t("move.linking.cancelling") : t("move.linking.cancel")}
        </Button>
      </View>
    );
  } else if (step === "review") {
    if (preview.isError) {
      body = (
        <View style={{ gap: space.lg }}>
          <ErrorText testID="text-move-preview-failed">{errorText(preview.error, t("move.review.loadFailed"))}</ErrorText>
          <Button
            full
            testID="btn-move-preview-retry"
            loading={preview.isFetching}
            disabled={preview.isFetching}
            onPress={() => void preview.refetch()}
          >
            {t("move.review.tryAgain")}
          </Button>
        </View>
      );
    } else if (!preview.data) {
      body = <ActivityIndicator color={semantic.accent} />;
    } else {
      body = (
        <MoveReviewForm
          key={preview.data.server.id}
          preview={preview.data}
          pollisChannels={textChannels}
          isPending={configure.isPending}
          error={configure.isError ? errorText(configure.error, t("move.review.failed")) : null}
          onStart={(mapping) => configure.mutate(mapping)}
        />
      );
    }
  }

  return (
    <Screen testID="screen-group-discord-move" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("move.discord.windowTitle")} subtitle={group?.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>{body}</Body>
    </Screen>
  );
}

export default observer(DiscordMoveScreen);
