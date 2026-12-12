/*
 * The relay's deploy configs: the dev DS's access key is bound in dev only, never in prod.
 */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { devKey, dsPost } from "../worker/ds.ts";
import type { Env } from "../worker/env.ts";

function config(name: string): Record<string, unknown> {
  const text = readFileSync(new URL(`../${name}`, import.meta.url), "utf8");
  // JSONC: drop comments outside strings and trailing commas.
  const noComments = text.replace(/("(?:\\.|[^"\\])*")|\/\/[^\n]*|\/\*[\s\S]*?\*\//g, (_, s) => s ?? "");
  return JSON.parse(noComments.replace(/,(\s*[}\]])/g, "$1"));
}

function bindings(name: string): string[] {
  const secrets = (config(name).secrets_store_secrets ?? []) as { binding: string }[];
  const vars = Object.keys((config(name).vars ?? {}) as Record<string, unknown>);
  return [...secrets.map((s) => s.binding), ...vars];
}

test("the dev DS key is bound in dev only, never in prod", () => {
  assert.ok(bindings("wrangler.dev.jsonc").includes("DS_DEV_KEY"));
  assert.ok(!bindings("wrangler.prod.jsonc").includes("DS_DEV_KEY"), "prod must never carry the dev DS key");
});

function capture(extra: Partial<Env>) {
  const seen: Headers[] = [];
  const env = {
    DS_URL: "https://ds.test",
    DS_FETCH: async (r: Request) => {
      seen.push(r.headers);
      return new Response("{}", { status: 200 });
    },
    ...extra,
  } as unknown as Env;
  return { env, seen };
}

test("a DS call carries the dev key when bound (the first of old,new), and none otherwise", async () => {
  const bound = capture({ DS_DEV_KEY: { get: async () => " new-key , old-key" } } as Partial<Env>);
  await dsPost(bound.env, "/v1/relay/writer", {});
  assert.equal(bound.seen[0].get("x-pollis-dev-key"), "new-key");
  const none = capture({});
  await dsPost(none.env, "/v1/relay/writer", {});
  assert.equal(none.seen[0].get("x-pollis-dev-key"), null);
  assert.equal(await devKey({ DS_DEV_KEY: "" } as unknown as Env), undefined);
});
