import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupRoles, useSetGroupRoleMembers } from "../hooks/queries/useGroupRoles";
import { SecretMemberPicker } from "../components/Channels/SecretMemberPicker";
import { PageShell } from "../components/Layout/PageShell";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { FormActions } from "../components/ui/FormActions";
import { FormLead } from "../components/ui/FormLead";
import { PageColumn } from "../components/ui/PageColumn";
import { errorMessage } from "../utils/errorMessage";

/** A role's Add people (#294): the secret channel's Add people page, for a role. Admins only. */
export const AddRoleMembersPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId, roleId } = useParams({ from: "/groups/$groupId/roles/$roleId/add" });
  const { group, isAdmin } = useBotGroup(groupId);
  const { data: tags, isLoading } = useGroupRoles(isAdmin ? groupId : null);
  const tag = tags?.find((x) => x.id === roleId);
  const add = useSetGroupRoleMembers();
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const inIt = useMemo(() => new Set(tag?.member_ids ?? []), [tag?.member_ids]);
  const back = () => finish({ to: "/groups/$groupId/roles/$roleId", params: { groupId, roleId } });

  if (!group || !isAdmin || !tag) {
    return (
      <PageShell title={t("roles.role.addPeople")}>
        {isLoading ? null : (
          <EmptyState testId="role-add-gone">{isAdmin ? t("roles.notFound") : t("roles.adminOnly")}</EmptyState>
        )}
      </PageShell>
    );
  }

  // A failure stays on the page, shown through `add.isError`.
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (selected.size > 0 && !add.isPending) {
      add.mutate({ groupId, roleId, add: [...selected], remove: [] }, { onSuccess: back });
    }
  };

  return (
    <PageShell title={t("roles.add.pageTitle", { name: tag.name })} scrollable>
      <PageColumn as="form" paneTestId="role-add-page" data-testid="role-add-form" onSubmit={submit}>
        <FormLead title={t("roles.add.lead", { name: tag.name })} />
        <SecretMemberPicker
          groupId={groupId}
          exclude={inIt}
          selected={selected}
          onChange={setSelected}
          disabled={add.isPending}
          emptyLabel={t("roles.add.nobody")}
          ariaLabel={t("roles.add.lead", { name: tag.name })}
          testId="role-add-picker"
        />
        {add.isError && (
          <p role="alert" className="text-secondary text-danger" data-testid="role-add-error">
            {errorMessage(add.error, t("roles.add.failed"))}
          </p>
        )}
        <FormActions cancel={{ onClick: back, disabled: add.isPending, testId: "role-add-cancel" }}>
          <Button
            type="submit"
            data-testid="role-add-submit"
            disabled={selected.size === 0 || add.isPending}
            isLoading={add.isPending}
            loadingText={t("roles.add.adding")}
          >
            {t("roles.add.submit")}
          </Button>
        </FormActions>
      </PageColumn>
    </PageShell>
  );
});
