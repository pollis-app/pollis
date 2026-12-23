// Expo config plugin (#1599): the iOS Notification Service Extension that decrypts a push on the device.
//
// Adds the `PollisNotificationService` app-extension target (Swift, statically linking the Rust core
// from the same xcframework the app uses), embeds it in the app, and gives both targets the App
// Group `group.<bundle id>` and the keychain access group `<team>.com.pollis.shared` so the
// extension reads the app's data dir and keystore key. The team is spelled out (plugin option
// `teamId`) rather than `$(AppIdentifierPrefix)`: the store archive is built unsigned, where that
// variable is empty, and the ad-hoc codesign step reads the entitlements files unexpanded. The app also gets the Communication
// Notifications capability (the sender-style banner). Strings come from the shared catalogues
// (`mobile:push.*`, shared with the Android handler), written out as Localizable.strings at prebuild.
//
// `POLLIS_IOS_NSE=off` builds the app without any of it (no extension, no new entitlements, and the
// app does not advertise the `rich` push capability) — for a store build cut before the developer
// portal has the App Group and the extension's App ID. See mobile/CLAUDE.md "Notification Service
// Extension".
//
// #2065: the extension also gets `com.apple.developer.usernotifications.filtering`, the managed
// entitlement that lets it drop a push, and `PollisNotificationFiltering = true` in its Info.plist,
// which is how the Swift knows it may (iOS has no public API to read a running process's own
// entitlements). Both come from the one switch below, so a binary never claims one without the
// other. `POLLIS_IOS_NSE_FILTERING=off` builds without either: the extension then keeps the quiet
// generic text for a push with nothing left to show, as before #2065.
const path = require("path");
const {
  withEntitlementsPlist,
  withInfoPlist,
} = require("expo/config-plugins");
const { LOCALES_DIR, LPROJ, mobileSection, escapeStrings } = require("./iosLocales");
const { addUnique, withExtensionTarget, writeExtensionFolder } = require("./iosExtensionTarget");

const TARGET = "PollisNotificationService";
const SOURCE_DIR = path.join(__dirname, "notification-service");
const SWIFT_SOURCES = ["NotificationService.swift", "LetterAvatar.swift"];
const BRIDGING_HEADER = `${TARGET}-Bridging-Header.h`;
const INFO_PLIST = `${TARGET}-Info.plist`;
const ENTITLEMENTS = `${TARGET}.entitlements`;
const KEYCHAIN_SUFFIX = "com.pollis.shared";
const FILTERING_ENTITLEMENT = "com.apple.developer.usernotifications.filtering";
const FILTERING_INFO_KEY = "PollisNotificationFiltering";
const STRING_KEYS = [
  "genericTitle",
  "genericBody",
  "nameOnlyBody",
  "groupTitle",
  "bodyAttachment",
  "bodyImage",
  "bodyVideo",
  "bodyVoice",
  "bodySensitive",
  "requestTitle",
  "requestBody",
  "reactionGroupTitle",
  "reactionBody",
  "reactionBodyNoText",
];
// i18next interpolation → positional format arguments, in the order NotificationService.swift passes them.
const PLACEHOLDERS = { sender: "%1$@", conversation: "%2$@" };
// #2531: the reaction bodies take the emoji first, then the quoted text.
const KEY_PLACEHOLDERS = {
  reactionGroupTitle: { sender: "%1$@", channel: "%2$@" },
  reactionBody: { emoji: "%1$@", text: "%2$@" },
  reactionBodyNoText: { emoji: "%1$@" },
};

function isEnabled(env = process.env) {
  return env.POLLIS_IOS_NSE !== "off";
}

/** #2065: whether the extension carries the filtering entitlement (and says so in its Info.plist). */
function isFilteringEnabled(env = process.env) {
  return env.POLLIS_IOS_NSE_FILTERING !== "off";
}

/** The extension's own entitlements: the shared groups, plus filtering when it is on. */
function extensionEntitlements(ids, filtering = isFilteringEnabled()) {
  const out = sharedEntitlements({}, ids);
  if (filtering) {
    out[FILTERING_ENTITLEMENT] = true;
  }
  return out;
}

function identifiers(config, options) {
  const app = config.ios?.bundleIdentifier;
  if (!app) {
    throw new Error("withNotificationServiceExtension needs expo.ios.bundleIdentifier");
  }
  const teamId = options?.teamId;
  if (!/^[A-Z0-9]{10}$/.test(teamId ?? "")) {
    throw new Error(
      `withNotificationServiceExtension needs a 10-character teamId option, got ${JSON.stringify(teamId)}`,
    );
  }
  return {
    app,
    extension: `${app}.NotificationService`,
    group: `group.${app}`,
    keychain: `${teamId}.${KEYCHAIN_SUFFIX}`,
  };
}

function sharedEntitlements(entitlements, { group, keychain }) {
  return {
    ...entitlements,
    "com.apple.security.application-groups": addUnique(
      entitlements["com.apple.security.application-groups"],
      group,
    ),
    // First entry = the default group for new keychain items; old items stay readable by the app.
    "keychain-access-groups": [
      keychain,
      ...(entitlements["keychain-access-groups"] ?? []).filter((g) => g !== keychain),
    ],
  };
}

function toFormat(value, key) {
  const args = KEY_PLACEHOLDERS[key] ?? PLACEHOLDERS;
  return value
    .replace(/%/g, "%%")
    .replace(/\{\{\s*(\w+)\s*\}\}/g, (match, name) => {
      if (!args[name]) {
        throw new Error(`mobile:push string uses unknown placeholder {{${name}}}`);
      }
      return args[name];
    });
}

/** `<lproj>` → Localizable.strings text, from `mobile:push.*`; English fills any gap. */
function localizableStrings(localesDir = LOCALES_DIR) {
  const read = (lng) => mobileSection(lng, "push", localesDir);
  const en = read("en");
  const out = {};
  for (const [lng, lproj] of Object.entries(LPROJ)) {
    const table = { ...en, ...read(lng) };
    const lines = STRING_KEYS.map((key) => {
      if (typeof table[key] !== "string") {
        throw new Error(`mobile:push.${key} is missing from the ${lng} catalogue`);
      }
      return `"${key}" = "${escapeStrings(toFormat(table[key], key))}";`;
    });
    out[lproj] = `/* Generated by plugins/withNotificationServiceExtension.js from frontend/src/i18n/locales/${lng}/mobile.json */\n${lines.join("\n")}\n`;
  }
  return out;
}

function extensionInfoPlist(config, { group, keychain }, filtering = isFilteringEnabled()) {
  const info = {
    CFBundleDevelopmentRegion: "en",
    CFBundleDisplayName: TARGET,
    CFBundleExecutable: "$(EXECUTABLE_NAME)",
    CFBundleIdentifier: "$(PRODUCT_BUNDLE_IDENTIFIER)",
    CFBundleInfoDictionaryVersion: "6.0",
    CFBundleName: "$(PRODUCT_NAME)",
    CFBundlePackageType: "$(PRODUCT_BUNDLE_PACKAGE_TYPE)",
    // App Store Connect rejects an extension whose versions differ from its app's.
    CFBundleShortVersionString: config.version,
    CFBundleVersion: String(config.ios?.buildNumber ?? "1"),
    PollisAppGroup: group,
    // Read by pollis-core's iOS keystore (#1599).
    PollisKeychainAccessGroup: keychain,
    NSExtension: {
      NSExtensionPointIdentifier: "com.apple.usernotifications.service",
      NSExtensionPrincipalClass: "$(PRODUCT_MODULE_NAME).NotificationService",
    },
  };
  if (filtering) {
    info[FILTERING_INFO_KEY] = true;
  }
  return info;
}

function writeExtensionFiles(config, ids, iosDir) {
  const files = Object.fromEntries(
    [...SWIFT_SOURCES, BRIDGING_HEADER].map((file) => [file, path.join(SOURCE_DIR, file)]),
  );
  writeExtensionFolder(iosDir, TARGET, {
    files,
    infoPlist: { name: INFO_PLIST, value: extensionInfoPlist(config, ids) },
    entitlements: { name: ENTITLEMENTS, value: extensionEntitlements(ids) },
    strings: localizableStrings(),
  });
}

const withNotificationServiceExtension = (config, options) => {
  if (!isEnabled()) {
    return config;
  }
  const ids = identifiers(config, options);
  // Read by lib/push/caps.ts from the copy embedded at the native build, which an OTA cannot change.
  config.extra = {
    ...config.extra,
    richPush: { ...config.extra?.richPush, ios: true },
  };

  config = withEntitlementsPlist(config, (c) => {
    c.modResults = {
      ...sharedEntitlements(c.modResults, ids),
      "com.apple.developer.usernotifications.communication": true,
    };
    return c;
  });
  config = withInfoPlist(config, (c) => {
    c.modResults.PollisAppGroup = ids.group;
    c.modResults.PollisKeychainAccessGroup = ids.keychain;
    c.modResults.NSUserActivityTypes = addUnique(c.modResults.NSUserActivityTypes, "INSendMessageIntent");
    return c;
  });
  return withExtensionTarget(
    config,
    {
      target: TARGET,
      bundleId: ids.extension,
      swiftSources: SWIFT_SOURCES,
      bridgingHeader: BRIDGING_HEADER,
      infoPlist: INFO_PLIST,
      entitlements: ENTITLEMENTS,
    },
    (c, iosDir) => writeExtensionFiles(c, ids, iosDir),
  );
};

module.exports = withNotificationServiceExtension;
module.exports.localizableStrings = localizableStrings;
module.exports.sharedEntitlements = sharedEntitlements;
module.exports.extensionInfoPlist = extensionInfoPlist;
module.exports.isEnabled = isEnabled;
module.exports.isFilteringEnabled = isFilteringEnabled;
module.exports.extensionEntitlements = extensionEntitlements;
module.exports.FILTERING_ENTITLEMENT = FILTERING_ENTITLEMENT;
module.exports.FILTERING_INFO_KEY = FILTERING_INFO_KEY;
module.exports.TARGET = TARGET;
module.exports.identifiers = identifiers;
