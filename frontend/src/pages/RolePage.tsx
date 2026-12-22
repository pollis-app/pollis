import React, { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupMembers } from "../hooks/queries/useGroups";
import {
  useDeleteGroupRole,
  useGroupRoles,
  useSetGroupRoleMembers,
  useUpdateGroupRole,
} from "../hooks/queries/useGroupRoles";
import { appStore } from "../stores/appStore";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { SettingsSection } from "../components/ui/SettingsSection";
import { ConfirmBlock } from "../components/ui/ConfirmBlock";
import { Button } from "../components/ui/Button";
import { TextInput } from "../components/ui/TextInput";
import { EmptyState } from "../components/ui/EmptyState";
import { PersonRow } from "../components/Channels/PersonRow";
import { RoleMentionChoice } from "../components/Roles/RoleMentionChoice";
import { errorMessage } from "../utils/errorMessage";
import { activeLocale } from "../utils/format";
import { memberName } from "../utils/secretChannels";

/**
 * One role (#294): its people and who may mention it, for every member to read (#2580); an admin
 * also gets Add people, Remove, the mention choice, its name and Delete. Laid out as a secret
 * channel's members page.
 */
export const RolePage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { finish } = useFinishFlow();
  const { groupId, roleId } = useParams({ from: "/groups/$groupId/roles/$roleId" });
  const { group, isAdmin } = useBotGroup(groupId);
  const { data: tags, isLoading } = useGroupRoles(groupId);
  const { data: roster = [] } = useGroupMembers(groupId);
  const tag = tags?.find((x) => x.id === roleId);
  const update = useUpdateGroupRole();
  const rename = useUpdateGroupRole();
  const setMembers = useSetGroupRoleMembers();
  const del = useDeleteGroupRole();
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

  if (!group) {
    return null;
  }

  if (!tag) {
    return (
      <PageShell title={t("nav:breadcrumb.role")}>
        {isLoading ? null : <EmptyState testId="role-gone">{t("roles.notFound")}</EmptyState>}
      </PageShell>
    );
  }

  const renamed = name.trim() !== "" && name.trim() !== tag.name;
  const removing = setMembers.isPending ? setMembers.variables?.remove[0] : undefined;

  return (
    <PageShell title={t("roles.role.pageTitle", { name: tag.name, group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="role-page">
        <SettingsSection
          title={t("roles.people", { count: people.length })}
          description={
            tag.builtin ? t("roles.role.adminLead") : tag.discord_role_id ? t("roles.role.fromDiscordLead") : undefined
          }
          testId="role-members-section"
        >
          {people.length === 0 ? (
            <p className="text-secondary text-muted" data-testid="role-members-empty">
              {t("roles.role.membersEmpty")}
            </p>
          ) : (
            <ul className="flex flex-col gap-3" data-testid="role-members-list">
              {people.map((m) => (
                <PersonRow
                  key={m.user_id}
                  person={m}
                  isSelf={m.user_id === me}
                  testId={`role-member-${m.user_id}`}
                  action={
                  // Admins only. The Admin role: no Remove on yourself, as the Members page has no
                  // role control for you.
                  !isAdmin || (tag.builtin && m.user_id === me) ? undefined : <Button
                    size="sm"
                    variant="danger"
                    data-testid={`role-member-remove-${m.user_id}`}
                    aria-label={t("roles.role.removeLabel", { name: memberName(m), role: tag.name })}
                    disabled={setMembers.isPending}
                    isLoading={removing === m.user_id}
                    loadingText={t("roles.role.removing")}
                    onClick={() => setMembers.mutate({ groupId, roleId, add: [], remove: [m.user_id] })}
                  >
                    {t("roles.role.remove")}
                  </Button>
                  }
                />
              ))}
            </ul>
          )}
          {setMembers.isError && (
            <p role="alert" className="text-secondary text-danger" data-testid="role-members-error">
              {errorMessage(setMembers.error, t("roles.role.removeFailed"))}
            </p>
          )}
          {isAdmin && <div>
            <Button
              variant="secondary"
              data-testid="role-members-add"
              activateOn="press"
              onClick={() => navigate({ to: "/groups/$groupId/roles/$roleId/add", params: { groupId, roleId } })}
            >
              {t("roles.role.addPeople")}
            </Button>
          </div>}
        </SettingsSection>

        <SettingsSection title={t("roles.mention.label")} testId="role-mention-section">
          {!isAdmin ? (
            <div className="flex flex-col gap-1" data-testid="role-mention-value">
              <p className="text-body text-fg">{tag.mentionable ? t("roles.mention.anyone") : t("roles.mention.admins")}</p>
              <p className="text-secondary text-dim">
                {tag.mentionable ? t("roles.mention.anyoneDetail") : t("roles.mention.adminsDetail")}
              </p>
            </div>
          ) : <RoleMentionChoice
            value={tag.mentionable}
            showLabel={false}
            onChange={(mentionable) => {
              if (mentionable !== tag.mentionable) {
                update.mutate({ groupId, roleId, mentionable });
              }
            }}
            testId="role-mention"
          />}
          {update.isError && (
            <p role="alert" className="text-secondary text-danger" data-testid="role-mention-error">
              {errorMessage(update.error, t("roles.mention.failed"))}
            </p>
          )}
        </SettingsSection>

        {isAdmin && !tag.builtin && <SettingsSection
          title={t("roles.name.label")}
          testId="role-name-section"
        >
          <form
            className="flex flex-col gap-4"
            data-testid="role-rename-form"
            onSubmit={async (e) => {
              e.preventDefault();
              if (!renamed || rename.isPending) {
                return;
              }
              try {
                await rename.mutateAsync({ groupId, roleId, name: name.trim() });
              } catch {
                // Shown through `rename.isError`.
              }
            }}
          >
            <TextInput
              ariaLabel={t("roles.name.label")}
              value={name}
              onChange={(v) => {
                rename.reset();
                setName(v);
              }}
              description={t("roles.name.hint")}
              error={rename.isError ? errorMessage(rename.error, t("roles.role.renameFailed")) : undefined}
              disabled={rename.isPending}
              id="role-name"
              data-testid="role-name"
            />
            <div>
              <Button
                type="submit"
                variant="secondary"
                data-testid="role-rename"
                disabled={!renamed || rename.isPending}
                isLoading={rename.isPending}
                loadingText={t("roles.role.renaming")}
              >
                {t("roles.role.rename")}
              </Button>
            </div>
          </form>
        </SettingsSection>}

        {isAdmin && !tag.builtin && <SettingsSection title={t("roles.delete.heading")} testId="role-delete-section">
          {confirmingDelete ? (
            <ConfirmBlock
              testId="role-delete-confirm"
              question={t("roles.delete.question", { name: tag.name })}
              consequence={t("roles.delete.consequence")}
              error={del.isError ? errorMessage(del.error, t("roles.delete.failed")) : null}
              errorTestId="role-delete-error"
              confirmTestId="role-delete-confirm-button"
              confirmLabel={t("roles.delete.confirm")}
              pendingLabel={t("roles.delete.deleting")}
              isPending={del.isPending}
              onConfirm={async () => {
                try {
                  await del.mutateAsync({ groupId, roleId });
                  finish({ to: "/groups/$groupId/roles", params: { groupId } });
                } catch {
                  // Shown through `del.isError`.
                }
              }}
              cancel={{
                testId: "role-delete-cancel",
                disabled: del.isPending,
                onClick: () => {
                  del.reset();
                  setConfirmingDelete(false);
                },
              }}
            />
          ) : (
            <div>
              <Button variant="danger" data-testid="role-delete" onClick={() => setConfirmingDelete(true)}>
                {t("roles.delete.confirm")}
              </Button>
            </div>
          )}
        </SettingsSection>}
      </PageColumn>
    </PageShell>
  );
});
