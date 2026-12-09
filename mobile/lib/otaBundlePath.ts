// Where expo-updates keeps the JS bundle it launched (#2480), so "Verify this build" can hash
// the file itself. Pure; mirrors expo-updates' own layout: the `.expo-internal` directory under
// Application Support (iOS, `UpdatesUtils.updatesApplicationDocumentsDirectory`) or the app's
// files dir (Android, `UpdatesUtils.getOrCreateUpdatesDirectory`), each asset stored as its key
// plus file extension (`UpdateAsset.filename`, `UpdatesUtils.createFilenameForAsset`). iOS
// always stores the launch asset as `.bundle`; Android uses the manifest's `fileExtension`.

export type MobileOs = "ios" | "android";

/** The manifest's `launchAsset`, as far as the path needs it. */
export interface LaunchAssetRef {
  key?: unknown;
  fileExtension?: unknown;
}

// expo-updates refuses a filename with a separator or `..`; so does this.
const SAFE_KEY = /^[A-Za-z0-9_-][A-Za-z0-9._-]*$/;

/**
 * Absolute path of the launched bundle, from `documentDirectory` (expo-file-system's, a
 * `file://` URI ending in `/`). `null` when the key is missing or unsafe, or the directory is
 * not the shape this layout assumes; the check then reports the build as unreadable.
 */
export function otaBundlePath(
  os: MobileOs,
  documentDirectory: string | null | undefined,
  launchAsset: LaunchAssetRef | null | undefined,
): string | null {
  const key = launchAsset?.key;
  if (typeof key !== "string" || !SAFE_KEY.test(key) || key.includes("..")) {
    return null;
  }
  if (!documentDirectory) {
    return null;
  }
  let dir: string;
  try {
    dir = decodeURI(documentDirectory.replace(/^file:\/\//, ""));
  } catch {
    return null;
  }
  if (!dir.startsWith("/")) {
    return null;
  }
  if (!dir.endsWith("/")) {
    dir += "/";
  }
  if (os === "ios") {
    // `<container>/Documents/` -> `<container>/Library/Application Support/.expo-internal/`.
    if (!dir.endsWith("/Documents/")) {
      return null;
    }
    const container = dir.slice(0, -"Documents/".length);
    return `${container}Library/Application Support/.expo-internal/${key}.bundle`;
  }
  const ext = launchAsset?.fileExtension;
  const suffix =
    typeof ext === "string" && ext !== "" ? (ext.startsWith(".") ? ext : `.${ext}`) : "";
  if (!SAFE_KEY.test(`x${suffix}`)) {
    return null;
  }
  return `${dir}.expo-internal/${key}${suffix}`;
}
