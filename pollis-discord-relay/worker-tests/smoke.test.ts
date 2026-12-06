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

test("workerd: POST /v1/installations and an authenticated empty pull", { timeout: 120_000 }, async (t) => {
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
    const created = await fetch(new URL("/v1/installations", url), { method: "POST", body: "{}" });
    assert.equal(created.status, 201);
    const body = (await created.json()) as { installation_id: string; secret: string };
    assert.match(body.installation_id, /^[a-z2-7]{26}$/);
    assert.match(body.secret, /^prs_[A-Za-z0-9_-]{43}$/);
    const pull = await fetch(new URL("/v1/pull", url), {
      method: "POST",
      headers: { authorization: `Bearer ${body.secret}` },
      body: "{}",
    });
    assert.equal(pull.status, 200);
    assert.deepEqual(await pull.json(), { links: [], channels: [], messages: [], events: [], more: false, retry_after_ms: null });
    const bad = await fetch(new URL("/v1/pull", url), { method: "POST", headers: { authorization: "Bearer prs_x" }, body: "{}" });
    assert.equal(bad.status, 401);
  } finally {
    await worker!.dispose();
  }
});
