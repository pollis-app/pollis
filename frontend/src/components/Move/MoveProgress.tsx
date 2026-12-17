import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { FormLead } from "../ui/FormLead";
import { FormActions } from "../ui/FormActions";
import { Button } from "../ui/Button";
import { Switch } from "../ui/Switch";
import { ConfirmBlock } from "../ui/ConfirmBlock";
import { ProgressBar } from "../ui/ProgressBar";
import { SettingsSection } from "../ui/SettingsSection";
import {
  useFinishDiscordMove,
  useRemindDiscordMove,
  useUndoDiscordMove,
} from "../../hooks/queries/useDiscordMove";
import type { MoveStatus } from "../../types/discordMove";
import { etaMinutes, progressShare } from "../../utils/discordMove";
import { activeLocale } from "../../utils/format";
import { errorMessage } from "../../utils/errorMessage";

interface MoveProgressProps {
  groupId: string;
  status: MoveStatus;
}

type Confirming = "none" | "finish" | "undo";

/**
 * The move's progress card (#1180), live from the status event: channels, messages, files and
 * people moved. Its actions (#2545): Finish move (the primary; lock channels on by default) beside
 * Remind on Discord, then Delete copied history (the undo) apart in its own section. Finish and
 * Remove are each confirmed here in the page, never in a dialog.
 */
export const MoveProgress: React.FC<MoveProgressProps> = ({ groupId, status }) => {
  const { t } = useTranslation("import");
  const remind = useRemindDiscordMove(groupId);
  const finish = useFinishDiscordMove(groupId);
  const undo = useUndoDiscordMove(groupId);
  const [confirming, setConfirming] = useState<Confirming>("none");
  const [lock, setLock] = useState(true);
  const server = status.server_name ?? "";
  const live = status.state === "live";
  const n = (v: number) => v.toLocaleString(activeLocale());
  const count = (c: { done: number; total: number | null }) =>
    c.total === null ? t("move.progress.soFar", { done: n(c.done) }) : t("move.progress.ofTotal", { done: n(c.done), total: n(c.total) });
  const eta = etaMinutes(status);

  const rows: { id: string; label: string; value: string }[] = [
    { id: "channels", label: t("move.progress.channels"), value: count(status.channels) },
    { id: "messages", label: t("move.progress.messages"), value: count(status.messages) },
    { id: "files", label: t("move.progress.files"), value: count(status.files) },
    { id: "people", label: t("move.progress.people"), value: t("move.progress.ofTotal", { done: n(status.people.moved), total: n(status.people.total) }) },
  ];

  let actions: React.ReactNode;
  if (confirming === "finish") {
    actions = (
      <div className="flex flex-col gap-5" data-testid="move-finish-confirm">
        <div className="flex flex-col gap-1">
          <p className="text-body text-fg">{t("move.progress.finishQuestion", { server })}</p>
          <p className="text-secondary text-dim">{t("move.progress.finishLead")}</p>
        </div>
        <Switch
          label={t("move.progress.lock")}
          description={t("move.progress.lockDetail")}
          checked={lock}
          disabled={finish.isPending}
          onChange={setLock}
          data-testid="move-finish-lock"
        />
        {finish.isError && (
          <p className="text-secondary text-danger" role="alert" data-testid="move-finish-error">
            {errorMessage(finish.error, t("move.progress.finishFailed"))}
          </p>
        )}
        <FormActions
          cancel={{
            testId: "move-finish-cancel",
            disabled: finish.isPending,
            autoFocus: true,
            onClick: () => {
              finish.reset();
              setConfirming("none");
            },
          }}
        >
          <Button
            data-testid="move-finish-submit"
            isLoading={finish.isPending}
            loadingText={t("move.progress.finishing")}
            disabled={finish.isPending}
            onClick={() => {
              if (!finish.isPending) {
                finish.mutate(lock, { onSuccess: () => setConfirming("none") });
              }
            }}
          >
            {t("move.progress.finish")}
          </Button>
        </FormActions>
      </div>
    );
  } else if (confirming === "undo") {
    actions = (
      <ConfirmBlock
        testId="move-undo-confirm"
        question={t("move.progress.undoQuestion", { server })}
        consequence={t("move.progress.undoConsequence")}
        confirmLabel={t("move.progress.undo")}
        pendingLabel={t("move.progress.undoing")}
        isPending={undo.isPending}
        confirmTestId="move-undo-submit"
        error={undo.isError ? errorMessage(undo.error, t("move.progress.undoFailed")) : null}
        errorTestId="move-undo-error"
        onConfirm={() => {
          if (!undo.isPending) {
            undo.mutate(undefined, { onSuccess: () => setConfirming("none") });
          }
        }}
        cancel={{
          testId: "move-undo-cancel",
          disabled: undo.isPending,
          onClick: () => {
            undo.reset();
            setConfirming("none");
          },
        }}
      />
    );
  } else {
    actions = (
      <div className="flex flex-col gap-10" data-testid="move-actions">
        <div className="flex flex-col gap-3">
          <FormActions>
            <Button
              data-testid="move-finish"
              activateOn="press"
              onClick={() => {
                finish.reset();
                setLock(true);
                setConfirming("finish");
              }}
            >
              {t("move.progress.finish")}
            </Button>
            <Button
              variant="ghost"
              data-testid="move-remind"
              isLoading={remind.isPending}
              loadingText={t("move.progress.reminding")}
              disabled={remind.isPending}
              onClick={() => {
                if (!remind.isPending) {
                  remind.mutate();
                }
              }}
            >
              {t("move.progress.remind")}
            </Button>
          </FormActions>
          {remind.isSuccess && (
            <p className="text-secondary text-dim" role="status" data-testid="move-reminded">
              {t("move.progress.reminded")}
            </p>
          )}
          {remind.isError && (
            <p className="text-secondary text-danger" role="alert" data-testid="move-remind-error">
              {errorMessage(remind.error, t("move.progress.remindFailed"))}
            </p>
          )}
        </div>
        {/* The destructive action stands apart, in its own section under the other two. */}
        <SettingsSection
          testId="move-undo-section"
          title={t("move.progress.undoHeading")}
          description={t("move.progress.undoLead")}
        >
          <FormActions>
            <Button
              variant="danger"
              data-testid="move-undo"
              onClick={() => {
                undo.reset();
                setConfirming("undo");
              }}
            >
              {t("move.progress.undo")}
            </Button>
          </FormActions>
        </SettingsSection>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-8" data-testid="move-progress" data-state={status.state}>
      <FormLead title={live ? t("move.progress.liveTitle", { server }) : t("move.progress.copyingTitle", { server })}>
        {live ? t("move.progress.liveLead") : t("move.progress.copyingLead")}
      </FormLead>
      <div className="flex flex-col gap-3">
        <ProgressBar
          percent={progressShare(status) * 100}
          aria-label={t("move.progress.barLabel")}
          data-testid="move-progress-bar"
        />
        {!live && eta !== null && (
          <p className="text-secondary text-muted" data-testid="move-eta">
            {eta === 0 ? t("move.progress.etaSoon") : t("move.progress.eta", { count: eta })}
          </p>
        )}
        <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2">
          {rows.map((r) => (
            <React.Fragment key={r.id}>
              <dt className="text-body text-dim">{r.label}</dt>
              <dd className="text-body text-fg tabular-nums" data-testid={`move-count-${r.id}`}>
                {r.value}
              </dd>
            </React.Fragment>
          ))}
        </dl>
        <p className="text-secondary text-muted" data-testid="move-invite">
          {status.invite_pinned ? t("move.progress.invitePinned") : t("move.progress.inviteWaiting")}
        </p>
      </div>
      {actions}
    </div>
  );
};
