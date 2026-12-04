// The install secret sent with the push token (#2219). Import-free for node tests.
//
// A device id is per account, so the DS cannot tell from one that the next account signed in on
// this phone is the same install that holds the token. The secret says it: minted once per
// install by the core, kept beside the token, never in an account's data, so a sign-out, a wipe
// or a reinstall that keeps the token keeps it too. The DS stores only its hash and moves the
// token to another account only for the install that presents it (#1090 still holds: the token
// string alone moves nothing).
//
// Where it lives decides that: iOS keeps Expo's installation id, which the Expo token follows,
// in the keychain (after first unlock, this device only), so the secret goes there with the same
// accessibility. On Android both live in app data and go together on a reinstall.

export interface InstallSecretDeps {
  read(): Promise<string | null>;
  write(secret: string): Promise<void>;
  mint(): Promise<string>;
  warn(message: string, error?: unknown): void;
}

/**
 * This install's secret, minted and stored on first use. Null when it cannot be kept: a secret
 * the next launch would not find is worse than none (the DS would bind the token to it), so the
 * token is then registered without one and the DS keeps the device rule.
 */
export function createInstallSecret(deps: InstallSecretDeps): () => Promise<string | null> {
  let pending: Promise<string | null> | null = null;

  async function load(): Promise<string | null> {
    try {
      const stored = await deps.read();
      if (stored) {
        return stored;
      }
    } catch (e) {
      deps.warn("[push] install secret unreadable; registering without it:", e);
      return null;
    }
    try {
      const fresh = await deps.mint();
      await deps.write(fresh);
      // Read back, so only a secret the next launch will find is ever sent.
      return (await deps.read()) === fresh ? fresh : null;
    } catch (e) {
      deps.warn("[push] install secret not stored; registering without it:", e);
      return null;
    }
  }

  return () => {
    // One mint per process even when registrations race; a failure is retried next time.
    if (!pending) {
      pending = load().then((secret) => {
        if (secret === null) {
          pending = null;
        }
        return secret;
      });
    }
    return pending;
  };
}
