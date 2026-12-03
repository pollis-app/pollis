// The extension's copy (#2100): `mobile:share.*` from the shared catalogues, written per .lproj as
// Localizable.strings by plugins/withShareExtension.js, so it follows the iOS language. i18next
// placeholders arrive as positional `%1$@`. Plural families are Localizable.stringsdict entries
// keyed by the family name, carrying each language's own CLDR categories, so iOS picks the form.

import Foundation

enum ShareStrings {
  /// The bundle the strings live in (the harness points this at its own).
  static var bundle: Bundle = .main

  static func t(_ key: String) -> String {
    bundle.localizedString(forKey: key, value: nil, table: nil)
  }

  static func t(_ key: String, _ args: String...) -> String {
    String(format: t(key), arguments: args.map { $0 as CVarArg })
  }

  /// The language the strings were read in (`zh-Hans`, `pa-Arab`), not the region's.
  static var language: Locale {
    Locale(identifier: bundle.preferredLocalizations.first ?? "en")
  }

  /// The family's form for `count` (Localizable.stringsdict), by the plural rules of the language
  /// the strings are in: an English-region phone set to Russian still gets the Russian forms.
  static func plural(_ key: String, _ count: Int) -> String {
    String(format: t(key), locale: language, count)
  }
}
