import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { useAddSecretChannelMembers, useSecretChannelMembers } from "../hooks/queries/useSecretChannels";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormLead } from "../components/ui/FormLead";
import { FormActions } from "../components/ui/FormActions";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { SecretMemberPicker } from "../components/Channels/SecretMemberPicker";
import { errorMessage } from "../utils/errorMessage";
import { isSecretChannel } from "../utils/secretChannels";

/** Add people of the group to a secret channel (#2555): anyone in it may add anyone in the group. */
export const AddSecretChannelMembersPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId, channelId } = useParams({ from: "/groups/$groupId/channels/$channelId/members/add" });
  const { data: tree } = useUserGroupsWithChannels();
  const channel = tree?.find((g) => g.id === groupId)?.channels.find((c) => c.id === channelId);
  const { data: members = [], isLoading } = useSecretChannelMembers(channel ? channelId : null);
  const add = useAddSecretChannelMembers();
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const inIt = useMemo(() => new Set(members.map((m) => m.user_id)), [members]);
  const back = () => finish({ to: "/groups/$groupId/channels/$channelId/members", params: { groupId, channelId } });

  if (!channel || !isSecretChannel(channel)) {
    return (
      <PageShell title={t("secret.members.addPeople")}>
        <EmptyState testId="secret-add-gone">{t("secret.members.gone")}</EmptyState>
      </PageShell>
    );
  }

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (selected.size === 0 || add.isPending) {
      return;
    }
    try {
      await add.mutateAsync({ channelId, userIds: [...selected] });
      back();
    } catch {
      // Shown through `add.isError`.
    }
  };

  return (
    <PageShell title={t("secret.add.pageTitle", { channel: channel.name })} scrollable>
      <PageColumn as="form" paneTestId="secret-add-page" data-testid="secret-add-form" onSubmit={submit}>
        <FormLead title={t("secret.add.lead")}>{t("secret.add.leadDetail")}</FormLead>
        {isLoading ? (
          <p className="text-secondary text-muted">{t("common:states.loading")}</p>
        ) : (
          <SecretMemberPicker
            groupId={groupId}
            exclude={inIt}
            selected={selected}
            onChange={setSelected}
            disabled={add.isPending}
            emptyLabel={t("secret.add.nobody")}
            testId="secret-add-picker"
            offerRoles
          />
        )}
        {add.isError && (
          <p role="alert" className="text-secondary text-danger" data-testid="secret-add-error">
            {errorMessage(add.error, t("secret.add.failed"))}
          </p>
        )}
        <FormActions cancel={{ onClick: back, disabled: add.isPending, testId: "secret-add-cancel" }}>
          <Button
            type="submit"
            data-testid="secret-add-submit"
            disabled={selected.size === 0 || add.isPending}
            isLoading={add.isPending}
            loadingText={t("secret.add.adding")}
          >
            {t("secret.add.submit")}
          </Button>
        </FormActions>
      </PageColumn>
    </PageShell>
  );
});
