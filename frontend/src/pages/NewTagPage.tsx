import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useBotGroup } from "../hooks/queries/useBots";
import { useCreateGroupTag } from "../hooks/queries/useGroupTags";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormActions } from "../components/ui/FormActions";
import { Button } from "../components/ui/Button";
import { TextInput } from "../components/ui/TextInput";
import { EmptyState } from "../components/ui/EmptyState";
import { SecretMemberPicker } from "../components/Channels/SecretMemberPicker";
import { TagMentionChoice } from "../components/Tags/TagMentionChoice";
import { errorMessage } from "../utils/errorMessage";

const NOBODY: ReadonlySet<string> = new Set();

/** Group settings → Tags → New tag (#294): a name, who may mention it, and its first people. */
export const NewTagPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId } = useParams({ from: "/groups/$groupId/tags/new" });
  const { group, isAdmin } = useBotGroup(groupId);
  const create = useCreateGroupTag();
  const [name, setName] = useState("");
  const [mentionable, setMentionable] = useState(true);
  const [members, setMembers] = useState<Set<string>>(() => new Set());
  const [nameError, setNameError] = useState<string | null>(null);
  const exclude = useMemo(() => NOBODY, []);
  const back = () => finish({ to: "/groups/$groupId/tags", params: { groupId } });

  if (!group || !isAdmin) {
    return (
      <PageShell title={t("tags.new")}>
        <EmptyState testId="tag-new-admin-only">{t("tags.adminOnly")}</EmptyState>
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
      finish({ to: "/groups/$groupId/tags/$tagId", params: { groupId, tagId: tag.id } });
    } catch {
      // Shown through `create.isError`.
    }
  };

  return (
    <PageShell title={t("tags.create.pageTitle", { group: group.name })} scrollable>
      <PageColumn as="form" paneTestId="tag-new-page" data-testid="tag-new-form" onSubmit={submit}>
        <TextInput
          label={t("tags.name.label")}
          value={name}
          onChange={setName}
          placeholder={t("tags.name.placeholder")}
          description={t("tags.name.hint")}
          error={nameError ?? undefined}
          disabled={create.isPending}
          id="tag-new-name"
          data-testid="tag-new-name"
          required
          autoFocus
        />
        <TagMentionChoice
          value={mentionable}
          onChange={setMentionable}
          disabled={create.isPending}
          testId="tag-new-mention"
        />
        <div className="flex flex-col gap-2" data-testid="tag-new-members">
          <p className="text-secondary font-sans font-medium text-fg">{t("tags.create.membersLabel")}</p>
          <p className="text-secondary text-dim">{t("tags.create.membersHint")}</p>
          <SecretMemberPicker
            groupId={groupId}
            exclude={exclude}
            selected={members}
            onChange={setMembers}
            disabled={create.isPending}
            emptyLabel={t("tags.create.membersNone")}
            testId="tag-new-picker"
          />
        </div>
        {create.isError && (
          <p role="alert" className="text-secondary text-danger" data-testid="tag-new-error">
            {errorMessage(create.error, t("tags.create.failed"))}
          </p>
        )}
        <FormActions cancel={{ onClick: back, disabled: create.isPending, testId: "tag-new-cancel" }}>
          <Button
            type="submit"
            data-testid="tag-new-submit"
            disabled={create.isPending}
            isLoading={create.isPending}
            loadingText={t("tags.create.submitting")}
          >
            {t("tags.create.submit")}
          </Button>
        </FormActions>
      </PageColumn>
    </PageShell>
  );
});
