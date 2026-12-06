import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, Button, Card, Group, ListRow, SectionTitle } from "../../components/ui";
import { RadioRow } from "../../components/RadioRow";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { DiscordPreviewForm } from "../../components/discord/DiscordPreviewForm";
import { Text } from "../../components/Text";
import { Icon } from "../../components/icons";
import { semantic, type as ty, space } from "../../theme/tokens";
import { useBotRoute } from "../../hooks/useBotRoute";
import {
  useApplyDiscordBridge,
  useBeginDiscordBridge,
  useDiscordBridgePreview,
  useDiscordBridgeStatus,
  useDiscordBridgeWake,
  useResetDiscordBridge,
  useUnlinkDiscordBridge,
} from "../../hooks/queries";
import {
  DISCORD_BRIDGE_DOCS_URL,
  autoOpenKey,
  discordErrorKind,
  discordSetupStep,
  needsStartOver,
  shouldAutoOpen,
  type DiscordBridgeApplyResult,
} from "../../lib/discordBridge";
import { openInBrowser } from "../../lib/openLink";
import { activeLocale } from "../../i18n";
import { haptic } from "../../lib/haptics";
import { useThemeRerender } from "../../components/theme";

/** Links whose Discord page this app already opened, so a remount never opens it twice. */
const openedLinks = new Set<string>();

function errorText(err: unknown, fallback: string): string {
  return (err as Error | null)?.message || fallback;
}

/**
 * Group settings → Bring in a Discord server (#1180), desktop's `DiscordBridgePage` in native
 * patterns. A state machine over the bridge status and the relay's preview (`lib/discordBridge.ts`):
 * no bridge bot → add one; send the setup command; wait for the bot's answer; add the bot on
 * Discord's page; choose channels and history; forwarding runs. Stop forwarding is a tap-again row.
 */
function DiscordBridgeScreen() {
  useThemeRerender();
  const { t } = useTranslation("channels");
  const { router, gid, group, iAmAdmin } = useBotRoute();
  const status = useDiscordBridgeStatus(gid, iAmAdmin);
  const session = status.data?.session ?? null;
  const bot = status.data?.bot ?? null;
  useDiscordBridgeWake(gid, session);

  const [reviewing, setReviewing] = useState(false);
  const [confirmStop, setConfirmStop] = useState(false);
  const [commandChannel, setCommandChannel] = useState<string | null>(null);
  const [lastApply, setLastApply] = useState<DiscordBridgeApplyResult | null>(null);
  const step = discordSetupStep(status.data, reviewing);

  const begin = useBeginDiscordBridge(gid);
  const apply = useApplyDiscordBridge(gid);
  const unlink = useUnlinkDiscordBridge(gid);
  const reset = useResetDiscordBridge(gid);
  const preview = useDiscordBridgePreview(gid, iAmAdmin && (step === "preview" || step === "configured"));

  // Discord's page opens by itself once, when the bot's answer first arrives.
  useEffect(() => {
    if (session && shouldAutoOpen(session, openedLinks) && session.authorizeUrl) {
      openedLinks.add(autoOpenKey(session));
      openInBrowser(session.authorizeUrl);
    }
  }, [session]);

  const channelLabel = (id: string) => {
    const name = bot?.channels.find((c) => c.id === id)?.name;
    return name ? t("discord.channelName", { name }) : "";
  };
  const startOver = () => {
    reset.mutate(undefined, {
      onSuccess: () => {
        setReviewing(false);
        setLastApply(null);
        setConfirmStop(false);
      },
    });
  };
  const onStop = () => {
    if (!confirmStop) {
      haptic("confirmArm");
      setConfirmStop(true);
      return;
    }
    unlink.mutate(undefined, {
      onSuccess: () => {
        setConfirmStop(false);
        setLastApply(null);
      },
    });
  };
  const openDiscord = () => {
    if (session?.authorizeUrl) {
      openInBrowser(session.authorizeUrl);
    }
  };

  const startOverButton = (
    <Button
      full
      variant="subtle"
      testID="btn-discord-start-over"
      loading={reset.isPending}
      disabled={reset.isPending}
      onPress={startOver}
    >
      {reset.isPending ? t("discord.startingOver") : t("discord.startOver")}
    </Button>
  );
  const resetError = reset.isError ? (
    <ErrorText testID="text-discord-reset-failed">{errorText(reset.error, t("discord.resetFailed"))}</ErrorText>
  ) : null;
  const learnMore = (
    <Button
      full
      variant="subtle"
      testID="btn-discord-learn-more"
      iconRight={<Icon.external size={16} color={semantic.dim} />}
      onPress={() => openInBrowser(DISCORD_BRIDGE_DOCS_URL)}
    >
      {t("discord.learnMore")}
    </Button>
  );

  let body: React.ReactNode;
  if (!iAmAdmin) {
    body = <Hint>{t("discord.adminOnly")}</Hint>;
  } else if (status.isError) {
    body = <ErrorText testID="text-discord-load-failed">{errorText(status.error, t("discord.loadFailed"))}</ErrorText>;
  } else if (step === "loading") {
    body = <ActivityIndicator color={semantic.accent} />;
  } else if (step === "noBot") {
    body = (
      <View style={{ gap: space.lg }} testID="discord-no-bot">
        <Hint>{t("discord.noBot.lead")}</Hint>
        <Button
          full
          variant="primary"
          testID="btn-discord-add-bot"
          icon={<Icon.plus size={16} />}
          disabled={!gid}
          onPress={() => (gid ? router.push({ pathname: "/group/add-bot", params: { groupId: gid } }) : undefined)}
        >
          {t("discord.noBot.addBot")}
        </Button>
        {learnMore}
      </View>
    );
  } else if (step === "start" && bot) {
    const channelId = commandChannel ?? bot.channels[0]?.id ?? null;
    body = (
      <View style={{ gap: space.lg }} testID="discord-start">
        <Text style={ty.heading}>{t("discord.start.leadTitle")}</Text>
        <Hint>{t("discord.start.lead")}</Hint>
        {bot.channels.length === 0 ? (
          <>
            <Hint>{t("discord.start.noChannels")}</Hint>
            <Group>
              <ListRow
                testID="row-discord-open-bot"
                glyph={<Icon.bot size={20} color={semantic.dim} />}
                name={t("discord.start.openBot")}
                chevron
                onPress={() =>
                  gid ? router.push({ pathname: "/group/bot", params: { groupId: gid, botId: bot.userId } }) : undefined
                }
              />
            </Group>
          </>
        ) : (
          <>
            {bot.channels.length > 1 ? (
              <>
                <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md }}>
                  {t("discord.start.channelLabel")}
                </SectionTitle>
                <View accessibilityRole="radiogroup">
                  <Group>
                    {bot.channels.map((c) => (
                      <RadioRow
                        key={c.id}
                        testID={`radio-discord-command-channel-${c.id}`}
                        label={t("discord.channelName", { name: c.name })}
                        selected={channelId === c.id}
                        disabled={begin.isPending}
                        onPress={() => setCommandChannel(c.id)}
                      />
                    ))}
                  </Group>
                </View>
              </>
            ) : null}
            {begin.isError ? (
              <ErrorText testID="text-discord-begin-failed">{errorText(begin.error, t("discord.start.failed"))}</ErrorText>
            ) : null}
            <Button
              full
              variant="primary"
              testID="btn-discord-begin"
              loading={begin.isPending}
              disabled={!channelId || begin.isPending}
              onPress={() => {
                if (channelId && !begin.isPending) {
                  begin.mutate(channelId);
                }
              }}
            >
              {begin.isPending ? t("discord.start.submitting") : t("discord.start.submit")}
            </Button>
          </>
        )}
        {learnMore}
      </View>
    );
  } else if (step === "waiting" && session) {
    body = (
      <View style={{ gap: space.lg }} testID="discord-waiting">
        <View style={{ flexDirection: "row", alignItems: "center", gap: space.md }}>
          <ActivityIndicator color={semantic.accent} />
          <Text style={[ty.heading, { flex: 1 }]}>{t("discord.waiting.leadTitle")}</Text>
        </View>
        <Hint>{t("discord.waiting.lead", { channel: channelLabel(session.channelId) })}</Hint>
        {resetError}
        {startOverButton}
      </View>
    );
  } else if (step === "authorize" && session) {
    body = (
      <View style={{ gap: space.lg }} testID="discord-authorize">
        <Text style={ty.heading}>{t("discord.authorize.leadTitle")}</Text>
        <Hint>{t("discord.authorize.lead")}</Hint>
        {resetError}
        <Button full variant="primary" testID="btn-discord-added" onPress={() => setReviewing(true)}>
          {t("discord.authorize.done")}
        </Button>
        <Button full testID="btn-discord-open-again" disabled={!session.authorizeUrl} onPress={openDiscord}>
          {t("discord.authorize.openAgain")}
        </Button>
        {startOverButton}
      </View>
    );
  } else if (step === "preview" && session) {
    const editing = session.state === "configured";
    if (preview.isError) {
      const kind = discordErrorKind(preview.error, {
        linkExpired: t("errors:core.discordLinkExpired"),
        linkNotFound: t("errors:core.discordLinkNotFound"),
      });
      body = (
        <View style={{ gap: space.lg }} testID="discord-preview-error">
          <ErrorText>{errorText(preview.error, t("discord.preview.failed"))}</ErrorText>
          {resetError}
          {needsStartOver(kind) ? null : (
            <Button
              full
              variant="primary"
              testID="btn-discord-check-again"
              loading={preview.isFetching}
              disabled={preview.isFetching}
              onPress={() => void preview.refetch()}
            >
              {preview.isFetching ? t("discord.preview.checking") : t("discord.preview.checkAgain")}
            </Button>
          )}
          {startOverButton}
        </View>
      );
    } else if (!preview.data) {
      body = <ActivityIndicator color={semantic.accent} />;
    } else if (preview.data.status === "pending") {
      body = (
        <View style={{ gap: space.lg }} testID="discord-preview-pending">
          <Text style={ty.heading}>{t("discord.preview.waitingTitle")}</Text>
          <Hint>{t("discord.preview.waitingLead")}</Hint>
          {resetError}
          <Button
            full
            variant="primary"
            testID="btn-discord-check-again"
            loading={preview.isFetching}
            disabled={preview.isFetching}
            onPress={() => void preview.refetch()}
          >
            {preview.isFetching ? t("discord.preview.checking") : t("discord.preview.checkAgain")}
          </Button>
          <Button full testID="btn-discord-open-again" disabled={!session.authorizeUrl} onPress={openDiscord}>
            {t("discord.authorize.openAgain")}
          </Button>
          {startOverButton}
        </View>
      );
    } else {
      body = (
        <DiscordPreviewForm
          key={preview.data.guild?.id ?? "guild"}
          preview={preview.data}
          editing={editing}
          isPending={apply.isPending}
          error={apply.isError ? errorText(apply.error, t("discord.preview.applyFailed")) : null}
          onApply={(input) =>
            apply.mutate(input, {
              onSuccess: (result) => {
                setLastApply(result);
                setReviewing(false);
              },
            })
          }
          onCancel={
            editing
              ? () => {
                  apply.reset();
                  setReviewing(false);
                }
              : undefined
          }
        />
      );
    }
  } else if (step === "configured" && session) {
    const guildName = session.guildName ?? preview.data?.guild?.name ?? "";
    const forwarded = preview.data?.channels.filter((c) => c.selected) ?? [];
    const backfill = preview.data?.backfill ?? null;
    let history = t("discord.configured.historyAll");
    if (backfill?.mode === "none") {
      history = t("discord.configured.historyNone");
    } else if (backfill?.mode === "since") {
      const date = new Date(backfill.sinceMs).toLocaleDateString(activeLocale(), { dateStyle: "medium" });
      history = t("discord.configured.historySince", { date });
    }
    body = (
      <View style={{ gap: space.lg }} testID="discord-configured">
        <Card style={{ gap: space.md }}>
          <Text style={ty.heading}>{t("discord.configured.leadTitle", { name: guildName })}</Text>
          <Text style={ty.secondary}>{t("discord.configured.lead")}</Text>
        </Card>
        {preview.data ? (
          <>
            <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md }}>
              {t("discord.configured.channelsHeading")}
            </SectionTitle>
            <Group>
              {forwarded.map((c) => (
                <ListRow
                  key={c.discordChannelId}
                  testID={`row-discord-forwarded-${c.discordChannelId}`}
                  glyph={<Icon.hash size={18} color={semantic.dim} />}
                  name={c.name}
                />
              ))}
            </Group>
            <Hint>{history}</Hint>
          </>
        ) : null}
        {lastApply && lastApply.failures.length > 0
          ? lastApply.failures.map((f) => (
              <ErrorText key={`${f.kind}:${f.name}`}>
                {t("discord.preview.failure", { name: f.name, error: f.error })}
              </ErrorText>
            ))
          : null}
        <Button full testID="btn-discord-change" onPress={() => setReviewing(true)}>
          {t("discord.configured.change")}
        </Button>
        {resetError}
        {startOverButton}
        {/* Stop forwarding: destructive, apart, two taps. */}
        <View style={{ paddingTop: space.xxxl, gap: space.sm }}>
          <Group>
            <ListRow
              testID="btn-discord-stop"
              glyph={<Icon.logOut size={20} color={semantic.danger} />}
              name={
                unlink.isPending
                  ? t("discord.configured.stopping")
                  : confirmStop
                    ? t("discord.configured.stopConfirm", { name: guildName })
                    : t("discord.configured.stop")
              }
              nameStyle={{ color: semantic.danger }}
              sub={t("discord.configured.stopConsequence")}
              disabled={unlink.isPending}
              onPress={onStop}
            />
          </Group>
          {unlink.isError ? (
            <ErrorText testID="text-discord-stop-failed">{errorText(unlink.error, t("discord.configured.stopFailed"))}</ErrorText>
          ) : null}
        </View>
      </View>
    );
  }

  return (
    <Screen testID="screen-group-discord" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("group.discord")} subtitle={group?.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>{body}</Body>
    </Screen>
  );
}

export default observer(DiscordBridgeScreen);
