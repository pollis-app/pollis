import React from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { useQueries } from "@tanstack/react-query";
import { invoke } from "../bridge";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormLead } from "../components/ui/FormLead";
import { SettingsSection } from "../components/ui/SettingsSection";
import { EmptyState } from "../components/ui/EmptyState";
import { Button } from "../components/ui/Button";
import { LoadingSpinner } from "../components/ui/LoaderSpinner";
import { DiscordWaitingActions } from "../components/Move/DiscordWaitingActions";
import { useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { discordMoveQueryKeys, isMoved, useImportedAuthors } from "../hooks/queries/useDiscordMove";
import { useClaimDiscordMessages, useDiscordClaims } from "../hooks/queries/useDiscordClaims";
import { appStore } from "../stores/appStore";
import { errorMessage } from "../utils/errorMessage";
import type { MoveStatus } from "../types/discordMove";
import { firstPublicTextChannel } from "../utils/secretChannels";

/**
 * Connected accounts (#1180): per source, the groups that moved from it, and Connect Discord to
 * claim the messages written there. Pollis checks the account once and keeps no link to it.
 */
export const ConnectedAccountsPage: React.FC = observer(() => {
  const { t } = useTranslation("import");
  const { data: groups = [], isLoading } = useUserGroupsWithChannels();
  const statuses = useQueries({
    queries: groups.map((g) => ({
      queryKey: discordMoveQueryKeys.status(g.id),
      queryFn: () => invoke<MoveStatus>("discord_move_status", { groupId: g.id }),
      staleTime: 1000 * 30,
    })),
  });
  const loading = isLoading || statuses.some((s) => s.isLoading);
  const moved = groups
    .map((g, i) => ({ group: g, status: statuses[i]?.data }))
    .filter((x): x is { group: (typeof groups)[number]; status: MoveStatus } => isMoved(x.status));

  return (
    <PageShell title={t("move.accounts.pageTitle")} scrollable>
      <PageColumn spacing="sections" paneTestId="connected-accounts-page">
        <FormLead title={t("move.accounts.pageTitle")}>{t("move.accounts.lead")}</FormLead>
        <SettingsSection title={t("move.accounts.discord")} testId="connected-accounts-discord-section">
          {loading ? (
            <LoadingSpinner />
          ) : moved.length === 0 ? (
            <EmptyState background={false} testId="connected-accounts-empty">
              {t("move.accounts.empty")}
            </EmptyState>
          ) : (
            <ul className="flex flex-col gap-4" data-testid="connected-accounts-discord">
              {moved.map(({ group, status }) => (
                <ConnectedGroupRow
                  key={group.id}
                  groupId={group.id}
                  groupName={group.name}
                  serverName={status.server_name ?? ""}
                  channelId={firstPublicTextChannel(group.channels)?.id}
                />
              ))}
            </ul>
          )}
        </SettingsSection>
      </PageColumn>
    </PageShell>
  );
});

interface ConnectedGroupRowProps {
  groupId: string;
  groupName: string;
  serverName: string;
  channelId?: string;
}

const ConnectedGroupRow: React.FC<ConnectedGroupRowProps> = observer(({ groupId, groupName, serverName, channelId }) => {
  const { t } = useTranslation("import");
  const selfId = appStore.currentUser?.id ?? null;
  const { data: claims = [] } = useDiscordClaims(groupId);
  const { data: authors = [] } = useImportedAuthors(groupId);
  const claim = useClaimDiscordMessages(groupId);
  const claimed = claims.some((c) => c.accepted && c.userId === selfId) || authors.some((a) => a.claimed_by === selfId && !a.assigned_by_admin);
  const assigned = !claimed && authors.some((a) => a.claimed_by === selfId && a.assigned_by_admin);

  return (
    <li className="flex items-center gap-3" data-testid={`connected-group-${groupId}`}>
      <div className="flex-1 min-w-0 flex flex-col gap-0.5">
        <bdi className="text-body text-fg truncate">{groupName}</bdi>
        <span className="text-secondary text-muted truncate">{t("move.accounts.movedFrom", { server: serverName })}</span>
        {(claimed || assigned) && (
          <span className="text-secondary text-dim" data-testid={`connected-group-state-${groupId}`}>
            {claimed ? t("move.accounts.claimed") : t("move.accounts.assigned")}
          </span>
        )}
        {claim.isError && (
          <span className="text-secondary text-danger" role="alert" data-testid={`connected-group-error-${groupId}`}>
            {errorMessage(claim.error, t("move.accounts.failed"))}
          </span>
        )}
      </div>
      {!claimed && (
        <Button
          size="sm"
          variant="ghost"
          data-testid={`connected-group-connect-${groupId}`}
          isLoading={claim.isPending}
          loadingText={t("move.accounts.connecting")}
          disabled={claim.isPending}
          onClick={() => {
            if (!claim.isPending) {
              claim.mutate({ conversationId: channelId });
            }
          }}
        >
          {t("move.accounts.connect")}
        </Button>
      )}
      {claim.isPending && (
        <DiscordWaitingActions size="sm" url={claim.linkUrl} onCheckAgain={claim.checkAgain} testIdPrefix={`connected-group-${groupId}`} />
      )}
      {claim.isPending && (
        <Button size="sm" variant="ghost" data-testid={`connected-group-cancel-${groupId}`} onClick={claim.cancel}>
          {t("move.accounts.cancel")}
        </Button>
      )}
    </li>
  );
});
