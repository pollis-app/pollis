/*
 * Smoke test: boots the real Worker in workerd (wrangler's local mode, offline) and creates an
 * installation. Skipped when wrangler/workerd cannot start here.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

test("workerd: the health check, and a move refused without a ticket", { timeout: 120_000 }, async (t) => {
  process.env.WRANGLER_SEND_METRICS = "false";
  process.env.WRANGLER_LOG = "error";
  let worker: { url: Promise<URL>; fetch: (input: string, init?: RequestInit) => Promise<Response>; dispose(): Promise<void> } | undefined;
  try {
    const wrangler = (await import("wrangler")) as unknown as {
      unstable_startWorker(options: unknown): Promise<typeof worker>;
    };
    worker = await wrangler.unstable_startWorker({
      config: join(root, "wrangler.dev.jsonc"),
      dev: { remote: false, server: { hostname: "localhost", port: 0 }, inspector: false, watch: false, persist: false },
    });
    await worker!.url;
  } catch (e) {
    t.skip(`local workerd unavailable: ${(e as Error).message.split("\n")[0]}`);
    await worker?.dispose().catch(() => undefined);
    return;
  }
  try {
    const url = await worker!.url;
    const health = await fetch(new URL("/v1/health", url));
    assert.equal(health.status, 200);
    const begin = await fetch(new URL("/v1/moves/begin", url), { method: "POST", body: JSON.stringify({ group_id: "g1", ticket: "x" }) });
    assert.equal(begin.status, 401);
    const unknown = await fetch(new URL("/v1/installations", url), { method: "POST", body: "{}" });
    assert.equal(unknown.status, 404, "the bridge App's routes are gone");
  } finally {
    await worker!.dispose();
  }
});
