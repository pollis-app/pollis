import type { TFunction } from "i18next";
import { activeLocale, formatFileSize } from "../../utils/format";
import type { HistorySummary } from "../../types/import";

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
