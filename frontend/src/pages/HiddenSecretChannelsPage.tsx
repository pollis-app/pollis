import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { useDeleteChannel, useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { SettingsSection } from "../components/ui/SettingsSection";
import { ConfirmBlock } from "../components/ui/ConfirmBlock";
import { Button } from "../components/ui/Button";
import { EmptyState } from "../components/ui/EmptyState";
import { errorMessage } from "../utils/errorMessage";

/**
 * The secret channels an admin is not in (#2555), as the group's policy allows: under `count`
 * only how many, each a row it can delete. Never their members or messages.
 */
export const HiddenSecretChannelsPage: React.FC = () => {
  const { t } = useTranslation("channels");
  const { groupId } = useParams({ from: "/groups/$groupId/secret-channels" });
  const { data: tree } = useUserGroupsWithChannels();
  const group = tree?.find((g) => g.id === groupId);
  const del = useDeleteChannel();
  const [confirming, setConfirming] = useState<string | null>(null);

  const hidden = group?.current_user_role === "admin" ? group.hidden_secret_channels : [];

  return (
    <PageShell title={group ? t("secret.admin.pageTitle", { group: group.name }) : t("secret.admin.menuRow")} scrollable>
      <PageColumn spacing="sections" paneTestId="hidden-secret-page">
        {hidden.length === 0 ? (
          <EmptyState testId="hidden-secret-empty" background={false}>
            {t("secret.admin.none")}
          </EmptyState>
        ) : (
          <SettingsSection
            title={t("secret.admin.count", { count: hidden.length })}
            description={t("secret.admin.lead")}
            testId="hidden-secret-section"
            titleTestId="hidden-secret-count"
          >
            <ul className="flex flex-col gap-4" data-testid="hidden-secret-list">
              {hidden.map((h) => {
                const label = h.name ?? t("secret.admin.rowLabel");
                return (
                  <li key={h.id} data-testid={`hidden-secret-${h.id}`} className="flex flex-col gap-3">
                    {confirming === h.id ? (
                      <ConfirmBlock
                        testId={`hidden-secret-confirm-${h.id}`}
                        question={h.name ? t("secret.admin.deleteQuestionNamed", { name: h.name }) : t("secret.admin.deleteQuestion")}
                        consequence={t("secret.admin.deleteConsequence")}
                        error={del.isError && del.variables?.channelId === h.id ? errorMessage(del.error, t("secret.admin.deleteFailed")) : null}
                        confirmTestId={`hidden-secret-confirm-button-${h.id}`}
                        confirmLabel={t("secret.admin.delete")}
                        pendingLabel={t("secret.admin.deleting")}
                        isPending={del.isPending}
                        onConfirm={async () => {
                          try {
                            await del.mutateAsync({ groupId, channelId: h.id });
                            setConfirming(null);
                          } catch {
                            // Shown through `del.isError`.
                          }
                        }}
                        cancel={{
                          testId: `hidden-secret-cancel-${h.id}`,
                          disabled: del.isPending,
                          onClick: () => {
                            del.reset();
                            setConfirming(null);
                          },
                        }}
                      />
                    ) : (
                      <div className="flex items-center gap-3 min-w-0">
                        <span className="flex-1 min-w-0 truncate text-body text-fg">{label}</span>
                        {h.member_count != null && (
                          <span className="shrink-0 text-secondary text-muted">
                            {t("secret.admin.memberCount", { count: h.member_count })}
                          </span>
                        )}
                        <Button
                          size="sm"
                          variant="danger"
                          data-testid={`hidden-secret-delete-${h.id}`}
                          disabled={del.isPending}
                          onClick={() => {
                            del.reset();
                            setConfirming(h.id);
                          }}
                        >
                          {t("secret.admin.delete")}
                        </Button>
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          </SettingsSection>
        )}
      </PageColumn>
    </PageShell>
  );
};
