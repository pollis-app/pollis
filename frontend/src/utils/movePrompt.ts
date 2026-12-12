// The moved-group prompt's "Not now" (#1180), remembered per account and group on this device.

const key = (userId: string, groupId: string) => `pollis:move-prompt-dismissed:${userId}:${groupId}`;

export function movePromptDismissed(userId: string | null, groupId: string): boolean {
  if (!userId) {
    return false;
  }
  try {
    return localStorage.getItem(key(userId, groupId)) === "1";
  } catch {
    return false;
  }
}

export function setMovePromptDismissed(userId: string, groupId: string): void {
  try {
    localStorage.setItem(key(userId, groupId), "1");
  } catch {
    // Storage unavailable: the prompt comes back next time, nothing worse.
  }
}
