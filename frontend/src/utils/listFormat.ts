/**
 * Join translated or user-facing parts in the app language (Intl.ListFormat), never with a literal
 * English ", ": Arabic uses "، ", Japanese "、", and "and" is a word every language spells its own way.
 * `conjunction` is "a, b and c"; `unit` is a plain list with the language's own separator ("a, b, c").
 * Callers pass `activeLocale()`; tests/list-format.test.ts also bans `.join(", ")` in the renderer.
 */
export function formatList(
  items: ReadonlyArray<string>,
  locale: string,
  type: "conjunction" | "unit" = "conjunction",
): string {
  return new Intl.ListFormat(locale, { style: type === "unit" ? "short" : "long", type }).format(items);
}
