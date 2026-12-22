import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useBotGroup } from "../hooks/queries/useBots";
import { useCreateGroupRole } from "../hooks/queries/useGroupRoles";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormActions } from "../components/ui/FormActions";
import { Button } from "../components/ui/Button";
import { TextInput } from "../components/ui/TextInput";
import { EmptyState } from "../components/ui/EmptyState";
import { SecretMemberPicker } from "../components/Channels/SecretMemberPicker";
import { RoleMentionChoice } from "../components/Roles/RoleMentionChoice";
import { errorMessage } from "../utils/errorMessage";

const NOBODY: ReadonlySet<string> = new Set();

/** Group settings → Roles → New role (#294): a name, who may mention it, and its first people. */
export const NewRolePage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId } = useParams({ from: "/groups/$groupId/roles/new" });
  const { group, isAdmin } = useBotGroup(groupId);
  const create = useCreateGroupRole();
  const [name, setName] = useState("");
  const [mentionable, setMentionable] = useState(true);
  const [members, setMembers] = useState<Set<string>>(() => new Set());
  const [nameError, setNameError] = useState<string | null>(null);
  const exclude = useMemo(() => NOBODY, []);
  const back = () => finish({ to: "/groups/$groupId/roles", params: { groupId } });

  if (!group || !isAdmin) {
    return (
      <PageShell title={t("roles.new")}>
        <EmptyState testId="role-new-admin-only">{t("roles.adminOnly")}</EmptyState>
      </PageShell>
    );
  }

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (create.isPending) {
      return;
    }
    if (!name.trim()) {
      setNameError(t("errors.nameRequired"));
      return;
    }
    setNameError(null);
    try {
      const tag = await create.mutateAsync({ groupId, name: name.trim(), mentionable, memberIds: [...members] });
      finish({ to: "/groups/$groupId/roles/$roleId", params: { groupId, roleId: tag.id } });
    } catch {
      // Shown through `create.isError`.
    }
  };

  return (
    <PageShell title={t("roles.create.pageTitle", { group: group.name })} scrollable>
      <PageColumn as="form" paneTestId="role-new-page" data-testid="role-new-form" onSubmit={submit}>
        <TextInput
          label={t("roles.name.label")}
          value={name}
          onChange={setName}
          placeholder={t("roles.name.placeholder")}
          description={t("roles.name.hint")}
          error={nameError ?? undefined}
          disabled={create.isPending}
          id="role-new-name"
          data-testid="role-new-name"
          required
          autoFocus
        />
        <RoleMentionChoice
          value={mentionable}
          onChange={setMentionable}
          disabled={create.isPending}
          testId="role-new-mention"
        />
        <div className="flex flex-col gap-2" data-testid="role-new-members">
          <p className="text-secondary font-sans font-medium text-fg">{t("roles.create.membersLabel")}</p>
          <p className="text-secondary text-dim">{t("roles.create.membersHint")}</p>
          <SecretMemberPicker
            groupId={groupId}
            exclude={exclude}
            selected={members}
            onChange={setMembers}
            disabled={create.isPending}
            emptyLabel={t("roles.create.membersNone")}
            ariaLabel={t("roles.create.membersLabel")}
            testId="role-new-picker"
          />
        </div>
        {create.isError && (
          <p role="alert" className="text-secondary text-danger" data-testid="role-new-error">
            {errorMessage(create.error, t("roles.create.failed"))}
          </p>
        )}
        <FormActions cancel={{ onClick: back, disabled: create.isPending, testId: "role-new-cancel" }}>
          <Button
            type="submit"
            data-testid="role-new-submit"
            disabled={create.isPending}
            isLoading={create.isPending}
            loadingText={t("roles.create.submitting")}
          >
            {t("roles.create.submit")}
          </Button>
        </FormActions>
      </PageColumn>
    </PageShell>
  );
});
