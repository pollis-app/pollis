// The CLI end to end for Apps written in Rust: `new`, `build`, `test`, `run` and
// `dev` on real Apps, through cargo and the real App host. Needs the
// wasm32-wasip2 target (the template's rust-toolchain.toml asks rustup for it).

import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { buildApp, BuildError } from "../dist/build.js";
import { findDevTool } from "../dist/devtool.js";
import { newApp } from "../dist/new.js";

const here = dirname(fileURLToPath(import.meta.url));
const sdk = join(here, "..", "..");
const main = join(here, "..", "dist", "main.js");
const scratch = mkdtempSync(join(tmpdir(), "pollis-cli-rust-test-"));
after(() => rmSync(scratch, { recursive: true, force: true }));

function packageVersion(dir: string): string {
  return (JSON.parse(readFileSync(join(sdk, dir, "package.json"), "utf8")) as { version: string }).version;
}

function template(parent: string): string {
  mkdirSync(join(scratch, parent), { recursive: true });
  return newApp({ name: "hello-bot", lang: "rust", parent: join(scratch, parent), sdk });
}

/** The template, with its source replaced by a fixture's. */
function kitchenSink(parent: string): string {
  const dir = template(parent);
  rmSync(join(dir, "tests"), { recursive: true });
  cpSync(join(here, "fixtures", "rust-kitchen-sink"), dir, { recursive: true });
  const cargo = readFileSync(join(dir, "Cargo.toml"), "utf8")
    .replace('name = "hello-bot"', 'name = "kitchen-sink"')
    .replace('version = "0.1.0"', 'version = "1.2.3"')
    .replace('description = "A Pollis App."', `description = "Every handler and host function, for the CLI's tests."`)
    .replace("[dependencies]\n", '[dependencies]\nserde_json = "1"\n');
  writeFileSync(join(dir, "Cargo.toml"), cargo);
  return dir;
}

function withSource(parent: string, source: string): string {
  const dir = template(parent);
  writeFileSync(join(dir, "src", "lib.rs"), source);
  return dir;
}

/** A stand-in `pollis-bot` that records its arguments and exits 0. */
function fakeBot(name: string): { bin: string; calls: () => string[] } {
  const dir = join(scratch, "bots", name);
  mkdirSync(dir, { recursive: true });
  const log = join(dir, "calls.log");
  const bin = join(dir, "pollis-bot");
  writeFileSync(bin, `#!/bin/sh\necho "$*" >> "${log}"\n`);
  chmodSync(bin, 0o755);
  return { bin, calls: () => (existsSync(log) ? readFileSync(log, "utf8").trim().split("\n") : []) };
}

function cli(args: string[], env: NodeJS.ProcessEnv = {}) {
  return spawnSync(process.execPath, [main, "app", ...args], {
    encoding: "utf8",
    env: { ...process.env, POLLIS_APP_DEV_BIN: findDevTool(), ...env },
  });
}

describe("pollis app new --lang rust", () => {
  test("the template builds and its own tests pass in the real sandbox", () => {
    const dir = template("e2e");
    for (const f of ["Cargo.toml", "README.md", ".gitignore", "rust-toolchain.toml", "src/lib.rs", "tests/hello.rs"]) {
      assert.ok(readFileSync(join(dir, f), "utf8").length > 0, f);
    }
    assert.match(readFileSync(join(dir, "README.md"), "utf8"), /^# hello-bot/);
    const run = cli(["test", "--dir", dir]);
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.match(run.stdout, /test result: ok\. 3 passed/);
  });

  test("--sdk needs the Pollis repo's sdk/ts directory", () => {
    assert.throws(() => newApp({ name: "x", lang: "rust", parent: scratch, sdk: join(scratch, "nowhere") }), /expected the Pollis repo's sdk\/ts/);
  });

  test("without --sdk the App depends on the released crate", () => {
    mkdirSync(join(scratch, "released"), { recursive: true });
    const dir = newApp({ name: "hello-bot", lang: "rust", parent: join(scratch, "released") });
    const [major, minor] = packageVersion("cli").split(".");
    assert.match(readFileSync(join(dir, "Cargo.toml"), "utf8"), new RegExp(`^pollis-app = "${major}\\.${minor}"$`, "m"));
    assert.equal(existsSync(join(dir, "vendor")), false);
  });

  test("the SDK packages and the crate are released together", () => {
    const cli = packageVersion("cli");
    assert.equal(packageVersion("app"), cli);
    assert.equal(packageVersion("pollis"), cli);
    const crate = readFileSync(join(sdk, "..", "rust", "pollis-app", "Cargo.toml"), "utf8").match(/^version = "([^"]+)"$/m)?.[1];
    assert.ok(crate, "no version in sdk/rust/pollis-app/Cargo.toml");
    // A new Rust App asks for the crate at the CLI's major.minor, so that crate version must exist.
    assert.equal(crate.split(".").slice(0, 2).join("."), cli.split(".").slice(0, 2).join("."));
  });

  test("run builds, then starts the App in pollis-bot (it pairs the first time)", () => {
    const dir = template("run");
    const { bin, calls } = fakeBot("run");
    const run = cli(["run", "--dir", dir, "--data-dir", "/d"], { POLLIS_BOT_BIN: bin });
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.deepEqual(calls(), [`--data-dir /d start --artifact ${join(dir, "dist")}`]);
    assert.match(run.stdout, /App hash [0-9a-f]{64}/);
  });

  test("dev prints the developer key, signs each build and starts the development build", () => {
    const dir = template("dev");
    const { bin, calls } = fakeBot("dev");
    const run = cli(["dev", "--dir", dir], { POLLIS_BOT_BIN: bin });
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.deepEqual(calls(), ["app dev-key", `app sign --artifact ${join(dir, "dist")}`, `start --artifact ${join(dir, "dist")}`]);
    assert.match(run.stdout, /built and signed hello-bot/);
  });
});

describe("pollis app build, for Rust", () => {
  test("is reproducible: the same source and lockfile give the same App hash, wherever it is built", async () => {
    const first = template("repro-a");
    const a = await buildApp({ dir: first, quiet: true });
    const second = template("deeper/still/repro-b");
    cpSync(join(first, "Cargo.lock"), join(second, "Cargo.lock"));
    const b = await buildApp({ dir: second, quiet: true });
    rmSync(join(first, "target"), { recursive: true });
    const again = await buildApp({ dir: first, quiet: true });
    assert.match(a.appHash, /^[0-9a-f]{64}$/);
    assert.equal(a.appHash, b.appHash);
    assert.equal(a.appHash, again.appHash);
    assert.deepEqual(readFileSync(a.component), readFileSync(b.component));
  });

  test("a change to the source changes the App hash", async () => {
    const first = template("change-a");
    const a = await buildApp({ dir: first, quiet: true });
    const lib = join(first, "src", "lib.rs");
    writeFileSync(lib, readFileSync(lib, "utf8").replace("Hello, {who}!", "Howdy, {who}!"));
    const b = await buildApp({ dir: first, quiet: true });
    assert.notEqual(a.appHash, b.appHash);
  });

  test("a lockfile that does not match Cargo.toml is refused, not silently updated", async () => {
    const dir = template("stale-lock");
    await buildApp({ dir, quiet: true });
    const cargo = join(dir, "Cargo.toml");
    writeFileSync(cargo, readFileSync(cargo, "utf8").replace("[dependencies]\n", '[dependencies]\nitoa = "1"\n'));
    await assert.rejects(buildApp({ dir, quiet: true }), /Cargo\.lock does not match Cargo\.toml/);
  });

  test("emits the manifest from the code, with Cargo.toml defaults", async () => {
    const built = await buildApp({ dir: kitchenSink("manifest"), quiet: true });
    assert.deepEqual(JSON.parse(readFileSync(built.manifestPath, "utf8")), {
      name: "kitchen-sink",
      version: "1.2.3",
      description: "Every handler and host function, for the CLI's tests.",
      triggers: ["messages", "mentions", "commands", "schedule", "webhook"],
      read: { channels: ["#support"], history: 7, events: ["created", "edited"] },
      actions: ["post", "reply", "react"],
      state: { quota: 1024 },
      egress: ["api.example.com"],
      commands: [
        { name: "count", description: "Count up" },
        { name: "ticket", description: "File a ticket", arg_hint: "<title>" },
        { name: "leak", description: "Try an undeclared host" },
        { name: "edit", description: "Try an undeclared action" },
        { name: "history", description: "Read history" },
        { name: "random", description: "Roll" },
        { name: "throw", description: "Fail" },
        { name: "panic", description: "Fail harder" },
        { name: "other", description: "Falls through" },
      ],
      schedules: [{ name: "daily", every: 86400, offset: 32400 }],
    });
  });

  test("a manifest mistake is refused at build, naming the Rust handler", async () => {
    const dir = withSource(
      "bad-manifest",
      `use pollis_app::{Command, Context, Manifest};
fn on_command(_: Command, _: &Context) -> pollis_app::Result { Ok(()) }
pollis_app::app! { manifest: Manifest::new().channels(["*"]), on_command: on_command }
`,
    );
    await assert.rejects(buildApp({ dir, quiet: true }), (e: Error) => {
      assert.ok(e instanceof BuildError);
      assert.match(e.message, /^manifest: `on_command` needs its commands declared/);
      return true;
    });
  });

  test("a component the App host would refuse is refused at build", async () => {
    const dir = withSource(
      "sockets",
      `use pollis_app::{Context, Manifest, Message};
fn on_message(_: Message, _: &Context) -> pollis_app::Result {
    std::net::TcpStream::connect("192.0.2.1:80")?;
    Ok(())
}
pollis_app::app! { manifest: Manifest::new().channels(["*"]), on_message: on_message }
`,
    );
    await assert.rejects(buildApp({ dir, quiet: true }), (e: Error) => {
      assert.ok(e instanceof BuildError);
      assert.match(e.message, /the App host refuses this build/);
      assert.match(e.message, /wasi:sockets/);
      return true;
    });
    assert.equal(existsSync(join(dir, "dist", "app.wasm")), false);
  });

  test("a compile error reaches the developer", async () => {
    const dir = withSource("broken", "this is not rust\n");
    await assert.rejects(buildApp({ dir, quiet: true }), /compiling the App failed/);
  });
});

describe("the alerts App (apps/alerts)", () => {
  const repo = join(sdk, "..", "..");
  const published = readFileSync(join(repo, "apps", "alerts", "APP_HASH"), "utf8").trim();

  /** The App and the SDK it links to, as a fresh checkout at `parent` has them. */
  function checkout(parent: string): string {
    const root = join(scratch, parent);
    const skip = (source: string) => !/\/(target|dist)$/.test(source);
    cpSync(join(repo, "apps", "alerts"), join(root, "apps", "alerts"), { recursive: true, verbatimSymlinks: true, filter: skip });
    cpSync(join(repo, "sdk", "rust", "pollis-app"), join(root, "sdk", "rust", "pollis-app"), { recursive: true, filter: skip });
    return join(root, "apps", "alerts");
  }

  test("its source builds to the published App hash, wherever it is checked out", async () => {
    const a = await buildApp({ dir: checkout("alerts-a"), quiet: true });
    const b = await buildApp({ dir: checkout("deeper/alerts-b"), quiet: true });
    assert.equal(a.appHash, published, "see apps/alerts/README.md, Changing it");
    assert.equal(b.appHash, published);
  });

  test("its own tests pass in the real sandbox", () => {
    const run = cli(["test", "--dir", checkout("alerts-test")]);
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.match(run.stdout, /test result: ok\. 6 passed/);
  });
});

describe("pollis_app in the real sandbox", () => {
  test("every handler and host function, through pollis_app::testing", () => {
    const run = cli(["test", "--dir", kitchenSink("sandbox")]);
    assert.equal(run.status, 0, run.stdout + run.stderr);
    assert.match(run.stdout, /test result: ok\. 12 passed/);
  });
});
