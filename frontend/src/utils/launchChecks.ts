/** Launch-time ordering (#2185): the update check and the session reads go to different hosts and
 *  don't depend on each other, so both start at once; the update's answer is still taken first, so
 *  an available update wins before any session outcome (PIN keypad, enrollment, sign-in) is shown. */

export type LaunchOutcome<S> = { kind: "update" } | { kind: "session"; value: S };

/** Run `checkUpdate` and `readSession` together. Resolves `update` when an update is available,
 *  whatever the session reads did; otherwise the session reads' result (or their error). */
export async function updateWinsOverSession<S>(
  checkUpdate: () => Promise<boolean>,
  readSession: () => Promise<S>,
): Promise<LaunchOutcome<S>> {
  const session = readSession();
  // Taken below or dropped when an update wins; never an unhandled rejection meanwhile.
  session.catch(() => {});
  if (await checkUpdate()) {
    return { kind: "update" };
  }
  return { kind: "session", value: await session };
}
