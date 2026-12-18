import React, { useState } from "react";
import { isSecretChannel } from "../utils/secretChannels";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormLead } from "../components/ui/FormLead";
import { FormActions } from "../components/ui/FormActions";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { LoadingSpinner } from "../components/ui/LoaderSpinner";
import { MoveSourceList } from "../components/Move/MoveSourceList";
import { MoveReview } from "../components/Move/MoveReview";
import { MoveProgress } from "../components/Move/MoveProgress";
import { DiscordWaitingActions } from "../components/Move/DiscordWaitingActions";
import { useBotGroup } from "../hooks/queries/useBots";
import {
  useBeginDiscordMove,
  useConfigureDiscordMove,
  useDiscordMovePreview,
  useDiscordMoveStatus,
  useMoveCompletion,
  checkMoveLink,
  useMoveAuthorizeUrl,
  useMoveSources,
  useUndoDiscordMove,
  useWatchMoveLink,
} from "../hooks/queries/useDiscordMove";
import { errorMessage } from "../utils/errorMessage";
import type { MoveSource } from "../types/discordMove";

/**
 * Group settings → Bring in history (#1180). The sources; for Discord, a state machine over the
 * move's status: start (Discord's page opens in the system browser, with Copy link, #2545),
 * waiting for Discord (the core is asked on the status event and on window focus),
 * review the channel matches, then the progress card until the move is finished. Slack, Telegram
 * and Matrix open the import page. Admins only; every confirmation is in the page.
 */
export const BringInHistoryPage: React.FC = () => {
  const { t } = useTranslation("import");
  const navigate = useNavigate();
  const { groupId } = useParams({ from: "/groups/$groupId/history" });
  const { group, isAdmin, isLoading: groupLoading } = useBotGroup(groupId);
  const sources = useMoveSources(isAdmin);
  const status = useDiscordMoveStatus(groupId, isAdmin);
  const state = status.data?.state ?? null;
  const preview = useDiscordMovePreview(groupId, isAdmin && state === "review");
  const queryClient = useQueryClient();
  const begin = useBeginDiscordMove(groupId);
  const authorizeUrl = useMoveAuthorizeUrl(groupId);
  const configure = useConfigureDiscordMove(groupId);
  const undo = useUndoDiscordMove(groupId);
  const completion = useMoveCompletion(groupId);
  const [discordIntro, setDiscordIntro] = useState(false);
  // Waiting on Discord: ask the core on arrival and whenever the window regains focus (#2545).
  useWatchMoveLink(groupId, isAdmin && state === "linking");

  if (groupLoading || !group) {
    return null;
  }

  const startDiscord = () => {
    if (begin.isPending) {
      return;
    }
    completion.reset();
    // Once started, the move's own state drives the page; undoing it comes back to the sources.
    begin.mutate(undefined, { onSuccess: () => setDiscordIntro(false) });
  };
  const openSource = (source: MoveSource) => {
    if (source.kind === "file" && source.id !== "discord") {
      navigate({ to: "/groups/import", search: { source: source.id, group: groupId } });
    } else {
      begin.reset();
      setDiscordIntro(true);
    }
  };
  const cancelMove = () => {
    if (!undo.isPending) {
      undo.mutate(undefined, { onSuccess: () => setDiscordIntro(false) });
    }
  };
  const beginError = begin.isError ? (
    <p className="text-secondary text-danger" role="alert" data-testid="move-begin-error">
      {errorMessage(begin.error, t("move.discord.beginFailed"))}
    </p>
  ) : null;
  const undoError = undo.isError ? (
    <p className="text-secondary text-danger" role="alert" data-testid="move-cancel-error">
      {errorMessage(undo.error, t("move.progress.undoFailed"))}
    </p>
  ) : null;

  let body: React.ReactNode;
  if (!isAdmin) {
    body = <EmptyState background={false} testId="move-admin-only">{t("move.adminOnly")}</EmptyState>;
  } else if (status.isError) {
    body = (
      <p className="text-secondary text-danger" role="alert" data-testid="move-load-error">
        {errorMessage(status.error, t("move.loadFailed"))}
      </p>
    );
  } else if (!status.data || sources.isLoading) {
    body = <LoadingSpinner />;
  } else if (state === "none" || state === "finished") {
    const finished = state === "finished" ? status.data : null;
    body =
      discordIntro && !finished ? (
        <div className="flex flex-col gap-5" data-testid="move-discord-intro">
          <FormLead title={t("move.discord.introTitle")}>{t("move.discord.intro")}</FormLead>
          <p className="text-secondary text-muted">{t("move.discord.introNote")}</p>
          {beginError}
          <FormActions cancel={{ label: t("move.discord.back"), testId: "move-discord-back", disabled: begin.isPending, onClick: () => setDiscordIntro(false) }}>
            <Button
              data-testid="move-discord-begin"
              isLoading={begin.isPending}
              loadingText={t("move.discord.beginning")}
              disabled={begin.isPending}
              onClick={startDiscord}
            >
              {t("move.discord.begin")}
            </Button>
          </FormActions>
        </div>
      ) : (
        <div className="flex flex-col gap-8">
          <FormLead title={t("move.leadTitle")}>{t("move.lead")}</FormLead>
          {finished && (
            <div className="flex flex-col gap-1" data-testid="move-finished">
              <h2 className="text-heading font-semibold text-fg">{t("move.finished.title", { server: finished.server_name ?? "" })}</h2>
              <p className="text-body text-dim">{t("move.finished.lead")}</p>
              {finished.lock_channels && <p className="text-body text-dim">{t("move.finished.locked")}</p>}
              <p className="text-secondary text-muted" data-testid="move-finished-people">
                {t("move.finished.people", { moved: finished.people.moved, total: finished.people.total })}
              </p>
            </div>
          )}
          <MoveSourceList sources={sources.data ?? []} status={status.data} onOpen={openSource} />
        </div>
      );
  } else if (state === "linking") {
    body = (
      <div className="flex flex-col gap-5" data-testid="move-linking">
        {completion.running ? (
          <div className="flex items-center gap-3" data-testid="move-completing">
            <LoadingSpinner />
            <h2 className="text-title text-fg">{t("move.linking.completing")}</h2>
          </div>
        ) : (
          <FormLead title={t("move.linking.title")}>{t("move.linking.lead")}</FormLead>
        )}
        {completion.error !== null && completion.error !== undefined && (
          <p className="text-secondary text-danger" role="alert" data-testid="move-complete-error">
            {errorMessage(completion.error, t("move.linking.failed"))}
          </p>
        )}
        {beginError}
        {undoError}
        <FormActions
          cancel={{ label: t("move.linking.cancel"), testId: "move-linking-cancel", disabled: undo.isPending || completion.running, onClick: cancelMove }}
        >
          <Button
            data-testid="move-open-again"
            isLoading={begin.isPending}
            loadingText={t("move.discord.beginning")}
            disabled={begin.isPending || completion.running}
            onClick={startDiscord}
          >
            {t("move.linking.openAgain")}
          </Button>
          <DiscordWaitingActions
            url={authorizeUrl}
            checking={completion.running}
            onCheckAgain={() => checkMoveLink(queryClient, groupId)}
            testIdPrefix="move"
          />
        </FormActions>
      </div>
    );
  } else if (state === "review") {
    if (preview.isError) {
      body = (
        <div className="flex flex-col gap-5" data-testid="move-preview-error">
          <p className="text-secondary text-danger" role="alert">
            {errorMessage(preview.error, t("move.review.loadFailed"))}
          </p>
          {undoError}
          <FormActions cancel={{ label: t("move.linking.cancel"), testId: "move-review-cancel", disabled: undo.isPending, onClick: cancelMove }}>
            <Button
              data-testid="move-preview-retry"
              isLoading={preview.isFetching}
              disabled={preview.isFetching}
              onClick={() => void preview.refetch()}
            >
              {t("move.review.tryAgain")}
            </Button>
          </FormActions>
        </div>
      );
    } else if (!preview.data) {
      body = <LoadingSpinner />;
    } else {
      body = (
        <>
          <MoveReview
            key={preview.data.server.id}
            preview={preview.data}
            // A Discord channel merges into a public channel only (#2555): a secret one would hide
            // the history from the rest of the group.
            pollisChannels={group.channels.filter((c) => !isSecretChannel(c)).map((c) => ({ id: c.id, name: c.name }))}
            isPending={configure.isPending}
            error={configure.isError ? errorMessage(configure.error, t("move.review.failed")) : null}
            onSubmit={(mapping) => configure.mutate(mapping)}
            cancel={{ label: t("move.linking.cancel"), disabled: undo.isPending, onClick: cancelMove }}
          />
          {undoError}
        </>
      );
    }
  } else {
    body = <MoveProgress groupId={groupId} status={status.data} />;
  }

  return (
    <PageShell title={t("move.pageTitle", { group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="move-page">
        {body}
      </PageColumn>
    </PageShell>
  );
};
