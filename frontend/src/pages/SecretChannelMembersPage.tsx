import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { observer } from "mobx-react-lite";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import {
  useLeaveSecretChannel,
  useSecretChannelMembers,
  useSecretChannelRoles,
  useSetSecretChannelRoles,
} from "../hooks/queries/useSecretChannels";
import { useGroupRoles } from "../hooks/queries/useGroupRoles";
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
import { formatList } from "../utils/listFormat";
import { roleHandles } from "../utils/roles";

/**
 * A secret channel's people (#2555): who is in it, Add people, and Leave. Only members reach it;
 * the last one out deletes the channel and its history, which the confirmation says. #2581: the
 * roles it is given to, which an admin takes off here, and who is in it through one. Someone a
 * role keeps in it cannot leave: the Leave section says why instead.
 */
export const SecretChannelMembersPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { finish } = useFinishFlow();
  const { groupId, channelId } = useParams({ from: "/groups/$groupId/channels/$channelId/members" });
  const { data: tree } = useUserGroupsWithChannels();
  const channel = tree?.find((g) => g.id === groupId)?.channels.find((c) => c.id === channelId);
  const { data: members = [], isLoading, error } = useSecretChannelMembers(channel ? channelId : null);
  const { data: linked = [] } = useSecretChannelRoles(channel ? channelId : null);
  const { data: tags = [] } = useGroupRoles(channel ? groupId : null);
  const setRoles = useSetSecretChannelRoles();
  const leave = useLeaveSecretChannel();
  const [confirmingLeave, setConfirmingLeave] = useState(false);
  const me = appStore.currentUser?.id;
  const isAdmin = tree?.find((g) => g.id === groupId)?.current_user_role === "admin";
  const myRoles = members.find((m) => m.user_id === me)?.role_ids ?? [];
  const linkedRoles = tags.filter((tag) => linked.includes(tag.id));
  const removingRole = setRoles.isPending ? setRoles.variables?.removing : undefined;
  const through = (ids: string[]) => formatList(roleHandles(tags, ids), activeLocale());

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
                <PersonRow
                  key={m.user_id}
                  person={m}
                  isSelf={m.user_id === me}
                  testId={`secret-member-${m.user_id}`}
                  note={m.role_ids.length > 0 ? t("secret.members.throughRole", { roles: through(m.role_ids) }) : undefined}
                />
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
              {isAdmin ? t("secret.members.addPeopleOrRoles") : t("secret.members.addPeople")}
            </Button>
          </div>
        </SettingsSection>

        {(isAdmin || linkedRoles.length > 0) && (
          <SettingsSection
            title={t("secret.roles.heading")}
            description={t("secret.roles.lead")}
            testId="secret-roles-section"
          >
            {linkedRoles.length === 0 ? (
              <p className="text-secondary text-muted" data-testid="secret-roles-empty">
                {t("secret.roles.empty")}
              </p>
            ) : (
              <ul className="flex flex-col gap-3" data-testid="secret-roles-list">
                {linkedRoles.map((tag) => (
                  <li key={tag.id} className="flex items-center gap-3 min-w-0" data-testid={`secret-role-${tag.name}`}>
                    <bdi className="truncate text-body text-fg">@{tag.name}</bdi>
                    <span className="truncate text-secondary text-muted">
                      {t("roles.people", { count: tag.member_ids.length })}
                    </span>
                    {isAdmin && (
                      <>
                        <span className="flex-1" />
                        <Button
                          size="sm"
                          variant="danger"
                          data-testid={`secret-role-remove-${tag.name}`}
                          aria-label={t("secret.roles.removeLabel", { role: tag.name })}
                          disabled={setRoles.isPending}
                          isLoading={removingRole === tag.id}
                          loadingText={t("secret.roles.removing")}
                          onClick={() =>
                            setRoles.mutate({ channelId, roleIds: linked.filter((r) => r !== tag.id), removing: tag.id })
                          }
                        >
                          {t("secret.roles.remove")}
                        </Button>
                      </>
                    )}
                  </li>
                ))}
              </ul>
            )}
            {setRoles.isError && (
              <p role="alert" className="text-secondary text-danger" data-testid="secret-roles-error">
                {errorMessage(setRoles.error, t("secret.roles.removeFailed"))}
              </p>
            )}
          </SettingsSection>
        )}

        <SettingsSection title={t("secret.leave.heading")} testId="secret-leave-section">
          {myRoles.length > 0 ? (
            <p className="text-secondary text-dim" data-testid="secret-leave-through-role">
              {t("secret.leave.throughRole", { roles: through(myRoles) })}
            </p>
          ) : confirmingLeave ? (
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
