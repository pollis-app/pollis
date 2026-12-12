import React, { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { dialogOpen, invoke } from "../bridge";
import { PageShell } from "../components/Layout/PageShell";
import { PageColumn } from "../components/ui/PageColumn";
import { FormLead } from "../components/ui/FormLead";
import { Button } from "../components/ui/Button";
import { RadioList } from "../components/ui/RadioList";
import { Switch } from "../components/ui/Switch";
import { LoadingSpinner } from "../components/ui/LoaderSpinner";
import { ImportPlanView } from "../components/Import/ImportPlanView";
import { ImportResultView } from "../components/Import/ImportResultView";
import { ImportHistoryView } from "../components/Import/ImportHistoryView";
import { appStore } from "../stores/appStore";
import { groupQueryKeys } from "../hooks/queries/useGroups";
import { errorMessage } from "../utils/errorMessage";
import {
  HISTORY_SOURCES,
  IMPORT_PICKS,
  IMPORT_SOURCES,
  IMPORT_TARGET_NEW,
  type ImportApplyOptions,
  type ImportPick,
  type ImportPreview,
  type ImportResult,
  type ImportSource,
} from "../types/import";

/** `?source=` (opened from a group's Bring in history, #1180) and `?group=` (the group to import into). */
interface ImportSearch {
  source?: ImportSource;
  group?: string;
}

export function validateImportSearch(search: Record<string, unknown>): ImportSearch {
  const out: ImportSearch = {};
  if (typeof search.source === "string" && (IMPORT_SOURCES as readonly string[]).includes(search.source)) {
    out.source = search.source as ImportSource;
  }
  if (typeof search.group === "string" && search.group) {
    out.group = search.group;
  }
  return out;
}

/**
 * The one import page: choose the source (#1179 Slack), choose its export, read the dry run, choose
 * where it goes, apply the structure, then bring the message history with progress. A page, never a
 * dialog; nothing is written before Import.
 */
export const ImportPage: React.FC = observer(() => {
  const { t } = useTranslation("import");
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const userId = appStore.currentUser?.id ?? null;
  const search = useSearch({ strict: false }) as ImportSearch;
  const [source, setSource] = useState<ImportSource>(search.source ?? IMPORT_SOURCES[0]);
  const slack = source === "slack";

  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [reading, setReading] = useState(false);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [inviteByEmail, setInviteByEmail] = useState(true);
  // A newer read wins over a slower older one.
  const readSeq = useRef(0);

  const read = async (path: string, target: string | null, includeArchived: boolean) => {
    if (!userId) {
      return;
    }
    const seq = ++readSeq.current;
    setReading(true);
    setError(null);
    try {
      const p = await invoke<ImportPreview>("import_preview", { source, path, userId, target, includeArchived });
      if (seq === readSeq.current) {
        setPreview(p);
      }
    } catch (err) {
      if (seq === readSeq.current) {
        setError(t("page.readFailed", { message: errorMessage(err) }));
      }
    } finally {
      if (seq === readSeq.current) {
        setReading(false);
      }
    }
  };

  const choose = async (pick: ImportPick) => {
    const title = t(`${source}.${pick.labelKey}`);
    const picked = await dialogOpen(
      pick.kind === "folder"
        ? { directory: true, title }
        : { title, filters: [{ name: t(`${source}.fileFilter`), extensions: pick.extensions ?? [] }] },
    );
    if (typeof picked !== "string") {
      return;
    }
    setResult(null);
    setPreview(null);
    // From a group's Bring in history: into that group.
    await read(picked, search.group ?? null, false);
  };

  const target = preview ? (preview.target?.group_id ?? IMPORT_TARGET_NEW) : IMPORT_TARGET_NEW;
  const plan = preview?.plan;
  const sendsInvites = slack && inviteByEmail && (plan?.totals.people_with_email ?? 0) > 0;

  const apply = async () => {
    if (!preview || !userId) {
      return;
    }
    setApplying(true);
    setError(null);
    try {
      const options: ImportApplyOptions = { include_archived: preview.include_archived, invite_by_email: sendsInvites };
      const r = await invoke<ImportResult>("import_apply", { source, path: preview.path, userId, target, options });
      setResult(r);
      // The sidebar tree (groups, channels, categories), the emoji the picker offers, and the invites sent.
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.userGroupsWithChannels(userId) });
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.userGroups(userId) });
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.channels(r.group_id) });
      queryClient.invalidateQueries({ queryKey: ["emoji"] });
    } catch (err) {
      setError(t("page.applyFailed", { message: errorMessage(err) }));
    } finally {
      setApplying(false);
    }
  };

  // Email invites may still reach someone who joined Pollis since, so a run that sends them is never "nothing".
  const nothingToDo =
    !!plan &&
    !!preview?.target &&
    !sendsInvites &&
    plan.totals.to_create_categories + plan.totals.to_create_channels + plan.totals.to_upload_emoji === 0;
  const archivedCount = plan
    ? plan.totals.archived_skipped + plan.channels.filter((c) => c.archived).length
    : 0;
  const withCategories = source === "discord";
  const switchSource = (next: string) => {
    if (next === source) {
      return;
    }
    readSeq.current++;
    setSource(next as ImportSource);
    setPreview(null);
    setResult(null);
    setError(null);
    setReading(false);
  };

  return (
    <PageShell title={t("page.title")} scrollable>
      <PageColumn spacing="sections" paneTestId="import-page">
        {IMPORT_SOURCES.length > 1 && (
          <div className="flex flex-col gap-2">
            <h3 className="text-heading font-semibold text-fg">{t("page.sourceTitle")}</h3>
            <RadioList
              aria-label={t("page.sourceTitle")}
              data-testid="import-source"
              value={source}
              onChange={switchSource}
              options={IMPORT_SOURCES.map((s) => ({
                value: s,
                label: t(`sourceName.${s}`),
                detail: t(`${s}.sourceDetail`),
                disabled: reading || applying,
              }))}
            />
          </div>
        )}

        <div className="flex flex-col gap-2" data-testid={`${source}-import-page`}>
          <FormLead title={t(`${source}.leadTitle`)}>{t(`${source}.lead`)}</FormLead>
          <p className="text-secondary leading-relaxed text-muted">{t(`${source}.howTo`)}</p>
        </div>

        <div className="flex flex-col gap-2">
          <div className="flex flex-wrap gap-2">
            {IMPORT_PICKS[source].map((pick, i) => (
              <Button
                key={pick.kind}
                variant={preview || i > 0 ? "ghost" : "primary"}
                onClick={() => choose(pick)}
                disabled={reading || applying}
                data-testid={`import-choose-${pick.kind}`}
              >
                {t(`${source}.${pick.labelKey}`)}
              </Button>
            ))}
          </div>
          {preview && (
            <p className="text-secondary text-muted break-all" data-testid="import-folder">
              {t("page.export")}: <span className="font-machine">{preview.path}</span>
            </p>
          )}
          {reading && (
            <p className="flex items-center gap-2 text-secondary text-muted" data-testid="import-reading">
              <LoadingSpinner size="sm" />
              {t("page.reading")}
            </p>
          )}
          {error && (
            <p className="text-secondary text-danger" data-testid="import-error">
              {error}
            </p>
          )}
        </div>

        {result && (
          <ImportResultView
            result={result}
            withCategories={withCategories}
            onOpenGroup={() => {
              appStore.setSelectedGroupId(result.group_id);
              navigate({ to: "/groups/$groupId", params: { groupId: result.group_id } });
            }}
          />
        )}

        {result && HISTORY_SOURCES.has(source) && preview && userId && (
          <ImportHistoryView
            source={source}
            path={preview.path}
            plan={preview.plan}
            groupId={result.group_id}
            userId={userId}
          />
        )}

        {preview && plan && !result && (
          <>
            <p className="text-body text-fg" data-testid="import-summary">
              {t(withCategories ? "page.summary" : "page.summaryNoCategories", {
                name: plan.group.name,
                categories: plan.totals.categories,
                channels: plan.totals.channels,
                emoji: plan.totals.emoji,
                people: plan.totals.people,
              })}
            </p>

            {preview.candidates.length > 0 && (
              <div className="flex flex-col gap-2">
                <h3 className="text-heading font-semibold text-fg">{t("page.targetTitle")}</h3>
                <RadioList
                  aria-label={t("page.targetTitle")}
                  data-testid="import-target"
                  value={target}
                  onChange={(v) => {
                    if (v !== target) {
                      void read(preview.path, v, preview.include_archived);
                    }
                  }}
                  options={[
                    ...preview.candidates.map((c) => ({
                      value: c.group_id,
                      label: t("page.targetExisting", { name: c.name }),
                      detail: t("page.targetExistingDetail"),
                      disabled: reading,
                    })),
                    {
                      value: IMPORT_TARGET_NEW,
                      label: t("page.targetNew", { name: plan.group.name }),
                      detail: t("page.targetNewDetail"),
                      disabled: reading,
                    },
                  ]}
                />
              </div>
            )}

            {slack && archivedCount > 0 && (
              <div className="flex flex-col gap-2">
                <h3 className="text-heading font-semibold text-fg">{t("slack.archivedTitle")}</h3>
                <Switch
                  label={t("slack.includeArchived")}
                  description={
                    preview.include_archived
                      ? t("slack.includeArchivedOn")
                      : t("slack.includeArchivedDetail", { count: archivedCount })
                  }
                  checked={preview.include_archived}
                  disabled={reading || applying}
                  onChange={(on) => void read(preview.path, target, on)}
                  data-testid="import-include-archived"
                />
              </div>
            )}

            {slack && plan.totals.people_with_email > 0 && (
              <div className="flex flex-col gap-2">
                <h3 className="text-heading font-semibold text-fg">{t("slack.inviteTitle")}</h3>
                <Switch
                  label={t("slack.inviteByEmail")}
                  description={t("slack.inviteByEmailDetail", { count: plan.totals.people_with_email })}
                  checked={inviteByEmail}
                  disabled={applying}
                  onChange={setInviteByEmail}
                  data-testid="import-invite-by-email"
                />
              </div>
            )}

            {nothingToDo && (
              <p className="text-secondary text-muted" data-testid="import-nothing-to-do">
                {t("page.nothingToDo")}
              </p>
            )}

            <div>
              <Button
                onClick={apply}
                isLoading={applying}
                loadingText={t("page.applying")}
                disabled={reading}
                data-testid="import-apply"
              >
                {preview.target ? t("page.applyMore") : t("page.apply")}
              </Button>
            </div>

            <ImportPlanView plan={plan} inviteSheet={preview.invite_sheet} />
          </>
        )}
      </PageColumn>
    </PageShell>
  );
});
