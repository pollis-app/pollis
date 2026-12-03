/**
 * Join translated parts into one phrase (a screen-reader label, a list of names or filenames) with
 * the active language's list separator, `mobile:a11y.listSeparator`: ", " in English, "، " in
 * Arabic-script languages, "、" in Japanese, "፣ " in Amharic. An English ", " between translated
 * parts reads as a stray mark in those languages.
 *
 * Hermes has no `Intl.ListFormat`, so the separator is copy. Where a label is an action on a
 * target ("Approve request from @ana"), use one translated template with a placeholder instead:
 * word order differs between languages, and a separator cannot fix that.
 */
import i18n from "i18next";

type Part = string | null | undefined | false;

/** The non-empty parts joined with `separator`. */
export function joinParts(parts: readonly Part[], separator: string): string {
  return parts.filter((p): p is string => typeof p === "string" && p.length > 0).join(separator);
}

/** The non-empty parts joined with the active language's list separator. */
export function joinList(...parts: Part[]): string {
  return joinParts(parts, i18n.t("mobile:a11y.listSeparator"));
}
