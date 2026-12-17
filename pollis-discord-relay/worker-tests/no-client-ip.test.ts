/*
 * No client IPs or request headers recorded anywhere (Pollis hard rule; same guard as
 * pollis-delivery/worker-tests/updates-no-client-ip.test.ts).
 *
 * Pinned: Workers Logs, Logpush and tail consumers off in both configs; the Worker source never
 * logs, never reads a client address, and reads exactly one request header (Authorization).
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

function jsonc(path: string): Record<string, unknown> {
  const raw = readFileSync(path, "utf8");
  const stripped = raw.replace(/("(?:[^"\\]|\\.)*")|\/\/[^\n]*/g, (_m, str: string | undefined) => str ?? "");
  return JSON.parse(stripped);
}

function code(path: string): string {
  return readFileSync(path, "utf8")
    .split("\n")
    .filter((line) => !line.trim().startsWith("//") && !line.trim().startsWith("*"))
    .join("\n");
}

const sources = readdirSync(join(root, "worker"))
  .filter((f) => f.endsWith(".ts"))
  .map((f) => ({ name: f, text: code(join(root, "worker", f)) }));

for (const env of ["dev", "prod"]) {
  test(`wrangler.${env}.jsonc: Workers Logs, Logpush and tail consumers are off`, () => {
    const config = jsonc(join(root, `wrangler.${env}.jsonc`));
    assert.deepEqual(config.observability, { enabled: false });
    assert.equal(config.logpush, false);
    assert.equal(config.tail_consumers, undefined);
  });

  test(`wrangler.${env}.jsonc: only the relay's own bindings (no Turso, R2, KV, D1)`, () => {
    const config = jsonc(join(root, `wrangler.${env}.jsonc`));
    for (const key of ["r2_buckets", "kv_namespaces", "d1_databases", "services", "analytics_engine_datasets"]) {
      assert.equal(config[key], undefined, key);
    }
    const dos = (config.durable_objects as { bindings: { class_name: string }[] }).bindings.map((b) => b.class_name);
    assert.deepEqual(dos.sort(), ["ClaimPickup", "DiscordApi", "Gateway", "Guild", "Move"]);
    const migrations = config.migrations as { new_sqlite_classes: string[] }[];
    assert.deepEqual([...migrations[0].new_sqlite_classes].sort(), ["DiscordApi", "Gateway", "Guild", "Installation"]);
    const secrets = (config.secrets_store_secrets as { binding: string }[]).map((s) => s.binding).sort();
    // The dev DS's access key, dev only (`config.test.ts`).
    const own = ["DISCORD_BOT_TOKEN", "DISCORD_CLAIM_KEY", "DISCORD_CLIENT_SECRET", "MOVE_TICKET_KEY"];
    assert.deepEqual(secrets, env === "dev" ? [...own.slice(0, 3), "DS_DEV_KEY", own[3]] : own);
  });
}

test("dev and prod are separate workers on separate hosts", () => {
  const dev = jsonc(join(root, "wrangler.dev.jsonc"));
  const prod = jsonc(join(root, "wrangler.prod.jsonc"));
  assert.equal(dev.name, "pollis-discord-relay-dev");
  assert.equal(prod.name, "pollis-discord-relay");
  assert.equal((dev.vars as Record<string, string>).PUBLIC_ORIGIN, "https://discord-relay-dev.pollis.com");
  assert.equal((prod.vars as Record<string, string>).PUBLIC_ORIGIN, "https://discord-relay.pollis.com");
  assert.deepEqual(dev.routes, [{ pattern: "discord-relay-dev.pollis.com", custom_domain: true }]);
  assert.deepEqual(prod.routes, [{ pattern: "discord-relay.pollis.com", custom_domain: true }]);
});

test("the Worker never logs and never reads a client address", () => {
  for (const { name, text } of sources) {
    assert.ok(!/\bconsole\s*\./.test(text), `${name} logs`);
    assert.ok(!/cf-connecting-ip|x-forwarded-for|x-real-ip|true-client-ip|["'`]forwarded["'`]/i.test(text), `${name} reads an address header`);
    assert.ok(!/request\.cf\b|\.cf\s*\?\.|\["cf"\]/.test(text), `${name} reads request.cf`);
  }
});

test("the only request header read is Authorization (in index.ts)", () => {
  for (const { name, text } of sources) {
    const reads = [...text.matchAll(/request\.headers\.(get|has|entries|forEach|keys|values)\(([^)]*)\)/g)];
    for (const r of reads) {
      assert.equal(name, "index.ts", `${name} reads request headers`);
      assert.equal(r[1], "get");
      assert.equal(r[2], '"authorization"');
    }
    assert.ok(!/\[\.\.\.request\.headers|Object\.fromEntries\(request\.headers/.test(text), `${name} copies request headers`);
  }
});
