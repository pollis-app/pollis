// Which share the picker last showed (#2379), kept across launches: the intake drops a share
// whose picker an earlier run showed and then closed without a send or a cancel, instead of
// reopening it (`intakeStep` in ./pending). Only one share waits at a time and ids are never
// reused, so one id is enough.

import * as SecureStore from "expo-secure-store";

const KEY = "pollis.share.lastShown";

export async function lastShownShare(): Promise<string | null> {
  try {
    return await SecureStore.getItemAsync(KEY);
  } catch {
    return null;
  }
}

export async function markShareShown(id: string): Promise<void> {
  try {
    await SecureStore.setItemAsync(KEY, id);
  } catch {
    // At worst the share is offered once more on the next launch.
  }
}
