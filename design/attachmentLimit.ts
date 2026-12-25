// The attachment size limit, shared by desktop and mobile. Import-free, so node tests drive it.

/** The most one attachment may weigh: 100 MiB, which sealed stays inside `R2_MEDIA_MAX_BYTES`. */
export const MAX_ATTACHMENT_BYTES = 100 * 1024 * 1024;

/**
 * Split files into those that can be sent and those over the limit. Call it before reading a
 * file: loading one that can never be sent froze the desktop window. A file of unknown size is
 * let through; the core checks every file again at send.
 */
export function splitByAttachmentLimit<T>(
  files: readonly T[],
  sizeOf: (file: T) => number | null | undefined,
): { fits: T[]; tooLarge: T[] } {
  const fits: T[] = [];
  const tooLarge: T[] = [];
  for (const file of files) {
    ((sizeOf(file) ?? 0) > MAX_ATTACHMENT_BYTES ? tooLarge : fits).push(file);
  }
  return { fits, tooLarge };
}
