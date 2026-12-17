import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Button } from "../ui/Button";
import { DiscordWaitingActions } from "./DiscordWaitingActions";
import { isMoved, useDiscordMoveStatus, useImportedAuthors } from "../../hooks/queries/useDiscordMove";
import { useClaimDiscordMessages, useDiscordClaims } from "../../hooks/queries/useDiscordClaims";
import { appStore } from "../../stores/appStore";
import { errorMessage } from "../../utils/errorMessage";
import { movePromptDismissed, setMovePromptDismissed } from "../../utils/movePrompt";

interface MoveJoinPromptProps {
  groupId: string;
  /** The channel being read: the claim record is posted through it. */
  channelId: string;
}

/**
 * The prompt in a group that moved from Discord (#1180): "Connect Discord to show your old messages
 * as yours", above the channel, until the member has claimed or says Not now (remembered per group
 * on this device). A strip in the page, never an overlay.
 */
export const MoveJoinPrompt: React.FC<MoveJoinPromptProps> = observer(({ groupId, channelId }) => {
  const { t } = useTranslation("import");
  const selfId = appStore.currentUser?.id ?? null;
  const { data: status } = useDiscordMoveStatus(groupId);
  const moved = isMoved(status);
  const { data: claims } = useDiscordClaims(moved ? groupId : null);
  const { data: authors } = useImportedAuthors(groupId, moved);
  const claim = useClaimDiscordMessages(groupId);
  const [dismissed, setDismissed] = useState(() => movePromptDismissed(selfId, groupId));

  if (!moved || !selfId || dismissed || !claims || !authors) {
    return null;
  }
  const holds =
    claims.some((c) => c.accepted && c.userId === selfId) || authors.some((a) => a.claimed_by === selfId);
  if (claim.isSuccess) {
    return (
      <div className="flex-none px-4 py-3 bg-surface text-secondary text-dim" role="status" data-testid="move-prompt-done">
        {t("move.prompt.done")}
      </div>
    );
  }
  if (holds) {
    return null;
  }

  return (
    <div className="flex-none flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3 bg-surface" data-testid="move-prompt">
      <div className="flex-1 min-w-[16rem] flex flex-col gap-0.5">
        <p className="text-body text-fg">{t("move.prompt.title")}</p>
        <p className="text-secondary text-muted">{t("move.prompt.lead", { server: status?.server_name ?? "" })}</p>
        {claim.isError && (
          <p className="text-secondary text-danger" role="alert" data-testid="move-prompt-error">
            {errorMessage(claim.error, t("move.prompt.failed"))}
          </p>
        )}
      </div>
      <div className="flex items-center gap-2">
        <Button
          size="sm"
          data-testid="move-prompt-connect"
          isLoading={claim.isPending}
          loadingText={t("move.prompt.connecting")}
          disabled={claim.isPending}
          onClick={() => {
            if (!claim.isPending) {
              claim.mutate({ conversationId: channelId });
            }
          }}
        >
          {t("move.prompt.connect")}
        </Button>
        {claim.isPending && <DiscordWaitingActions size="sm" url={claim.linkUrl} onCheckAgain={claim.checkAgain} testIdPrefix="move-prompt" />}
        {claim.isPending ? (
          <Button size="sm" variant="ghost" data-testid="move-prompt-cancel" onClick={claim.cancel}>
            {t("move.linking.cancel")}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="ghost"
            data-testid="move-prompt-dismiss"
            onClick={() => {
              setMovePromptDismissed(selfId, groupId);
              setDismissed(true);
            }}
          >
            {t("move.prompt.dismiss")}
          </Button>
        )}
      </div>
    </div>
  );
});
