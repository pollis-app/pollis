import React from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupRoles } from "../hooks/queries/useGroupRoles";
import { PageShell } from "../components/Layout/PageShell";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { NavigableList } from "../components/ui/NavigableList";
import { PageColumn } from "../components/ui/PageColumn";
import { errorMessage } from "../utils/errorMessage";
import { roleSummary } from "../utils/roles";

/** Group menu → Roles (#294): the built-in Admin role, the group's own roles, and "New role".
 * Admins only, as Bots. */
export const RolesPage: React.FC = () => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { groupId } = useParams({ from: "/groups/$groupId/roles" });
  const { group, isAdmin, isLoading: groupLoading } = useBotGroup(groupId);
  const { data: tags = [], isLoading, isError, error } = useGroupRoles(isAdmin ? groupId : null);

  if (groupLoading || !group) {
    return null;
  }

  const openRole = (roleId: string) =>
    navigate({ to: "/groups/$groupId/roles/$roleId", params: { groupId, roleId } });

  return (
    <PageShell title={t("roles.pageTitle", { group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="roles-page">
        <p className="text-body text-muted">{t("roles.intro")}</p>
        {!isAdmin ? (
          <EmptyState background={false} testId="roles-admin-only">
            {t("roles.adminOnly")}
          </EmptyState>
        ) : (
          <div className="flex flex-col gap-4">
            {isError && (
              <p data-testid="roles-error" role="alert" className="text-secondary text-danger">
                {errorMessage(error, t("roles.loadFailed"))}
              </p>
            )}
            <NavigableList
              items={tags}
              isLoading={isLoading}
              testId="roles-list"
              autoFocus={false}
              getKey={(tag) => tag.id}
              rowTestId={(tag) => `role-row-${tag.name}`}
              activateRowOn="press"
              onClickRow={(tag) => openRole(tag.id)}
              onEnterRow={(tag) => openRole(tag.id)}
              renderRow={(tag) => (
                <span className="flex min-w-0 flex-1 flex-col">
                  <bdi className="truncate text-fg">@{tag.name}</bdi>
                  <span className="truncate text-secondary text-muted" data-testid={`role-summary-${tag.name}`}>
                    {roleSummary(tag, t)}
                  </span>
                </span>
              )}
            />
            <div>
              <Button
                data-testid="roles-new"
                activateOn="press"
                onClick={() => navigate({ to: "/groups/$groupId/roles/new", params: { groupId } })}
              >
                {t("roles.new")}
              </Button>
            </div>
          </div>
        )}
      </PageColumn>
    </PageShell>
  );
};
