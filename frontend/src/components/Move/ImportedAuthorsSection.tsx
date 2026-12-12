import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/Button";
import { RadioList } from "../ui/RadioList";
import { FormActions } from "../ui/FormActions";
import { useAssignImportedAuthor, useImportedAuthors } from "../../hooks/queries/useDiscordMove";
import { useGroupMembers } from "../../hooks/queries/useGroups";
import { useGroupAliases } from "../../hooks/queries/useGroupAliases";
import { aliasName } from "../../utils/groupAlias";
import { isBotUser } from "../../utils/bots";
import { errorMessage } from "../../utils/errorMessage";
import type { ImportedAuthor } from "../../types/discordMove";

interface ImportedAuthorsSectionProps {
  groupId: string;
  isAdmin: boolean;
}

const authorKey = (a: ImportedAuthor) => `${a.source}:${a.external_id}`;

/**
 * The member list's people from Discord (#1180): authors whose messages came over and who have not
 * claimed them, then those an admin assigned. An admin assigns one in place (desktop has no
 * dialogs): the row opens a pick-one list of members. Hidden in a group with no imported history.
 */
export const ImportedAuthorsSection: React.FC<ImportedAuthorsSectionProps> = ({ groupId, isAdmin }) => {
  const { t } = useTranslation("import");
  const { data: authors = [], isError, error } = useImportedAuthors(groupId);
  const { data: members = [] } = useGroupMembers(groupId);
  const aliases = useGroupAliases(groupId);
  const assign = useAssignImportedAuthor(groupId);
  const [open, setOpen] = useState<string | null>(null);
  const [pick, setPick] = useState<string | null>(null);

  if (isError) {
    return (
      <p className="px-4 pt-4 text-secondary text-danger" role="alert" data-testid="imported-authors-error">
        {errorMessage(error, t("move.authors.loadFailed"))}
      </p>
    );
  }
  const unclaimed = authors.filter((a) => !a.claimed_by);
  const assigned = authors.filter((a) => a.claimed_by && a.assigned_by_admin);
  if (unclaimed.length === 0 && assigned.length === 0) {
    return null;
  }
  const people = members.filter((m) => !isBotUser(m));
  const memberName = (userId: string) => {
    const m = members.find((x) => x.user_id === userId);
    return aliasName(aliases, userId, m ? m.display_name || m.username || userId : userId);
  };
  const authorName = (a: ImportedAuthor) => (a.deleted ? t("move.authors.deleted") : a.display_name);
  const busyKey = assign.isPending && assign.variables ? `${assign.variables.source}:${assign.variables.externalId}` : null;

  const row = (a: ImportedAuthor, detail: string, control: React.ReactNode) => (
    <div className="flex items-center gap-3 px-4 py-2">
      <span className="flex-1 min-w-0 flex flex-col gap-0.5">
        <bdi className="truncate text-fg" data-testid={`imported-author-name-${a.external_id}`}>
          {authorName(a)}
        </bdi>
        <span className="truncate text-secondary text-muted">{detail}</span>
      </span>
      {control}
    </div>
  );

  return (
    <>
      {unclaimed.length > 0 && (
        <section data-testid="imported-authors" className="flex-none flex flex-col pt-4">
          <h2 className="px-4 pb-2 text-secondary font-mono font-medium text-dim">{t("move.authors.heading")}</h2>
          <ul className="flex flex-col">
            {unclaimed.map((a) => {
              const key = authorKey(a);
              const editing = open === key;
              return (
                <li key={key} data-testid={`imported-author-${a.external_id}`}>
                  {row(
                    a,
                    t("move.authors.messages", { count: a.message_count }),
                    isAdmin && !a.deleted && !editing ? (
                      <Button
                        size="sm"
                        variant="secondary"
                        data-testid={`imported-author-assign-${a.external_id}`}
                        aria-label={t("move.authors.assignLabel", { name: authorName(a) })}
                        onClick={() => {
                          assign.reset();
                          setPick(null);
                          setOpen(key);
                        }}
                      >
                        {t("move.authors.assign")}
                      </Button>
                    ) : null,
                  )}
                  {editing && (
                    <div className="flex flex-col gap-4 px-4 pt-2 pb-4" data-testid={`imported-author-panel-${a.external_id}`}>
                      <p className="text-secondary text-dim">{t("move.authors.assignLead", { name: authorName(a) })}</p>
                      {people.length === 0 ? (
                        <p className="text-secondary text-muted">{t("move.authors.noMembers")}</p>
                      ) : (
                        <RadioList
                          aria-label={t("move.authors.assignLabel", { name: authorName(a) })}
                          data-testid={`imported-author-pick-${a.external_id}`}
                          value={pick}
                          onChange={setPick}
                          options={people.map((m) => ({
                            value: m.user_id,
                            label: memberName(m.user_id),
                            detail: m.username ? `@${m.username}` : undefined,
                            disabled: assign.isPending,
                          }))}
                        />
                      )}
                      {assign.isError && (
                        <p className="text-secondary text-danger" role="alert" data-testid="imported-author-assign-error">
                          {errorMessage(assign.error, t("move.authors.assignFailed"))}
                        </p>
                      )}
                      <FormActions
                        cancel={{
                          testId: `imported-author-cancel-${a.external_id}`,
                          disabled: assign.isPending,
                          onClick: () => {
                            assign.reset();
                            setOpen(null);
                          },
                        }}
                      >
                        <Button
                          data-testid={`imported-author-assign-submit-${a.external_id}`}
                          disabled={!pick || assign.isPending}
                          isLoading={busyKey === key}
                          loadingText={t("move.authors.assigning")}
                          onClick={() => {
                            if (pick && !assign.isPending) {
                              assign.mutate(
                                { source: a.source, externalId: a.external_id, userId: pick },
                                { onSuccess: () => setOpen(null) },
                              );
                            }
                          }}
                        >
                          {t("move.authors.assignSubmit")}
                        </Button>
                      </FormActions>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {assigned.length > 0 && (
        <section data-testid="imported-authors-assigned" className="flex-none flex flex-col pt-4">
          <h2 className="px-4 pb-2 text-secondary font-mono font-medium text-dim">{t("move.authors.assignedHeading")}</h2>
          <ul className="flex flex-col">
            {assigned.map((a) => {
              const key = authorKey(a);
              return (
                <li key={key} data-testid={`imported-author-${a.external_id}`}>
                  {row(
                    a,
                    t("move.authors.assignedTo", { name: memberName(a.claimed_by ?? "") }),
                    isAdmin ? (
                      <Button
                        size="sm"
                        variant="secondary"
                        data-testid={`imported-author-unassign-${a.external_id}`}
                        disabled={assign.isPending && busyKey !== key}
                        isLoading={busyKey === key}
                        loadingText={t("move.authors.unassigning")}
                        onClick={() => {
                          if (!assign.isPending) {
                            assign.mutate({ source: a.source, externalId: a.external_id, userId: null });
                          }
                        }}
                      >
                        {t("move.authors.unassign")}
                      </Button>
                    ) : null,
                  )}
                </li>
              );
            })}
          </ul>
        </section>
      )}
    </>
  );
};
