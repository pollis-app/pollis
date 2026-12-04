/**
 * `Intl.PluralRules` for Hermes, which ships only Collator, DateTimeFormat and NumberFormat on both
 * platforms. i18next picks a plural key through `Intl.PluralRules`; without it, it falls back to a
 * rule that knows only `one` (exactly 1) and `other`, so Arabic, Russian and Ukrainian always got
 * `_one` or `_other`, and Japanese, Korean, Chinese and Yorùbá, which have no `_one`, showed the
 * English string at a count of 1.
 *
 * The CLDR cardinal rules for every catalogue language, written out by hand: the set is small and
 * fixed, and `tests/plural-rules.test.ts` checks each one against the platform's own ICU (Node) and
 * fails when a catalogue directory has no rule here. Cardinal only — nothing asks for ordinals.
 */

type Category = "zero" | "one" | "two" | "few" | "many" | "other";

/** CLDR plural operands: n absolute value, i integer digits, v visible fraction digit count. */
interface Operands {
  n: number;
  i: number;
  v: number;
}

interface Rule {
  categories: Category[];
  select: (o: Operands) => Category;
}

const inRange = (x: number, from: number, to: number) => Number.isInteger(x) && x >= from && x <= to;

// es/fr/pt `many`: a whole multiple of a million (CLDR's compact-decimal case).
const millions = (o: Operands) => o.v === 0 && o.i !== 0 && o.i % 1000000 === 0;

const otherOnly: Rule = { categories: ["other"], select: () => "other" };
// en, sw, ur: exactly 1 with no visible fraction.
const oneInteger: Rule = {
  categories: ["one", "other"],
  select: (o) => (o.i === 1 && o.v === 0 ? "one" : "other"),
};
// ha, mr, ps, ta, te: n = 1 (1.0 included).
const oneExact: Rule = { categories: ["one", "other"], select: (o) => (o.n === 1 ? "one" : "other") };
// am, bn, fa, hi, zu: below 2, from 0 (i = 0 or n = 1).
const oneBelowTwo: Rule = {
  categories: ["one", "other"],
  select: (o) => (o.i === 0 || o.n === 1 ? "one" : "other"),
};
// pa: n = 0..1, whole numbers only.
const zeroOrOne: Rule = {
  categories: ["one", "other"],
  select: (o) => (inRange(o.n, 0, 1) ? "one" : "other"),
};
// ru, uk.
const eastSlavic: Rule = {
  categories: ["one", "few", "many", "other"],
  select: ({ i, v }) => {
    if (v !== 0) {
      return "other";
    }
    if (i % 10 === 1 && i % 100 !== 11) {
      return "one";
    }
    if (inRange(i % 10, 2, 4) && !inRange(i % 100, 12, 14)) {
      return "few";
    }
    return "many";
  },
};

const RULES: Record<string, Rule> = {
  en: oneInteger,
  sw: oneInteger,
  ur: oneInteger,
  ha: oneExact,
  mr: oneExact,
  ps: oneExact,
  ta: oneExact,
  te: oneExact,
  am: oneBelowTwo,
  bn: oneBelowTwo,
  fa: oneBelowTwo,
  hi: oneBelowTwo,
  zu: oneBelowTwo,
  pa: zeroOrOne,
  ru: eastSlavic,
  uk: eastSlavic,
  ja: otherOnly,
  ko: otherOnly,
  zh: otherOnly,
  yo: otherOnly,
  ar: {
    categories: ["zero", "one", "two", "few", "many", "other"],
    select: ({ n }) => {
      if (n === 0) {
        return "zero";
      }
      if (n === 1) {
        return "one";
      }
      if (n === 2) {
        return "two";
      }
      if (inRange(n % 100, 3, 10)) {
        return "few";
      }
      if (inRange(n % 100, 11, 99)) {
        return "many";
      }
      return "other";
    },
  },
  es: {
    categories: ["one", "many", "other"],
    select: (o) => (o.n === 1 ? "one" : millions(o) ? "many" : "other"),
  },
  fr: {
    categories: ["one", "many", "other"],
    select: (o) => (inRange(o.i, 0, 1) ? "one" : millions(o) ? "many" : "other"),
  },
  pt: {
    categories: ["one", "many", "other"],
    select: (o) => (inRange(o.i, 0, 1) ? "one" : millions(o) ? "many" : "other"),
  },
};

function operands(value: number): Operands {
  const n = Math.abs(value);
  const text = String(n);
  const dot = text.indexOf(".");
  return { n, i: Math.trunc(n), v: dot < 0 || text.includes("e") ? 0 : text.length - dot - 1 };
}

/** The rule for a tag (`pa-Arab` → `pa`); an unknown language gets English's, as Intl falls back. */
function ruleFor(locale: string): { locale: string; rule: Rule } {
  const tag = locale || "en";
  const language = tag.split(/[-_]/)[0].toLowerCase();
  const rule = RULES[language];
  return rule ? { locale: tag, rule } : { locale: "en", rule: RULES.en };
}

/** The languages this table has a rule for (base subtags). */
export function pluralLanguages(): string[] {
  return Object.keys(RULES);
}

/** The subset of `Intl.PluralRules` i18next uses: `select` and `resolvedOptions().pluralCategories`. */
export class CldrPluralRules {
  private readonly tag: string;
  private readonly rule: Rule;

  constructor(locales?: string | string[], options?: { type?: string }) {
    if (options?.type && options.type !== "cardinal") {
      throw new RangeError(`Only cardinal plural rules are available, not ${options.type}`);
    }
    const first = Array.isArray(locales) ? locales[0] : locales;
    const { locale, rule } = ruleFor(first ?? "en");
    this.tag = locale;
    this.rule = rule;
  }

  select(value: number): Category {
    return Number.isFinite(value) ? this.rule.select(operands(Number(value))) : "other";
  }

  resolvedOptions(): { locale: string; type: "cardinal"; pluralCategories: Category[] } {
    return { locale: this.tag, type: "cardinal", pluralCategories: [...this.rule.categories] };
  }

  static supportedLocalesOf(locales: string | string[]): string[] {
    const list = Array.isArray(locales) ? locales : [locales];
    return list.filter((tag) => tag.split(/[-_]/)[0].toLowerCase() in RULES);
  }
}

/** Define `Intl.PluralRules` where the engine has none (Hermes); a real one is left alone. */
export function installPluralRules(target: { Intl?: object } = globalThis): boolean {
  const intl = target.Intl as { PluralRules?: unknown } | undefined;
  if (!intl || typeof intl.PluralRules === "function") {
    return false;
  }
  Object.defineProperty(intl, "PluralRules", {
    value: CldrPluralRules,
    configurable: true,
    writable: true,
    enumerable: false,
  });
  return true;
}
