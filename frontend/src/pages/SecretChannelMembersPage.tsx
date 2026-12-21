import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { useLeaveSecretChannel, useSecretChannelMembers } from "../hooks/queries/useSecretChannels";
import { appStore } from "../stores/appStore";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { SettingsSection } from "../components/ui/SettingsSection";
import { ConfirmBlock } from "../components/ui/ConfirmBlock";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { PersonRow } from "../components/Channels/PersonRow";
import { errorMessage } from "../utils/errorMessage";
import { activeLocale } from "../utils/format";
import { isSecretChannel, memberName } from "../utils/secretChannels";

/**
 * A secret channel's people (#2555): who is in it, Add people, and Leave. Only members reach it;
 * the last one out deletes the channel and its history, which the confirmation says.
 */
export const SecretChannelMembersPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { finish } = useFinishFlow();
  const { groupId, channelId } = useParams({ from: "/groups/$groupId/channels/$channelId/members" });
  const { data: tree } = useUserGroupsWithChannels();
  const channel = tree?.find((g) => g.id === groupId)?.channels.find((c) => c.id === channelId);
  const { data: members = [], isLoading, error } = useSecretChannelMembers(channel ? channelId : null);
  const leave = useLeaveSecretChannel();
  const [confirmingLeave, setConfirmingLeave] = useState(false);
  const me = appStore.currentUser?.id;

  if (!channel || !isSecretChannel(channel)) {
    return (
      <PageShell title={t("secret.members.trigger")}>
        <EmptyState testId="secret-members-gone">{t("secret.members.gone")}</EmptyState>
      </PageShell>
    );
  }

  const sorted = [...members].sort((a, b) => {
    if (a.user_id === me) {
      return -1;
    }
    if (b.user_id === me) {
      return 1;
    }
    return memberName(a).localeCompare(memberName(b), activeLocale());
  });
  const last = members.length <= 1;

  return (
    <PageShell title={t("secret.members.pageTitle", { channel: channel.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="secret-members-page">
        <SettingsSection
          title={t("secret.members.heading", { count: members.length })}
          description={t("secret.members.lead")}
          testId="secret-members-section"
        >
          {isLoading ? (
            <p className="text-secondary text-muted">{t("common:states.loading")}</p>
          ) : error ? (
            <p role="alert" className="text-secondary text-danger" data-testid="secret-members-error">
              {errorMessage(error, t("secret.members.loadFailed"))}
            </p>
          ) : (
            <ul className="flex flex-col gap-3" data-testid="secret-members-list">
              {sorted.map((m) => (
                <PersonRow key={m.user_id} person={m} isSelf={m.user_id === me} testId={`secret-member-${m.user_id}`} />
              ))}
            </ul>
          )}
          <div>
            <Button
              variant="secondary"
              data-testid="secret-members-add"
              activateOn="press"
              disabled={leave.isPending}
              onClick={() =>
                navigate({ to: "/groups/$groupId/channels/$channelId/members/add", params: { groupId, channelId } })
              }
            >
              {t("secret.members.addPeople")}
            </Button>
          </div>
        </SettingsSection>

        <SettingsSection title={t("secret.leave.heading")} testId="secret-leave-section">
          {confirmingLeave ? (
            <ConfirmBlock
              testId="secret-leave-confirm"
              question={t("secret.leave.question", { channel: channel.name })}
              consequence={last ? t("secret.leave.consequenceLast") : t("secret.leave.consequence")}
              error={leave.isError ? errorMessage(leave.error, t("secret.leave.failed")) : null}
              errorTestId="secret-leave-error"
              confirmTestId="secret-leave-confirm-button"
              confirmLabel={last ? t("secret.leave.confirmLast") : t("secret.leave.confirm")}
              pendingLabel={t("secret.leave.leaving")}
              isPending={leave.isPending}
              onConfirm={async () => {
                try {
                  await leave.mutateAsync({ groupId, channelId });
                  appStore.setSelectedChannelId(null);
                  finish({ to: "/groups/$groupId", params: { groupId } });
                } catch {
                  // Shown through `leave.isError`.
                }
              }}
              cancel={{
                testId: "secret-leave-cancel",
                disabled: leave.isPending,
                onClick: () => {
                  leave.reset();
                  setConfirmingLeave(false);
                },
              }}
            />
          ) : (
            <div>
              <Button variant="danger" data-testid="secret-leave-button" onClick={() => setConfirmingLeave(true)}>
                {t("secret.leave.confirm")}
              </Button>
            </div>
          )}
        </SettingsSection>
      </PageColumn>
    </PageShell>
  );
});
