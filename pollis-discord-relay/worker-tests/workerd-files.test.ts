/*
 * The attachment download in workerd, not Node (#2545). Every real Discord file was named
 * missing because `files.ts` built its Request with `redirect: "error"`, which workerd refuses
 * and Node accepts, so the Node-only tests passed. This boots `workerd/files-probe.ts` in
 * wrangler's local workerd and downloads from a stub CDN on localhost through workerd's own
 * `fetch`: a file arrives, and a redirect or an error status counts as a failed download.
 *
 * Skipped when wrangler/workerd is not installed (the PR check installs the relay with
 * `--prod`); the relay's deploy workflow runs it before every deploy.
 */

import test from "node:test";
import assert from "node:assert/strict";
import { createServer, type Server } from "node:http";
import { type AddressInfo } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

/** A stand-in for Discord's CDN: `/ok` (44 KB), `/redirect` (302), `/gone` (404), `/busy` (503). */
function stubCdn(): Promise<Server> {
  const server = createServer((req, res) => {
    const path = new URL(req.url ?? "/", "http://x").pathname;
    if (path === "/ok") {
      res.writeHead(200, { "content-type": "image/jpeg" });
      res.end(Buffer.alloc(44_100, 7));
    } else if (path === "/redirect") {
      res.writeHead(302, { location: "/ok" });
      res.end();
    } else if (path === "/busy") {
      res.writeHead(503);
      res.end();
    } else {
      res.writeHead(404);
      res.end();
    }
  });
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server)));
}

test("workerd: a Discord file downloads; a redirect or an error status is a failed download", { timeout: 120_000 }, async (t) => {
  process.env.WRANGLER_SEND_METRICS = "false";
  process.env.WRANGLER_LOG = "error";
  let worker: { url: Promise<URL>; fetch: (input: string) => Promise<Response>; dispose(): Promise<void> } | undefined;
  try {
    const wrangler = (await import("wrangler")) as unknown as {
      unstable_startWorker(options: unknown): Promise<typeof worker>;
    };
    worker = await wrangler.unstable_startWorker({
      name: "files-probe",
      entrypoint: join(root, "worker-tests/workerd/files-probe.ts"),
      compatibilityDate: "2026-07-08",
      dev: { remote: false, server: { hostname: "localhost", port: 0 }, inspector: false, watch: false, persist: false },
    });
    await worker!.url;
  } catch (e) {
    t.skip(`local workerd unavailable: ${(e as Error).message.split("\n")[0]}`);
    await worker?.dispose().catch(() => undefined);
    return;
  }
  const cdn = await stubCdn();
  try {
    const base = `http://127.0.0.1:${(cdn.address() as AddressInfo).port}`;
    const url = await worker!.url;
    const get = async (path: string, size = 44_100) => {
      const res = await fetch(new URL(`/?${new URLSearchParams({ url: base + path, size: String(size) })}`, url));
      assert.equal(res.status, 200, await res.clone().text());
      return (await res.json()) as { kind: string; bytes?: number };
    };
    assert.deepEqual(await get("/ok"), { kind: "ok", bytes: 44_100 });
    assert.deepEqual(await get("/redirect"), { kind: "download_3xx" });
    assert.deepEqual(await get("/gone"), { kind: "download_4xx" });
    assert.deepEqual(await get("/busy"), { kind: "download_5xx" });
    assert.deepEqual(await get("/ok", 26 * 1024 * 1024), { kind: "too_large" });
  } finally {
    cdn.close();
    await worker!.dispose();
  }
});
