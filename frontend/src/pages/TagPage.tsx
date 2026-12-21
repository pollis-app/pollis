import React, { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupMembers } from "../hooks/queries/useGroups";
import {
  useDeleteGroupTag,
  useGroupTags,
  useSetGroupTagMembers,
  useUpdateGroupTag,
} from "../hooks/queries/useGroupTags";
import { appStore } from "../stores/appStore";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { SettingsSection } from "../components/ui/SettingsSection";
import { ConfirmBlock } from "../components/ui/ConfirmBlock";
import { Button } from "../components/ui/Button";
import { TextInput } from "../components/ui/TextInput";
import { EmptyState } from "../components/ui/EmptyState";
import { PersonRow } from "../components/Channels/PersonRow";
import { TagMentionChoice } from "../components/Tags/TagMentionChoice";
import { errorMessage } from "../utils/errorMessage";
import { activeLocale } from "../utils/format";
import { memberName } from "../utils/secretChannels";

/**
 * One tag (#294), for the group's admins: its people (Add people, Remove), who may mention it,
 * its name and Delete. Laid out as a secret channel's members page.
 */
export const TagPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { finish } = useFinishFlow();
  const { groupId, tagId } = useParams({ from: "/groups/$groupId/tags/$tagId" });
  const { group, isAdmin } = useBotGroup(groupId);
  const { data: tags, isLoading } = useGroupTags(isAdmin ? groupId : null);
  const { data: roster = [] } = useGroupMembers(isAdmin ? groupId : null);
  const tag = tags?.find((x) => x.id === tagId);
  const update = useUpdateGroupTag();
  const rename = useUpdateGroupTag();
  const setMembers = useSetGroupTagMembers();
  const del = useDeleteGroupTag();
  const [name, setName] = useState(tag?.name ?? "");
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const me = appStore.currentUser?.id;

  useEffect(() => {
    if (tag) {
      setName(tag.name);
    }
  }, [tag?.name]);

  const people = useMemo(() => {
    const ids = new Set(tag?.member_ids ?? []);
    return roster
      .filter((m) => ids.has(m.user_id))
      .sort((a, b) => memberName(a).localeCompare(memberName(b), activeLocale()));
  }, [tag?.member_ids, roster]);

  if (!group || !isAdmin) {
    return (
      <PageShell title={t("nav:breadcrumb.tag")}>
        <EmptyState testId="tag-admin-only">{t("tags.adminOnly")}</EmptyState>
      </PageShell>
    );
  }

  if (!tag) {
    return (
      <PageShell title={t("nav:breadcrumb.tag")}>
        {isLoading ? null : <EmptyState testId="tag-gone">{t("tags.notFound")}</EmptyState>}
      </PageShell>
    );
  }

  const renamed = name.trim() !== "" && name.trim() !== tag.name;
  const removing = setMembers.isPending ? setMembers.variables?.remove[0] : undefined;

  return (
    <PageShell title={t("tags.tag.pageTitle", { name: tag.name, group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="tag-page">
        <SettingsSection
          title={t("tags.people", { count: people.length })}
          description={tag.discord_role_id ? t("tags.tag.fromDiscordLead") : undefined}
          testId="tag-members-section"
        >
          {people.length === 0 ? (
            <p className="text-secondary text-muted" data-testid="tag-members-empty">
              {t("tags.tag.membersEmpty")}
            </p>
          ) : (
            <ul className="flex flex-col gap-3" data-testid="tag-members-list">
              {people.map((m) => (
                <PersonRow
                  key={m.user_id}
                  person={m}
                  isSelf={m.user_id === me}
                  testId={`tag-member-${m.user_id}`}
                  action={
                  <Button
                    size="sm"
                    variant="danger"
                    data-testid={`tag-member-remove-${m.user_id}`}
                    aria-label={t("tags.tag.removeLabel", { name: memberName(m), tag: tag.name })}
                    disabled={setMembers.isPending}
                    isLoading={removing === m.user_id}
                    loadingText={t("tags.tag.removing")}
                    onClick={() => setMembers.mutate({ groupId, tagId, add: [], remove: [m.user_id] })}
                  >
                    {t("tags.tag.remove")}
                  </Button>
                  }
                />
              ))}
            </ul>
          )}
          {setMembers.isError && (
            <p role="alert" className="text-secondary text-danger" data-testid="tag-members-error">
              {errorMessage(setMembers.error, t("tags.tag.removeFailed"))}
            </p>
          )}
          <div>
            <Button
              variant="secondary"
              data-testid="tag-members-add"
              activateOn="press"
              onClick={() => navigate({ to: "/groups/$groupId/tags/$tagId/add", params: { groupId, tagId } })}
            >
              {t("tags.tag.addPeople")}
            </Button>
          </div>
        </SettingsSection>

        <SettingsSection title={t("tags.mention.label")} testId="tag-mention-section">
          <TagMentionChoice
            value={tag.mentionable}
            showLabel={false}
            onChange={(mentionable) => {
              if (mentionable !== tag.mentionable) {
                update.mutate({ groupId, tagId, mentionable });
              }
            }}
            testId="tag-mention"
          />
          {update.isError && (
            <p role="alert" className="text-secondary text-danger" data-testid="tag-mention-error">
              {errorMessage(update.error, t("tags.mention.failed"))}
            </p>
          )}
        </SettingsSection>

        <SettingsSection
          title={t("tags.name.label")}
          testId="tag-name-section"
        >
          <form
            className="flex flex-col gap-4"
            data-testid="tag-rename-form"
            onSubmit={async (e) => {
              e.preventDefault();
              if (!renamed || rename.isPending) {
                return;
              }
              try {
                await rename.mutateAsync({ groupId, tagId, name: name.trim() });
              } catch {
                // Shown through `rename.isError`.
              }
            }}
          >
            <TextInput
              ariaLabel={t("tags.name.label")}
              value={name}
              onChange={(v) => {
                rename.reset();
                setName(v);
              }}
              description={t("tags.name.hint")}
              error={rename.isError ? errorMessage(rename.error, t("tags.tag.renameFailed")) : undefined}
              disabled={rename.isPending}
              id="tag-name"
              data-testid="tag-name"
            />
            <div>
              <Button
                type="submit"
                variant="secondary"
                data-testid="tag-rename"
                disabled={!renamed || rename.isPending}
                isLoading={rename.isPending}
                loadingText={t("tags.tag.renaming")}
              >
                {t("tags.tag.rename")}
              </Button>
            </div>
          </form>
        </SettingsSection>

        <SettingsSection title={t("tags.delete.heading")} testId="tag-delete-section">
          {confirmingDelete ? (
            <ConfirmBlock
              testId="tag-delete-confirm"
              question={t("tags.delete.question", { name: tag.name })}
              consequence={t("tags.delete.consequence")}
              error={del.isError ? errorMessage(del.error, t("tags.delete.failed")) : null}
              errorTestId="tag-delete-error"
              confirmTestId="tag-delete-confirm-button"
              confirmLabel={t("tags.delete.confirm")}
              pendingLabel={t("tags.delete.deleting")}
              isPending={del.isPending}
              onConfirm={async () => {
                try {
                  await del.mutateAsync({ groupId, tagId });
                  finish({ to: "/groups/$groupId/tags", params: { groupId } });
                } catch {
                  // Shown through `del.isError`.
                }
              }}
              cancel={{
                testId: "tag-delete-cancel",
                disabled: del.isPending,
                onClick: () => {
                  del.reset();
                  setConfirmingDelete(false);
                },
              }}
            />
          ) : (
            <div>
              <Button variant="danger" data-testid="tag-delete" onClick={() => setConfirmingDelete(true)}>
                {t("tags.delete.confirm")}
              </Button>
            </div>
          )}
        </SettingsSection>
      </PageColumn>
    </PageShell>
  );
});
