/* The webview's privileges, pinned: a real CSP, the asset protocol off, and no direct `plugin:dialog` (see `src-tauri/src/pathscope.rs`). */

import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = fileURLToPath(new URL("../..", import.meta.url));
const SRC = fileURLToPath(new URL("../src", import.meta.url));

function readJson(relative: string): Record<string, unknown> {
  return JSON.parse(readFileSync(join(REPO, relative), "utf8"));
}

function tauriSecurity(): Record<string, unknown> {
  const conf = readJson("src-tauri/tauri.conf.json") as {
    app: { security: Record<string, unknown> };
  };
  return conf.app.security;
}

function walk(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      out.push(...walk(full));
    } else if (/\.(ts|tsx)$/.test(entry)) {
      out.push(full);
    }
  }
  return out;
}

test("the webview runs under a real content security policy", () => {
  const csp = tauriSecurity().csp as Record<string, string> | null;
  assert.ok(
    csp && typeof csp === "object",
    "app.security.csp must be a directive map, not null — null means no policy at all",
  );

  // Every unnamed directive falls back to default-src.
  assert.equal(csp["default-src"], "'self'");

  // The two that decide whether injected markup can run code.
  assert.equal(
    csp["script-src"],
    "'self'",
    "script-src must be exactly 'self' — the Vite bundle has no inline script, " +
      "and Tauri adds its own nonce for the IPC bootstrap",
  );
  assert.equal(csp["object-src"], "'none'");
  assert.equal(csp["frame-src"], "'none'");

  for (const directive of ["script-src", "default-src", "connect-src"]) {
    const value = csp[directive] ?? "";
    for (const escape of ["'unsafe-eval'", "'unsafe-inline'", "*"]) {
      assert.ok(
        !value.split(/\s+/).includes(escape),
        `${directive} must not contain ${escape} (got: ${value})`,
      );
    }
  }

  // IPC and the loopback servers only; everything else goes through Rust.
  const connect = csp["connect-src"] ?? "";
  for (const source of ["ipc:", "http://ipc.localhost", "http://127.0.0.1:*", "ws://127.0.0.1:*"]) {
    assert.ok(connect.includes(source), `connect-src must allow ${source}`);
  }
});

test("the asset protocol is off, in the config and in the cargo features", () => {
  const assetProtocol = tauriSecurity().assetProtocol as { enable?: boolean };
  assert.equal(
    assetProtocol?.enable,
    false,
    "assetProtocol reads native files on a scope of its own, bypassing " +
      "src-tauri/src/pathscope.rs — it must stay disabled",
  );

  const cargo = readFileSync(join(REPO, "src-tauri/Cargo.toml"), "utf8");
  const tauriDep = cargo
    .split("\n")
    .find((line) => line.startsWith("tauri = {"));
  assert.ok(tauriDep, "the tauri dependency line must exist");
  assert.ok(
    !tauriDep.includes("protocol-asset"),
    "the protocol-asset cargo feature must go with the disabled config",
  );

  const bridge = readFileSync(join(SRC, "bridge.ts"), "utf8");
  assert.ok(
    !bridge.includes("export { getVersion, relaunch, exit, convertFileSrc }"),
    "convertFileSrc mints asset:// URLs and must not be re-exported once the " +
      "protocol is off",
  );
});

test("the renderer cannot reach the dialog plugin directly", () => {
  const capabilities = readJson("src-tauri/capabilities/default.json") as {
    permissions: string[];
  };
  const dialogPermissions = capabilities.permissions.filter((p) =>
    p.startsWith("dialog:"),
  );
  assert.deepEqual(
    dialogPermissions,
    [],
    "the picker is driven from Rust (pick_open_paths / pick_save_path) so the " +
      "chosen path can be recorded before the renderer sees it; granting the " +
      "renderer dialog:* again would give it a path Rust never witnessed",
  );

  for (const file of walk(SRC)) {
    const source = readFileSync(file, "utf8");
    assert.ok(
      !source.includes("plugin:dialog|"),
      `${file} invokes the dialog plugin directly; use bridge/dialog.ts`,
    );
    assert.ok(
      !source.includes("@tauri-apps/plugin-dialog"),
      `${file} imports the dialog plugin directly; use bridge/dialog.ts`,
    );
  }
});

test("every fs command the bridge calls is granted to the renderer", () => {
  const { permissions } = readJson("src-tauri/capabilities/default.json") as {
    permissions: string[];
  };
  // Of the commands the bridge may call, those `fs:default` already carries.
  const inDefault = ["readFile", "readTextFile", "readDir", "exists"];
  const source = readFileSync(join(SRC, "bridge/fs.ts"), "utf8");
  const called = [...new Set([...source.matchAll(/\bmod\.(\w+)\(/g)].map((m) => m[1]))];
  assert.ok(called.includes("stat"), "expected bridge/fs.ts to call the plugin's stat");
  for (const name of called) {
    const granted = `fs:allow-${name.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`;
    assert.ok(
      inDefault.includes(name) || permissions.includes(granted),
      `bridge/fs.ts calls ${name}, which needs ${granted}: without it the call fails in the ` +
        "real app and passes in the browser mock",
    );
  }
});
