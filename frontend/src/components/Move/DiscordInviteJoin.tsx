import React from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/Button";
import { FormActions } from "../ui/FormActions";
import { LinkButton } from "../ui/LinkButton";
import { DiscordWaitingActions } from "./DiscordWaitingActions";
import { useClaimDiscordMessages } from "../../hooks/queries/useDiscordClaims";
import { useRequestGroupAccess } from "../../hooks/queries/useGroups";
import { errorMessage } from "../../utils/errorMessage";

interface DiscordInviteJoinProps {
  /** The invite link's token. */
  token: string;
  groupId: string;
  groupName: string;
  serverName: string;
  onJoined: (groupId: string) => void;
}

/**
 * An invite a moved group pinned on Discord (#1180) admits by Connect Discord: the claim proves the
 * person is on that server and joins them; their old messages show as theirs. Without access to
 * that account, they ask an admin instead (the ordinary join request).
 */
export const DiscordInviteJoin: React.FC<DiscordInviteJoinProps> = ({ token, groupId, groupName, serverName, onJoined }) => {
  const { t } = useTranslation("import");
  const claim = useClaimDiscordMessages(groupId);
  const ask = useRequestGroupAccess();

  return (
    <div className="flex flex-col gap-5" data-testid="discord-invite-join">
      <p className="text-body text-dim">{t("move.join.lead", { group: groupName, server: serverName })}</p>
      {claim.isError && (
        <p className="text-secondary text-danger" role="alert" data-testid="discord-invite-join-error">
          {errorMessage(claim.error, t("move.join.failed"))}
        </p>
      )}
      <FormActions>
        <Button
          data-testid="discord-invite-connect"
          isLoading={claim.isPending}
          loadingText={t("move.join.connecting")}
          disabled={claim.isPending}
          onClick={() => {
            if (claim.isPending) {
              return;
            }
            claim.mutate(
              { inviteToken: token },
              { onSuccess: (result) => onJoined(result.groupId ?? groupId) },
            );
          }}
        >
          {t("move.join.connect")}
        </Button>
        {claim.isPending && <DiscordWaitingActions url={claim.linkUrl} onCheckAgain={claim.checkAgain} testIdPrefix="discord-invite" />}
        {claim.isPending && (
          <Button variant="ghost" data-testid="discord-invite-cancel" onClick={claim.cancel}>
            {t("move.linking.cancel")}
          </Button>
        )}
      </FormActions>
      {ask.isSuccess ? (
        <p className="text-secondary text-dim" role="status" data-testid="discord-invite-asked">
          {t("move.join.requested")}
        </p>
      ) : (
        <p className="text-secondary text-muted">
          {t("move.join.noAccess")}{" "}
          <LinkButton data-testid="discord-invite-ask-admin" onClick={() => {
              if (!ask.isPending) {
                ask.mutate(groupId);
              }
            }}
          >
            {t("move.join.askAdmin")}
          </LinkButton>
        </p>
      )}
      {ask.isError && (
        <p className="text-secondary text-danger" role="alert" data-testid="discord-invite-ask-error">
          {errorMessage(ask.error, t("move.join.askFailed"))}
        </p>
      )}
    </div>
  );
};
