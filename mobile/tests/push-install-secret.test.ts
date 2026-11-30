/* The install secret sent with the push token (#2219): minted once, kept, never sent unkept. */

import test from "node:test";
import assert from "node:assert/strict";

import { createInstallSecret, type InstallSecretDeps } from "../lib/push/installSecret.ts";

function fakeStore(overrides: Partial<InstallSecretDeps> = {}) {
  const s = { value: null as string | null, mints: 0, warnings: 0 };
  const deps: InstallSecretDeps = {
    read: async () => s.value,
    write: async (v) => {
      s.value = v;
    },
    mint: async () => {
      s.mints += 1;
      return `secret-${s.mints}`;
    },
    warn: () => {
      s.warnings += 1;
    },
    ...overrides,
  };
  return { s, deps };
}

test("minted once and then read back, also across a relaunch", async () => {
  const { s, deps } = fakeStore();
  const get = createInstallSecret(deps);
  assert.equal(await get(), "secret-1");
  assert.equal(await get(), "secret-1");
  // A relaunch (or the next account) finds the same one.
  assert.equal(await createInstallSecret(deps)(), "secret-1");
  assert.equal(s.mints, 1);
});

test("concurrent registrations share one mint", async () => {
  const { s, deps } = fakeStore();
  const get = createInstallSecret(deps);
  const [x, y] = await Promise.all([get(), get()]);
  assert.equal(x, "secret-1");
  assert.equal(y, "secret-1");
  assert.equal(s.mints, 1);
});

test("a secret that could not be stored is never sent, and is retried", async () => {
  let failWrites = true;
  const { s, deps } = fakeStore({
    write: async (v) => {
      if (failWrites) {
        throw new Error("keychain");
      }
      s.value = v;
    },
  });
  const get = createInstallSecret(deps);
  assert.equal(await get(), null);
  assert.equal(s.warnings, 1, "said so, not silently");
  failWrites = false;
  assert.equal(await get(), "secret-2");
});

test("an unreadable store sends none rather than minting over it", async () => {
  const { s, deps } = fakeStore({
    read: async () => {
      throw new Error("locked");
    },
  });
  assert.equal(await createInstallSecret(deps)(), null);
  assert.equal(s.mints, 0);
  assert.equal(s.warnings, 1);
});
