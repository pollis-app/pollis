import React from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupRoles } from "../hooks/queries/useGroupRoles";
import { PageShell } from "../components/Layout/PageShell";
import { Button } from "../components/ui/Button";
import { NavigableList } from "../components/ui/NavigableList";
import { PageColumn } from "../components/ui/PageColumn";
import { errorMessage } from "../utils/errorMessage";
import { roleSummary } from "../utils/roles";

/** Group menu → Roles (#294): the built-in Admin role and the group's own roles. Every member sees
 * them and opens each to see who has it (#2580); only admins get "New role". */
export const RolesPage: React.FC = () => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { groupId } = useParams({ from: "/groups/$groupId/roles" });
  const { group, isAdmin, isLoading: groupLoading } = useBotGroup(groupId);
  const { data: tags = [], isLoading, isError, error } = useGroupRoles(groupId);

  if (groupLoading || !group) {
    return null;
  }

  const openRole = (roleId: string) =>
    navigate({ to: "/groups/$groupId/roles/$roleId", params: { groupId, roleId } });

  return (
    <PageShell title={t("roles.pageTitle", { group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="roles-page">
        <p className="text-body text-muted">{t("roles.intro")}</p>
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
          {isAdmin ? (
            <div>
              <Button
                data-testid="roles-new"
                activateOn="press"
                onClick={() => navigate({ to: "/groups/$groupId/roles/new", params: { groupId } })}
              >
                {t("roles.new")}
              </Button>
            </div>
          ) : (
            <p className="text-secondary text-muted" data-testid="roles-admins-manage">
              {t("roles.adminOnly")}
            </p>
          )}
        </div>
      </PageColumn>
    </PageShell>
  );
};
