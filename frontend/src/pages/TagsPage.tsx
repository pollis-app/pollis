import React from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { useBotGroup } from "../hooks/queries/useBots";
import { useGroupTags } from "../hooks/queries/useGroupTags";
import { PageShell } from "../components/Layout/PageShell";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { NavigableList } from "../components/ui/NavigableList";
import { PageColumn } from "../components/ui/PageColumn";
import { errorMessage } from "../utils/errorMessage";
import { tagSummary } from "../utils/tags";

/** Group settings → Tags (#294): the group's tags, and "New tag". Admins only, as Bots. */
export const TagsPage: React.FC = () => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { groupId } = useParams({ from: "/groups/$groupId/tags" });
  const { group, isAdmin, isLoading: groupLoading } = useBotGroup(groupId);
  const { data: tags = [], isLoading, isError, error } = useGroupTags(isAdmin ? groupId : null);

  if (groupLoading || !group) {
    return null;
  }

  const openTag = (tagId: string) =>
    navigate({ to: "/groups/$groupId/tags/$tagId", params: { groupId, tagId } });

  return (
    <PageShell title={t("tags.pageTitle", { group: group.name })} scrollable>
      <PageColumn spacing="sections" paneTestId="tags-page">
        <p className="text-body text-muted">{t("tags.intro")}</p>
        {!isAdmin ? (
          <EmptyState background={false} testId="tags-admin-only">
            {t("tags.adminOnly")}
          </EmptyState>
        ) : (
          <div className="flex flex-col gap-4">
            {isError && (
              <p data-testid="tags-error" role="alert" className="text-secondary text-danger">
                {errorMessage(error, t("tags.loadFailed"))}
              </p>
            )}
            <NavigableList
              items={tags}
              isLoading={isLoading}
              emptyLabel={t("tags.empty")}
              testId="tags-list"
              autoFocus={false}
              getKey={(tag) => tag.id}
              rowTestId={(tag) => `tag-row-${tag.name}`}
              activateRowOn="press"
              onClickRow={(tag) => openTag(tag.id)}
              onEnterRow={(tag) => openTag(tag.id)}
              renderRow={(tag) => (
                <span className="flex min-w-0 flex-1 flex-col">
                  <bdi className="truncate text-fg">@{tag.name}</bdi>
                  <span className="truncate text-secondary text-muted" data-testid={`tag-summary-${tag.name}`}>
                    {tagSummary(tag, t)}
                  </span>
                </span>
              )}
            />
            <div>
              <Button
                data-testid="tags-new"
                activateOn="press"
                onClick={() => navigate({ to: "/groups/$groupId/tags/new", params: { groupId } })}
              >
                {t("tags.new")}
              </Button>
            </div>
          </div>
        )}
      </PageColumn>
    </PageShell>
  );
};
