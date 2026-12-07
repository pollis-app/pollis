import type { TFunction } from "i18next";
import { activeLocale, formatFileSize } from "../../utils/format";
import type { ChannelPlan, HistorySummary } from "../../types/import";

/** A channel's history with its threads' folded in: what its history import posts. */
export function withThreads(c: ChannelPlan): HistorySummary {
  const threads = c.threads ?? [];
  if (threads.length === 0) {
    return c.history;
  }
  return threads.reduce<HistorySummary>(
    (acc, th) => ({
      ...acc,
      messages: acc.messages + th.history.messages,
      first_ms: minOf(acc.first_ms, th.history.first_ms),
      last_ms: maxOf(acc.last_ms, th.history.last_ms),
      media: {
        files: acc.media.files + th.history.media.files,
        bytes: acc.media.bytes + th.history.media.bytes,
        local_missing: [...(acc.media.local_missing ?? []), ...(th.history.media.local_missing ?? [])],
      },
    }),
    c.history,
  );
}

function minOf(a: number | null, b: number | null): number | null {
  return a === null ? b : b === null ? a : Math.min(a, b);
}

function maxOf(a: number | null, b: number | null): number | null {
  return a === null ? b : b === null ? a : Math.max(a, b);
}

/** A day, in the app's language: "12 Mar 2024". */
export function historyDay(ms: number): string {
  return new Intl.DateTimeFormat(activeLocale(), { dateStyle: "medium" }).format(new Date(ms));
}

/** "{{count}} messages, from … to … · {{files}} files, {{size}}": one channel's history in the dry run (#1179). */
export function historyLine(t: TFunction<"import">, h: HistorySummary): string {
  const parts = [
    h.first_ms !== null && h.last_ms !== null
      ? t("import:history.messagesBetween", { count: h.messages, from: historyDay(h.first_ms), to: historyDay(h.last_ms) })
      : t("import:history.messages", { count: h.messages }),
  ];
  if (h.media.files > 0) {
    parts.push(t("import:history.files", { count: h.media.files, size: formatFileSize(h.media.bytes) }));
  }
  return parts.join(" · ");
}
