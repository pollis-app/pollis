import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { shellOpen } from "../bridge";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormLead } from "../components/ui/FormLead";
import { FormActions } from "../components/ui/FormActions";
import { EmptyState } from "../components/ui/EmptyState";
import { ConfirmBlock } from "../components/ui/ConfirmBlock";
import { Button } from "../components/ui/Button";
import { LinkButton } from "../components/ui/LinkButton";
import { RadioList } from "../components/ui/RadioList";
import { LoadingSpinner } from "../components/ui/LoaderSpinner";
import { DiscordPreviewForm } from "../components/DiscordBridge/DiscordPreviewForm";
import { DiscordConfiguredSummary } from "../components/DiscordBridge/DiscordConfiguredSummary";
import { useBotGroup } from "../hooks/queries/useBots";
import {
  useApplyDiscordBridge,
  useBeginDiscordBridge,
  useDiscordBridgePreview,
  useDiscordBridgeStatus,
  useDiscordBridgeWake,
  useResetDiscordBridge,
  useUnlinkDiscordBridge,
} from "../hooks/queries/useDiscordBridge";
import {
  DISCORD_BRIDGE_DOCS_URL,
  autoOpenKey,
  discordErrorKind,
  discordSetupStep,
  needsStartOver,
  shouldAutoOpen,
} from "../utils/discordBridge";
import { errorMessage } from "../utils/errorMessage";
import type { DiscordBridgeApplyResult } from "../types";

/** Links whose Discord page this window already opened, so a remount never opens it twice. */
const openedLinks = new Set<string>();

/**
 * Group settings → Bring in a Discord server (#1180). A state machine over the bridge status and
 * the relay's preview: no bridge bot → add one; a bot → send the setup command; waiting for the
 * bot's answer; add the bot on Discord's page; choose channels and history; forwarding runs.
 * Admins only. Stop forwarding confirms in place, never in a dialog.
 */
export const DiscordBridgePage: React.FC = () => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { groupId } = useParams({ from: "/groups/$groupId/discord" });
  const { group, isAdmin, isLoading: groupLoading } = useBotGroup(groupId);
  const status = useDiscordBridgeStatus(groupId, isAdmin);
  const session = status.data?.session ?? null;
  const bot = status.data?.bot ?? null;
  useDiscordBridgeWake(groupId, session);

  const [reviewing, setReviewing] = useState(false);
  const [confirmingStop, setConfirmingStop] = useState(false);
  const [commandChannel, setCommandChannel] = useState<string | null>(null);
  const [lastApply, setLastApply] = useState<DiscordBridgeApplyResult | null>(null);
  const step = discordSetupStep(status.data, reviewing);

  const begin = useBeginDiscordBridge(groupId);
  const apply = useApplyDiscordBridge(groupId);
  const unlink = useUnlinkDiscordBridge(groupId);
  const reset = useResetDiscordBridge(groupId);
  const preview = useDiscordBridgePreview(groupId, isAdmin && (step === "preview" || step === "configured"));

  // Discord's page opens by itself once, when the bot's answer first arrives.
  useEffect(() => {
    if (session && shouldAutoOpen(session, openedLinks) && session.authorizeUrl) {
      openedLinks.add(autoOpenKey(session));
      void shellOpen(session.authorizeUrl);
    }
  }, [session]);

  if (groupLoading || !group) {
    return null;
  }

  const localizedErrors = {
    linkExpired: t("errors:core.discordLinkExpired"),
    linkNotFound: t("errors:core.discordLinkNotFound"),
  };
  const channelLabel = (id: string) => {
    const name = bot?.channels.find((c) => c.id === id)?.name;
    return name ? t("discord.channelName", { name }) : "";
  };

  const startOver = async () => {
    try {
      await reset.mutateAsync();
      setReviewing(false);
      setLastApply(null);
      setConfirmingStop(false);
    } catch {
      // Shown through `reset.isError` below.
    }
  };

  const startOverButton = (
    <Button
      variant="ghost"
      data-testid="discord-start-over"
      onClick={startOver}
      disabled={reset.isPending}
      isLoading={reset.isPending}
      loadingText={t("discord.startingOver")}
    >
      {t("discord.startOver")}
    </Button>
  );
  const resetError = reset.isError ? (
    <p data-testid="discord-reset-error" role="alert" className="text-secondary text-danger">
      {errorMessage(reset.error, t("discord.resetFailed"))}
    </p>
  ) : null;
  const learnMore = (
    <LinkButton size="meta" tone="muted" data-testid="discord-learn-more" onClick={() => void shellOpen(DISCORD_BRIDGE_DOCS_URL)}>
      {t("discord.learnMore")}
    </LinkButton>
  );

  let body: React.ReactNode;
  if (!isAdmin) {
    body = <EmptyState background={false} testId="discord-admin-only">{t("discord.adminOnly")}</EmptyState>;
  } else if (status.isError) {
    body = (
      <p data-testid="discord-error" role="alert" className="text-secondary text-danger">
        {errorMessage(status.error, t("discord.loadFailed"))}
      </p>
    );
  } else if (step === "loading") {
    body = <LoadingSpinner />;
  } else if (step === "noBot") {
    body = (
      <div className="flex flex-col gap-5" data-testid="discord-no-bot">
        <p className="text-body leading-relaxed text-muted">{t("discord.noBot.lead")}</p>
        <div>
          <Button
            data-testid="discord-add-bot"
            activateOn="press"
            onClick={() => navigate({ to: "/groups/$groupId/bots/new", params: { groupId } })}
          >
            {t("discord.noBot.addBot")}
          </Button>
        </div>
        {learnMore}
      </div>
    );
  } else if (step === "start" && bot) {
    const channelId = commandChannel ?? bot.channels[0]?.id ?? null;
    body = (
      <div className="flex flex-col gap-5" data-testid="discord-start">
        <FormLead title={t("discord.start.leadTitle")}>{t("discord.start.lead")}</FormLead>
        {bot.channels.length === 0 ? (
          <>
            <p data-testid="discord-bot-no-channels" className="text-body text-muted">
              {t("discord.start.noChannels")}
            </p>
            <div>
              <Button
                variant="secondary"
                data-testid="discord-open-bot"
                onClick={() =>
                  navigate({ to: "/groups/$groupId/bots/$botId", params: { groupId, botId: bot.userId } })
                }
              >
                {t("discord.start.openBot")}
              </Button>
            </div>
          </>
        ) : (
          <>
            {bot.channels.length > 1 && (
              <section className="flex flex-col gap-3">
                <h3 className="text-secondary text-muted">{t("discord.start.channelLabel")}</h3>
                <RadioList
                  aria-label={t("discord.start.channelLabel")}
                  data-testid="discord-command-channel"
                  value={channelId}
                  onChange={setCommandChannel}
                  options={bot.channels.map((c) => ({ value: c.id, label: t("discord.channelName", { name: c.name }) }))}
                />
              </section>
            )}
            {begin.isError && (
              <p data-testid="discord-begin-error" role="alert" className="text-secondary text-danger">
                {errorMessage(begin.error, t("discord.start.failed"))}
              </p>
            )}
            <FormActions>
              <Button
                data-testid="discord-begin"
                disabled={!channelId || begin.isPending}
                isLoading={begin.isPending}
                loadingText={t("discord.start.submitting")}
                onClick={() => {
                  if (channelId && !begin.isPending) {
                    begin.mutate(channelId);
                  }
                }}
              >
                {t("discord.start.submit")}
              </Button>
            </FormActions>
          </>
        )}
        {learnMore}
      </div>
    );
  } else if (step === "waiting" && session) {
    body = (
      <div className="flex flex-col gap-5" data-testid="discord-waiting">
        <div className="flex items-center gap-3">
          <LoadingSpinner />
          <h2 className="text-title text-fg">{t("discord.waiting.leadTitle")}</h2>
        </div>
        <p className="text-body leading-relaxed text-muted">
          {t("discord.waiting.lead", { channel: channelLabel(session.channelId) })}
        </p>
        {resetError}
        <FormActions>{startOverButton}</FormActions>
      </div>
    );
  } else if (step === "authorize" && session) {
    body = (
      <div className="flex flex-col gap-5" data-testid="discord-authorize">
        <FormLead title={t("discord.authorize.leadTitle")}>{t("discord.authorize.lead")}</FormLead>
        {resetError}
        <FormActions>
          <Button data-testid="discord-added" activateOn="press" onClick={() => setReviewing(true)}>
            {t("discord.authorize.done")}
          </Button>
          <Button
            variant="secondary"
            data-testid="discord-open-again"
            disabled={!session.authorizeUrl}
            onClick={() => {
              if (session.authorizeUrl) {
                void shellOpen(session.authorizeUrl);
              }
            }}
          >
            {t("discord.authorize.openAgain")}
          </Button>
          {startOverButton}
        </FormActions>
      </div>
    );
  } else if (step === "preview" && session) {
    const editing = session.state === "configured";
    const kind = preview.isError ? discordErrorKind(preview.error, localizedErrors) : null;
    if (preview.isError) {
      body = (
        <div className="flex flex-col gap-5" data-testid="discord-preview-error">
          <p role="alert" className="text-secondary text-danger">
            {errorMessage(preview.error, t("discord.preview.failed"))}
          </p>
          {resetError}
          <FormActions>
            {needsStartOver(kind) ? null : (
              <Button
                data-testid="discord-check-again"
                isLoading={preview.isFetching}
                loadingText={t("discord.preview.checking")}
                disabled={preview.isFetching}
                onClick={() => void preview.refetch()}
              >
                {t("discord.preview.checkAgain")}
              </Button>
            )}
            {startOverButton}
          </FormActions>
        </div>
      );
    } else if (!preview.data) {
      body = <LoadingSpinner />;
    } else if (preview.data.status === "pending") {
      body = (
        <div className="flex flex-col gap-5" data-testid="discord-preview-pending">
          <FormLead title={t("discord.preview.waitingTitle")}>{t("discord.preview.waitingLead")}</FormLead>
          {resetError}
          <FormActions>
            <Button
              data-testid="discord-check-again"
              isLoading={preview.isFetching}
              loadingText={t("discord.preview.checking")}
              disabled={preview.isFetching}
              onClick={() => void preview.refetch()}
            >
              {t("discord.preview.checkAgain")}
            </Button>
            <Button
              variant="secondary"
              data-testid="discord-open-again"
              disabled={!session.authorizeUrl}
              onClick={() => {
                if (session.authorizeUrl) {
                  void shellOpen(session.authorizeUrl);
                }
              }}
            >
              {t("discord.authorize.openAgain")}
            </Button>
            {startOverButton}
          </FormActions>
        </div>
      );
    } else {
      body = (
        <DiscordPreviewForm
          key={preview.data.guild?.id ?? "guild"}
          preview={preview.data}
          editing={editing}
          isPending={apply.isPending}
          error={apply.isError ? errorMessage(apply.error, t("discord.preview.applyFailed")) : null}
          onApply={(input) => {
            apply.mutate(input, {
              onSuccess: (result) => {
                setLastApply(result);
                setReviewing(false);
              },
            });
          }}
          cancel={
            editing
              ? {
                  testId: "discord-change-cancel",
                  disabled: apply.isPending,
                  onClick: () => {
                    apply.reset();
                    setReviewing(false);
                  },
                }
              : undefined
          }
        />
      );
    }
  } else if (step === "configured" && session) {
    const guildName = session.guildName ?? preview.data?.guild?.name ?? "";
    body = (
      <div className="flex flex-col gap-8">
        <DiscordConfiguredSummary guildName={guildName} preview={preview.data ?? null} />
        {lastApply && lastApply.failures.length > 0 && (
          <ul className="flex flex-col gap-1" data-testid="discord-apply-failures">
            {lastApply.failures.map((f) => (
              <li key={`${f.kind}:${f.name}`} className="text-secondary text-danger">
                {t("discord.preview.failure", { name: f.name, error: f.error })}
              </li>
            ))}
          </ul>
        )}
        {confirmingStop ? (
          <ConfirmBlock
            testId="discord-stop-confirm"
            question={t("discord.configured.stopQuestion", { name: guildName })}
            consequence={t("discord.configured.stopConsequence")}
            error={unlink.isError ? errorMessage(unlink.error, t("discord.configured.stopFailed")) : null}
            errorTestId="discord-stop-error"
            confirmTestId="discord-stop-submit"
            confirmLabel={t("discord.configured.stop")}
            pendingLabel={t("discord.configured.stopping")}
            isPending={unlink.isPending}
            onConfirm={() => {
              unlink.mutate(undefined, {
                onSuccess: () => {
                  setConfirmingStop(false);
                  setLastApply(null);
                },
              });
            }}
            cancel={{
              testId: "discord-stop-cancel",
              disabled: unlink.isPending,
              onClick: () => {
                unlink.reset();
                setConfirmingStop(false);
              },
            }}
          />
        ) : (
          <>
            {resetError}
            <FormActions>
              <Button variant="secondary" data-testid="discord-change" activateOn="press" onClick={() => setReviewing(true)}>
                {t("discord.configured.change")}
              </Button>
              <Button
                variant="danger"
                data-testid="discord-stop"
                onClick={() => {
                  unlink.reset();
                  setConfirmingStop(true);
                }}
              >
                {t("discord.configured.stop")}
              </Button>
              {startOverButton}
            </FormActions>
          </>
        )}
      </div>
    );
  }

  return (
    <PageShell title={t("discord.pageTitle", { group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="discord-page">
        {body}
      </PageColumn>
    </PageShell>
  );
};
