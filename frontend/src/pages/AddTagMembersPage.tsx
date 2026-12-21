import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupTags, useSetGroupTagMembers } from "../hooks/queries/useGroupTags";
import { SecretMemberPicker } from "../components/Channels/SecretMemberPicker";
import { PageShell } from "../components/Layout/PageShell";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { FormActions } from "../components/ui/FormActions";
import { FormLead } from "../components/ui/FormLead";
import { PageColumn } from "../components/ui/PageColumn";
import { errorMessage } from "../utils/errorMessage";

/** A tag's Add people (#294): the secret channel's Add people page, for a tag. Admins only. */
export const AddTagMembersPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId, tagId } = useParams({ from: "/groups/$groupId/tags/$tagId/add" });
  const { group, isAdmin } = useBotGroup(groupId);
  const { data: tags, isLoading } = useGroupTags(isAdmin ? groupId : null);
  const tag = tags?.find((x) => x.id === tagId);
  const add = useSetGroupTagMembers();
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const inIt = useMemo(() => new Set(tag?.member_ids ?? []), [tag?.member_ids]);
  const back = () => finish({ to: "/groups/$groupId/tags/$tagId", params: { groupId, tagId } });

  if (!group || !isAdmin || !tag) {
    return (
      <PageShell title={t("tags.tag.addPeople")}>
        {isLoading ? null : (
          <EmptyState testId="tag-add-gone">{isAdmin ? t("tags.notFound") : t("tags.adminOnly")}</EmptyState>
        )}
      </PageShell>
    );
  }

  // A failure stays on the page, shown through `add.isError`.
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (selected.size > 0 && !add.isPending) {
      add.mutate({ groupId, tagId, add: [...selected], remove: [] }, { onSuccess: back });
    }
  };

  return (
    <PageShell title={t("tags.add.pageTitle", { name: tag.name })} scrollable>
      <PageColumn as="form" paneTestId="tag-add-page" data-testid="tag-add-form" onSubmit={submit}>
        <FormLead title={t("tags.add.lead", { name: tag.name })} />
        <SecretMemberPicker
          groupId={groupId}
          exclude={inIt}
          selected={selected}
          onChange={setSelected}
          disabled={add.isPending}
          emptyLabel={t("tags.add.nobody")}
          testId="tag-add-picker"
        />
        {add.isError && (
          <p role="alert" className="text-secondary text-danger" data-testid="tag-add-error">
            {errorMessage(add.error, t("tags.add.failed"))}
          </p>
        )}
        <FormActions cancel={{ onClick: back, disabled: add.isPending, testId: "tag-add-cancel" }}>
          <Button
            type="submit"
            data-testid="tag-add-submit"
            disabled={selected.size === 0 || add.isPending}
            isLoading={add.isPending}
            loadingText={t("tags.add.adding")}
          >
            {t("tags.add.submit")}
          </Button>
        </FormActions>
      </PageColumn>
    </PageShell>
  );
});
