import React, { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams, useSearch } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormLead } from "../components/ui/FormLead";
import { FormActions } from "../components/ui/FormActions";
import { ConfirmBlock } from "../components/ui/ConfirmBlock";
import { EmptyState } from "../components/ui/EmptyState";
import { SectionHeader } from "../components/ui/SectionHeader";
import { Button } from "../components/ui/Button";
import { LoadingSpinner } from "../components/ui/LoaderSpinner";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupMembers } from "../hooks/queries/useGroups";
import { useGroupAliases } from "../hooks/queries/useGroupAliases";
import {
  cancelDiscordClaim,
  useClaimDiscordMessages,
  useDiscordClaims,
  useWithdrawDiscordClaim,
} from "../hooks/queries/useDiscordClaims";
import { appStore } from "../stores/appStore";
import { aliasName } from "../utils/groupAlias";
import { withdrawable } from "../utils/discordClaim";
import { errorMessage } from "../utils/errorMessage";
import type { DiscordClaim } from "../types/discordClaim";

/** `?channel=` (the channel the claim is posted through) and `?author=` (the Discord id asked about). */
interface DiscordClaimsSearch {
  channel?: string;
  author?: string;
}

export function validateDiscordClaimsSearch(search: Record<string, unknown>): DiscordClaimsSearch {
  const out: DiscordClaimsSearch = {};
  if (typeof search.channel === "string" && search.channel) {
    out.channel = search.channel;
  }
  if (typeof search.author === "string" && /^\d{1,20}$/.test(search.author)) {
    out.author = search.author;
  }
  return out;
}

/**
 * Claim your Discord messages (#2465, #1180). Signing in with Discord happens in the app's own
 * window; this page waits for it in place (with Cancel), then lists the group's claims: a member
 * unclaims their own, an admin revokes any. Every confirmation is in place, never a dialog.
 */
export const DiscordClaimsPage: React.FC = observer(() => {
  const { t } = useTranslation("chat");
  const { groupId } = useParams({ from: "/groups/$groupId/discord-claims" });
  const search = useSearch({ strict: false }) as DiscordClaimsSearch;
  const { group, isAdmin, isLoading } = useBotGroup(groupId);
  const { data: members = [] } = useGroupMembers(groupId);
  const aliases = useGroupAliases(groupId);
  const claims = useDiscordClaims(groupId);
  const claim = useClaimDiscordMessages(groupId, t("import:move.discord.windowTitle"));
  const withdraw = useWithdrawDiscordClaim(groupId);
  const nonceRef = useRef<string | null>(null);
  const [confirming, setConfirming] = useState<DiscordClaim | null>(null);
  const selfId = appStore.currentUser?.id ?? null;

  if (isLoading || !group) {
    return null;
  }

  // The claim is posted through a channel of the group: the one it was started from, else the
  // first text channel.
  const channelId =
    search.channel ?? group.channels.find((c) => c.channel_type !== "voice")?.id ?? null;

  const nameOf = (userId: string) => {
    const m = members.find((x) => x.user_id === userId);
    if (!m) {
      return t("discordClaim.formerMember");
    }
    const name = aliasName(aliases, userId, m.display_name || m.username || userId);
    return userId === selfId ? t("discordClaim.you", { name }) : name;
  };

  const start = () => {
    if (!channelId) {
      return;
    }
    withdraw.reset();
    claim.mutate({
      conversationId: channelId,
      onStarted: (nonce) => {
        nonceRef.current = nonce;
      },
    });
  };
  const cancel = () => {
    const nonce = nonceRef.current;
    if (nonce) {
      void cancelDiscordClaim(nonce);
    }
  };

  // Opened from a forwarded message whose Discord author someone else already claimed.
  const heldByOther = search.author
    ? (claims.data ?? []).find((c) => c.accepted && c.discordUserId === search.author && c.userId !== selfId)
    : undefined;

  let claimBody: React.ReactNode;
  if (claim.isPending) {
    claimBody = (
      <div className="flex flex-col gap-3" data-testid="discord-claim-waiting">
        <div className="flex items-center gap-2">
          <LoadingSpinner />
          <h2 className="text-title text-fg">{t("discordClaim.waitingTitle")}</h2>
        </div>
        <p className="text-body leading-relaxed text-muted">{t("import:move.claim.waiting")}</p>
        <FormActions cancel={{ onClick: cancel, testId: "discord-claim-cancel" }} />
      </div>
    );
  } else {
    claimBody = (
      <div className="flex flex-col gap-5">
        <FormLead title={t("discordClaim.leadTitle")}>{t("import:move.claim.lead")}</FormLead>
        {heldByOther && (
          <p data-testid="discord-claim-held" className="text-secondary text-dim">
            {t("discordClaim.heldByOther", { name: nameOf(heldByOther.userId) })}
          </p>
        )}
        {claim.isSuccess && (
          <p data-testid="discord-claim-done" role="status" className="text-secondary text-accent">
            {t("import:move.claim.claimed")}
          </p>
        )}
        {claim.isError && (
          <p data-testid="discord-claim-error" role="alert" className="text-secondary text-danger">
            {errorMessage(claim.error, t("discordClaim.failed"))}
          </p>
        )}
        <FormActions>
          <Button data-testid="discord-claim-start" onClick={start} disabled={!channelId}>
            {t("discordClaim.start")}
          </Button>
        </FormActions>
      </div>
    );
  }

  const list = claims.data ?? [];
  const mayWithdraw = new Set(withdrawable(list, selfId, isAdmin).map((c) => c.claimId));

  let listBody: React.ReactNode;
  if (claims.isLoading) {
    listBody = <LoadingSpinner />;
  } else if (claims.isError) {
    listBody = (
      <p data-testid="discord-claims-error" role="alert" className="text-secondary text-danger">
        {errorMessage(claims.error, t("discordClaim.loadFailed"))}
      </p>
    );
  } else if (list.length === 0) {
    listBody = (
      <EmptyState background={false} testId="discord-claims-empty">
        {t("discordClaim.empty")}
      </EmptyState>
    );
  } else {
    listBody = (
      <ul className="flex flex-col gap-3" data-testid="discord-claims-list">
        {list.map((c) => {
          const own = c.userId === selfId;
          if (confirming?.claimId === c.claimId) {
            return (
              <li key={c.claimId}>
                <ConfirmBlock
                  testId={`discord-claim-confirm-${c.claimId}`}
                  question={
                    own
                      ? t("discordClaim.unclaimQuestion", { id: c.discordUserId })
                      : t("discordClaim.revokeQuestion", { name: nameOf(c.userId), id: c.discordUserId })
                  }
                  consequence={t("discordClaim.withdrawConsequence")}
                  confirmLabel={own ? t("discordClaim.unclaim") : t("discordClaim.revoke")}
                  pendingLabel={own ? t("discordClaim.unclaiming") : t("discordClaim.revoking")}
                  isPending={withdraw.isPending}
                  confirmTestId="discord-claim-withdraw-confirm"
                  error={withdraw.isError ? errorMessage(withdraw.error, t("discordClaim.withdrawFailed")) : null}
                  errorTestId="discord-claim-withdraw-error"
                  onConfirm={() => {
                    if (!channelId) {
                      return;
                    }
                    withdraw.mutate(
                      { conversationId: channelId, claimId: c.claimId },
                      { onSuccess: () => setConfirming(null) },
                    );
                  }}
                  cancel={{
                    onClick: () => {
                      withdraw.reset();
                      setConfirming(null);
                    },
                    disabled: withdraw.isPending,
                    autoFocus: true,
                  }}
                />
              </li>
            );
          }
          return (
            <li
              key={c.claimId}
              data-testid={`discord-claim-${c.claimId}`}
              className="flex items-center gap-3"
            >
              <div className="min-w-0 flex-1">
                <p className="text-body text-fg truncate">
                  <bdi>{nameOf(c.userId)}</bdi>
                </p>
                <p className="text-secondary text-muted">
                  {c.accepted
                    ? t("discordClaim.account", { id: c.discordUserId })
                    : t("discordClaim.pending", { id: c.discordUserId })}
                </p>
              </div>
              {mayWithdraw.has(c.claimId) && (
                <Button
                  variant="secondary"
                  size="sm"
                  data-testid={own ? `discord-claim-unclaim-${c.claimId}` : `discord-claim-revoke-${c.claimId}`}
                  onClick={() => {
                    withdraw.reset();
                    setConfirming(c);
                  }}
                >
                  {own ? t("discordClaim.unclaim") : t("discordClaim.revoke")}
                </Button>
              )}
            </li>
          );
        })}
      </ul>
    );
  }

  return (
    <PageShell title={t("discordClaim.pageTitle", { group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="discord-claims-page">
        {claimBody}
        <div className="flex flex-col gap-3">
          <SectionHeader>{t("discordClaim.listTitle")}</SectionHeader>
          {listBody}
        </div>
      </PageColumn>
    </PageShell>
  );
});
