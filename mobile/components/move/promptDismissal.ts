// "Not now" on a moved group's Connect Discord prompt (#1180), remembered per user and group on
// this device; best-effort, like the Groups tab's last group.

import * as SecureStore from "expo-secure-store";

function key(userId: string, groupId: string): string {
  return `pollis.movePrompt.${`${userId}.${groupId}`.replace(/[^A-Za-z0-9._-]/g, "_")}`;
}

export async function readPromptDismissed(userId: string, groupId: string): Promise<boolean> {
  try {
    return (await SecureStore.getItemAsync(key(userId, groupId))) === "1";
  } catch {
    return false;
  }
}

export function writePromptDismissed(userId: string, groupId: string): void {
  SecureStore.setItemAsync(key(userId, groupId), "1").catch(() => {});
}
