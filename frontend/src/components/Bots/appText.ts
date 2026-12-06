import type { TFunction } from "i18next";
import type { ActionKind, BotHost, ManifestChange, TriggerKind } from "../../types";
import { activeLocale, formatFileSize } from "../../utils/format";
import { errorMessage } from "../../utils/errorMessage";
import { formatList } from "../../utils/listFormat";
import { appApprovalErrorKind, isAppNotAvailableError, isAppReasonCode } from "../../utils/botApps";

type T = TFunction<"channels">;

/** "a, b and c" in the app language. */
function joinList(items: ReadonlyArray<string>): string {
  return formatList(items, activeLocale());
}

/** "30 days" in the app language, plural rules and all. */
function formatDays(days: number): string {
  try {
    return new Intl.NumberFormat(activeLocale(), { style: "unit", unit: "day", unitDisplay: "long" }).format(days);
  } catch {
    return String(days);
  }
}

/** A schedule's period in the largest whole unit: "10 minutes", "1 hour", "45 seconds". */
function formatPeriod(seconds: number): string {
  const [n, unit] =
    seconds > 0 && seconds % 86400 === 0
      ? [seconds / 86400, "day"]
      : seconds > 0 && seconds % 3600 === 0
        ? [seconds / 3600, "hour"]
        : seconds > 0 && seconds % 60 === 0
          ? [seconds / 60, "minute"]
          : [seconds, "second"];
  try {
    return new Intl.NumberFormat(activeLocale(), { style: "unit", unit, unitDisplay: "long" }).format(n);
  } catch {
    return `${seconds}s`;
  }
}

export function formatBytes(bytes: number): string {
  return bytes === 0 ? "0" : formatFileSize(bytes);
}

export function channelLabel(t: T, selector: string): string {
  if (selector === "*") {
    return t("channels:bots.app.anyChannel");
  }
  return selector.startsWith("#") ? selector : `#${selector}`;
}

function triggerLabel(t: T, kind: string): string {
  return t(`channels:bots.app.triggers.${kind as TriggerKind}`, { defaultValue: kind });
}

function actionLabel(t: T, kind: string): string {
  return t(`channels:bots.app.actions.${kind as ActionKind}`, { defaultValue: kind });
}

/** One wake-up of "What it can do", on its own line: "New messages", "Webhook calls". */
export function triggerLineText(t: T, kind: TriggerKind): string {
  return t(`channels:bots.app.triggerLines.${kind}`, { defaultValue: kind });
}

/** One permission of "What it can do", on its own line: "Post messages", "React to messages". */
export function actionLineText(t: T, kind: ActionKind): string {
  return t(`channels:bots.app.actionLines.${kind}`, { defaultValue: kind });
}

/** How far back it reads: "New messages only", "New messages, and earlier ones from the last 30 days". */
export function historyText(t: T, days: number): string {
  return days > 0
    ? t("channels:bots.app.access.historyDays", { count: days })
    : t("channels:bots.app.access.historyNone");
}

const PLATFORMS = ["linux", "macos", "windows", "freebsd", "openbsd", "netbsd", "android", "ios"] as const;
type Platform = (typeof PLATFORMS)[number];

/** A host's operating system by name ("Linux", "macOS"); null when it filed none or one we don't know. */
export function platformText(t: T, platform: string | null | undefined): string | null {
  if (!platform || !PLATFORMS.includes(platform as Platform)) {
    return null;
  }
  return t(`channels:bots.detail.platforms.${platform as Platform}`);
}

/** A host's name: the one given when it paired, or "Unnamed host" for the runtime's default. */
export function hostTitle(t: T, host: BotHost): string {
  const name = host.name.trim();
  return name && name !== DEFAULT_HOST_NAME ? name : t("channels:bots.detail.unnamedHost");
}

/** What the DS and core call a host that paired without `--name`. */
const DEFAULT_HOST_NAME = "host";

/** One row of the update's diff. */
export function changeText(t: T, c: ManifestChange): string {
  let value = c.value;
  let previous = c.previous ?? "";
  switch (c.field) {
    case "trigger":
      value = triggerLabel(t, c.value);
      break;
    case "channel":
      value = channelLabel(t, c.value);
      break;
    case "history":
      value = formatDays(Number(c.value) || 0);
      previous = formatDays(Number(c.previous) || 0);
      break;
    case "event":
      value = t(`channels:bots.app.events.${c.value as "created" | "edited"}`, { defaultValue: c.value });
      break;
    case "action":
      value = actionLabel(t, c.value);
      break;
    case "state_quota":
      value = formatBytes(Number(c.value) || 0);
      previous = formatBytes(Number(c.previous) || 0);
      break;
    case "command":
      if (c.kind === "increased") {
        const next = c.previous === "request" ? "command" : "request";
        return t("channels:bots.app.changes.command_increased", {
          value: c.value,
          previous: t(`channels:bots.app.commandKinds.${c.previous === "request" ? "request" : "command"}`),
          next: t(`channels:bots.app.commandKinds.${next}`),
        });
      }
      break;
    case "schedule":
      if ((c.kind === "increased" || c.kind === "decreased") && c.every_secs !== undefined) {
        return t(`channels:bots.app.changes.schedule_${c.kind}`, {
          value: c.value,
          previous: c.previous_every_secs !== undefined ? formatPeriod(c.previous_every_secs) : "",
          next: formatPeriod(c.every_secs),
        });
      }
      break;
    default:
      break;
  }
  return t(`channels:bots.app.changes.${c.field}_${c.kind}` as "channels:bots.app.changes.trigger_added", { value, previous, next: value });
}

/** Why the bot is not running, in words; the core's detail for a code this build doesn't know. */
export function reasonText(t: T, code: string, detail: string): string {
  return isAppReasonCode(code) ? t(`channels:bots.app.reasons.${code}`) : detail;
}

/** A failed approval: "look again" for a stale or changed page, else the core's words. */
export function approvalErrorText(t: T, err: unknown): string {
  if (isAppNotAvailableError(err)) {
    return t("channels:bots.app.errors.notAvailable");
  }
  switch (appApprovalErrorKind(err)) {
    case "stale":
      return t("channels:bots.app.errors.stale");
    case "changed":
      return t("channels:bots.app.errors.changed");
    default:
      return errorMessage(err, t("channels:bots.app.errors.failed"));
  }
}
