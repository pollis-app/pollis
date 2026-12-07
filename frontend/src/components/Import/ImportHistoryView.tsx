import React, { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { invoke } from "../../bridge";
import { messageQueryKeys } from "../../hooks/queries/useMessages";
import { Button } from "../ui/Button";
import { formatFileSize } from "../../utils/format";
import { errorMessage } from "../../utils/errorMessage";
import { historyDay, historyLine, withThreads } from "./historyText";
import type { ChannelPlan, HistoryBatch, HistorySummary, ImportPlan, ImportSource, MissingFile } from "../../types/import";

/** Messages per `import_channel_history` call: small enough for steady progress, large enough to keep the calls few. */
const BATCH = 25;

interface ImportHistoryViewProps {
  source: ImportSource;
  /** The export, as previewed (it was picked in this session's file dialog). */
  path: string;
  plan: ImportPlan;
  groupId: string;
  userId: string;
}

type Phase = "idle" | "running" | "stopping" | "stopped" | "done";

/**
 * The second step of an import, for a source whose export keeps message content (Slack, #1179):
 * the channels' message history, posted as unclaimed messages with the source's badge. Shows the dry run first (counts, dates, files and what will be
 * stored), then imports channel by channel in batches. Stopping, closing the app or a failure keeps
 * the place: importing again resumes, and nothing is posted twice.
 */
export const ImportHistoryView: React.FC<ImportHistoryViewProps> = ({ source, path, plan, groupId, userId }) => {
  const { t } = useTranslation("import");
  const queryClient = useQueryClient();
  const sourceName = t(`sourceName.${source}`);
  // A channel's own messages and its threads' (a source that exports threads as their own channels).
  const history = (c: ChannelPlan): HistorySummary => withThreads(c);
  const channels = plan.channels.filter((c) => c.kind === "text" && history(c).messages > 0);
  const [phase, setPhase] = useState<Phase>("idle");
  const [batches, setBatches] = useState<Record<string, HistoryBatch>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const stopRef = useRef(false);

  const totals = channels.reduce(
    (acc, c) => {
      const h = history(c);
      return {
        messages: acc.messages + h.messages,
        files: acc.files + h.media.files,
        bytes: acc.bytes + h.media.bytes,
        notInExport: acc.notInExport + (h.media.local_missing?.length ?? 0),
        first: h.first_ms !== null ? Math.min(acc.first, h.first_ms) : acc.first,
        last: h.last_ms !== null ? Math.max(acc.last, h.last_ms) : acc.last,
      };
    },
    { messages: 0, files: 0, bytes: 0, notInExport: 0, first: Infinity, last: -Infinity },
  );
  const privateCount = plan.channels.filter((c) => c.private).length;

  const runChannel = async (c: ChannelPlan, standardEmoji: Record<string, string>): Promise<boolean> => {
    for (;;) {
      if (stopRef.current) {
        return false;
      }
      let batch: HistoryBatch;
      try {
        batch = await invoke<HistoryBatch>("import_channel_history", {
          source,
          path,
          userId,
          groupId,
          channel: c.source_id,
          limit: BATCH,
          standardEmoji,
        });
      } catch (err) {
        setErrors((e) => ({ ...e, [c.source_id]: errorMessage(err) }));
        return false;
      }
      setBatches((b) => ({ ...b, [c.source_id]: batch }));
      const failedPost = batch.failures.find((f) => f.kind === "message");
      if (failedPost) {
        setErrors((e) => ({ ...e, [c.source_id]: failedPost.error }));
        return false;
      }
      if (batch.done) {
        queryClient.invalidateQueries({ queryKey: messageQueryKeys.channel(batch.channel_id) });
        queryClient.invalidateQueries({ queryKey: messageQueryKeys.threadSummaries(batch.channel_id) });
        return true;
      }
    }
  };

  const start = async () => {
    stopRef.current = false;
    setErrors({});
    setPhase("running");
    const standardEmoji = await standardEmojiMap();
    let complete = true;
    for (const c of channels) {
      const ok = await runChannel(c, standardEmoji);
      complete = complete && ok;
      if (stopRef.current) {
        break;
      }
    }
    setPhase(stopRef.current || !complete ? "stopped" : "done");
  };

  const stop = () => {
    stopRef.current = true;
    setPhase("stopping");
  };

  const busy = phase === "running" || phase === "stopping";
  const posted = Object.values(batches).reduce((n, b) => n + b.posted, 0);
  const missing: { channel: string; file: MissingFile }[] = Object.values(batches).flatMap((b) =>
    b.files_missing.map((file) => ({ channel: b.channel_name, file })),
  );
  const unlisted = Object.values(batches).reduce((n, b) => n + b.files_missing_unlisted, 0);
  const pinFailures = Object.values(batches).flatMap((b) => b.failures.filter((f) => f.kind === "pin"));

  if (channels.length === 0) {
    return null;
  }

  return (
    <section className="flex flex-col gap-3" data-testid="import-history">
      <h3 className="text-heading font-semibold text-fg">{t("history.title")}</h3>
      <p className="text-body text-fg" data-testid="import-history-summary">
        {t("history.summary", {
          count: totals.messages,
          channels: channels.length,
          from: historyDay(totals.first),
          to: historyDay(totals.last),
        })}
      </p>
      <p className="text-secondary text-muted" data-testid="import-history-storage">
        {totals.files > 0
          ? t("history.storage", { count: totals.files, size: formatFileSize(totals.bytes) })
          : t("history.storageNone")}
      </p>
      {totals.notInExport > 0 && (
        <p className="text-secondary text-muted" data-testid="import-history-not-in-export">
          {t("history.notInExport", { count: totals.notInExport })}
        </p>
      )}
      <p className="text-secondary text-muted">{t("history.unclaimed", { source: sourceName })}</p>
      <p className="text-secondary text-muted" data-testid="import-history-visibility">
        {t("history.visibility")}
      </p>
      <p className="text-secondary text-muted" data-testid="import-history-coverage">
        {t("history.coverage", { count: plan.channels.length, private: privateCount })}
        {source === "slack" ? ` ${t("slack.coverageNote")}` : null}
      </p>

      <div className="flex flex-col gap-1">
        {channels.map((c) => (
          <HistoryChannelRow
            key={c.source_id}
            channel={c}
            history={history(c)}
            batch={batches[c.source_id]}
            error={errors[c.source_id]}
          />
        ))}
      </div>

      <div className="flex flex-wrap items-center gap-2">
        {!busy && phase !== "done" && (
          <Button onClick={start} data-testid="import-history-start">
            {phase === "stopped" ? t("history.resume") : t("history.start")}
          </Button>
        )}
        {busy && (
          <Button
            variant="secondary"
            onClick={stop}
            disabled={phase === "stopping"}
            isLoading={phase === "stopping"}
            loadingText={t("history.stopping")}
            data-testid="import-history-stop"
          >
            {t("history.stop")}
          </Button>
        )}
        {phase === "running" && <span className="text-secondary text-muted">{t("history.running")}</span>}
      </div>

      {phase === "done" && (
        <p className="text-body text-fg" data-testid="import-history-done">
          {t("history.done", { count: posted })}
        </p>
      )}
      {phase === "stopped" && (
        <p className="text-secondary text-muted" data-testid="import-history-stopped">
          {t("history.stopped")}
        </p>
      )}

      {pinFailures.length > 0 && (
        <p className="text-secondary text-muted" data-testid="import-history-pin-failures">
          {t("history.pinFailures", { count: pinFailures.length })}
        </p>
      )}

      {(missing.length > 0 || unlisted > 0) && (
        <div className="flex flex-col gap-1" data-testid="import-history-missing">
          <h4 className="text-body font-semibold text-fg">{t("history.missingTitle")}</h4>
          <p className="text-secondary text-muted">{t("history.missingLead")}</p>
          {missing.map(({ channel, file }, i) => (
            <div
              key={`${file.message_id}-${file.name}-${i}`}
              className="flex flex-col gap-0.5 rounded-control bg-surface-raised px-3 py-2"
              data-testid="import-history-missing-file"
            >
              <span className="truncate text-body text-fg">{file.name}</span>
              <span className="text-secondary text-muted">
                {[
                  `#${channel}`,
                  file.size_bytes > 0 ? formatFileSize(file.size_bytes) : null,
                  t(`history.missingReason.${file.reason}`, { source: sourceName }),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            </div>
          ))}
          {unlisted > 0 && <p className="text-secondary text-muted">{t("history.missingMore", { count: unlisted })}</p>}
        </div>
      )}
    </section>
  );
};

const HistoryChannelRow: React.FC<{
  channel: ChannelPlan;
  history: HistorySummary;
  batch?: HistoryBatch;
  error?: string;
}> = ({ channel: c, history, batch, error }) => {
  const { t } = useTranslation("import");
  const percent = batch && batch.total > 0 ? Math.round((batch.handled / batch.total) * 100) : null;
  return (
    <div
      className="flex flex-col gap-1 rounded-control bg-surface-raised px-3 py-2"
      data-testid={`import-history-channel-${c.source_id}`}
      data-done={batch?.done ?? false}
    >
      <div className="flex items-baseline justify-between gap-3">
        <span className="min-w-0 truncate text-body text-fg">#{c.name}</span>
        {batch && (
          <span className="shrink-0 text-secondary text-dim">
            {batch.done ? t("history.channelDone") : t("history.progress", { handled: batch.handled, total: batch.total })}
          </span>
        )}
      </div>
      <span className="text-secondary text-muted">{historyLine(t, history)}</span>
      {percent !== null && !batch?.done && (
        <div
          role="progressbar"
          aria-label={t("history.progressLabel", { channel: c.name })}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          className="w-full h-1 rounded-full overflow-hidden bg-line"
        >
          <div className="h-full bg-accent transition-[width] duration-200" style={{ width: `${percent}%` }} />
        </div>
      )}
      {error && (
        <span className="text-secondary text-danger" data-testid={`import-history-error-${c.source_id}`}>
          {t("history.channelFailed", { message: error })}
        </span>
      )}
    </div>
  );
};

/** Standard `:shortcode:` → emoji, from the emoji table (loaded only here, #874), so Slack's `:tada:` arrives as the emoji. */
async function standardEmojiMap(): Promise<Record<string, string>> {
  const { STANDARD_EMOJI } = await import("../Emoji/emojiData");
  const map: Record<string, string> = {};
  for (const e of STANDARD_EMOJI) {
    for (const code of e.shortcodes) {
      map[code] = e.char;
    }
  }
  return map;
}
