/**
 * `pollis app run`, `pollis app dev` and `pollis app package`: the App with
 * the bot runtime, `pollis-bot` (#2383: a bot is an App you run).
 *
 * - `run`: build, then `pollis-bot start --artifact dist`: the first time it
 *   prints a pairing code; an admin types it in Pollis (Bots → Add a bot) and
 *   approves the App there, in the same step. Later runs just run.
 * - `dev`: the same, as a development build: built and signed with your
 *   developer key (`pollis-bot app dev-key`, `app sign`), so the admin approves
 *   the key once at pairing and every later build that asks for no more runs
 *   without a new approval. Rebuilds and re-signs on every save; the runtime
 *   checks the file and its signature before each job.
 * - `package`: one executable to publish: the runtime with the App embedded
 *   (`pollis-bot package`).
 */

import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { accessSync, chmodSync, constants, existsSync, mkdirSync, renameSync, watch, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { BuildError, buildApp } from "./build.js";

const EXE = process.platform === "win32" ? "pollis-bot.exe" : "pollis-bot";

function executable(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** `$POLLIS_BOT_BIN`, else `pollis-bot` on PATH, else a build in the Pollis repo this CLI lives in. */
export function findBot(): string | undefined {
  const fromEnv = process.env.POLLIS_BOT_BIN;
  if (fromEnv) {
    if (!executable(fromEnv)) {
      throw new BuildError(`POLLIS_BOT_BIN is ${fromEnv}, which is not an executable file`);
    }
    return fromEnv;
  }
  for (const dir of (process.env.PATH ?? "").split(delimiter)) {
    if (dir && executable(join(dir, EXE))) {
      return join(dir, EXE);
    }
  }
  let dir = dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 6; i++) {
    for (const profile of ["release", "debug"]) {
      const candidate = join(dir, "target", profile, EXE);
      if (existsSync(join(dir, "Cargo.toml")) && executable(candidate)) {
        return candidate;
      }
    }
    dir = dirname(dir);
  }
  return undefined;
}

/** Where released runtimes are announced (the CLI release publishes `pollis-bot` beside `pollis`). */
export const RUNTIME_INDEX = "https://cdn.pollis.com/releases/cli/latest.json";

/** The platform names releases use: `macos`, `linux`, `windows`. */
export function platformName(platform: NodeJS.Platform = process.platform): string {
  switch (platform) {
    case "darwin":
      return "macos";
    case "win32":
      return "windows";
    default:
      return "linux";
  }
}

/**
 * The released runtime for `platform`, downloaded once into
 * `~/.cache/pollis/runtime/<version>/` (HTTPS from the release CDN). It has
 * Pollis cloud compiled in, so the App it carries needs no settings.
 */
export async function downloadRuntime(platform: string): Promise<string> {
  const index = await fetch(RUNTIME_INDEX);
  if (!index.ok) {
    throw new BuildError(`could not read ${RUNTIME_INDEX} (${index.status}); pass --runtime <pollis-bot file>`);
  }
  const latest = (await index.json()) as Record<string, string>;
  const url = latest[`bot_${platform}`];
  if (!url || !/^https:\/\//.test(url)) {
    throw new BuildError(`no released pollis-bot for ${platform} yet; pass --runtime <pollis-bot file>`);
  }
  const target = join(homedir(), ".cache", "pollis", "runtime", latest.version ?? "latest", basename(new URL(url).pathname));
  if (executable(target)) {
    return target;
  }
  const res = await fetch(url);
  if (!res.ok) {
    throw new BuildError(`could not download ${url} (${res.status})`);
  }
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(`${target}.partial`, Buffer.from(await res.arrayBuffer()));
  chmodSync(`${target}.partial`, 0o755);
  renameSync(`${target}.partial`, target);
  return target;
}

function requireBot(): string {
  const bot = findBot();
  if (!bot) {
    throw new BuildError(
      "`pollis-bot` was not found. It is the runtime that runs your App for a group.\n" +
        "Install it (docs/bots/self-hosting.md), put it on your PATH, or set POLLIS_BOT_BIN.",
    );
  }
  return bot;
}

export interface RuntimeOptions {
  dir: string;
  /** `pollis-bot --data-dir`, if not the App's own. */
  dataDir?: string;
  /** `start --webhook`: also serve the App's webhook. */
  webhook?: boolean;
}

function botArgs(options: RuntimeOptions, args: string[]): string[] {
  return options.dataDir ? ["--data-dir", options.dataDir, ...args] : args;
}

/** Run a `pollis-bot` step to completion with its output on this terminal. */
function step(bot: string, options: RuntimeOptions, args: string[]): void {
  const result = spawnSync(bot, botArgs(options, args), { stdio: "inherit" });
  if (result.error) {
    throw result.error;
  }
  if (result.status !== 0) {
    throw new BuildError(`\`pollis-bot ${args.slice(0, 2).join(" ")}\` failed (exit ${result.status})`);
  }
}

/** `pollis-bot start --artifact <artifact>` in the foreground: pairs the first time, then runs. */
function startBot(bot: string, options: RuntimeOptions, artifact: string): { child: ChildProcess; done: Promise<number> } {
  const args = ["start", "--artifact", artifact, ...(options.webhook ? ["--webhook"] : [])];
  const child = spawn(bot, botArgs(options, args), { stdio: "inherit" });
  const done = new Promise<number>((resolveDone, reject) => {
    child.on("error", reject);
    child.on("exit", (code, signal) => resolveDone(code ?? (signal ? 1 : 0)));
  });
  for (const sig of ["SIGINT", "SIGTERM"] as const) {
    process.once(sig, () => child.kill(sig));
  }
  return { child, done };
}

/**
 * `pollis app run`: build this App (or take `artifact`) and start it: the
 * first time it pairs (an admin approves this exact build), then it runs.
 */
export async function runApp(options: RuntimeOptions & { artifact?: string }): Promise<number> {
  const bot = requireBot();
  let artifact = options.artifact;
  if (!artifact) {
    const built = await buildApp({ dir: options.dir, quiet: true });
    console.log(`built ${built.manifest.name} ${built.manifest.version} (App hash ${built.appHash})`);
    artifact = dirname(built.component);
  } else if (!/^https:\/\//.test(artifact)) {
    artifact = resolve(artifact);
  }
  return startBot(bot, options, artifact).done;
}

/**
 * `pollis app dev`: a development installation that follows your edits.
 * Rebuilds and re-signs on every save under the App's source; the runtime
 * picks the new build up at its next job.
 */
export async function devApp(options: RuntimeOptions): Promise<number> {
  const bot = requireBot();
  const dir = resolve(options.dir);

  console.log("Your developer key (the admin approves it once, when adding the bot; it is kept on this machine):");
  step(bot, options, ["app", "dev-key"]);

  const build = async (): Promise<boolean> => {
    try {
      const built = await buildApp({ dir, quiet: true });
      step(bot, options, ["app", "sign", "--artifact", dirname(built.component)]);
      console.log(`[pollis app dev] built and signed ${built.manifest.name} ${built.manifest.version} (App hash ${built.appHash})`);
      return true;
    } catch (e) {
      console.error(`[pollis app dev] build failed; the bot keeps the last good build:\n${(e as Error).message}`);
      return false;
    }
  };
  if (!(await build())) {
    return 1;
  }

  // Rebuild on save: one build at a time, and edits made during a build
  // trigger exactly one more.
  let building = false;
  let again = false;
  const rebuild = async (): Promise<void> => {
    if (building) {
      again = true;
      return;
    }
    building = true;
    do {
      again = false;
      await build();
    } while (again);
    building = false;
  };
  const watched = ["src", "package.json", "Cargo.toml", "Cargo.lock"].map((p) => join(dir, p)).filter((p) => existsSync(p));
  const watchers = watched.map((p) =>
    watch(p, { recursive: true }, () => {
      void rebuild();
    }),
  );
  console.log(`[pollis app dev] watching ${watched.map((p) => p.slice(dir.length + 1)).join(", ")}; Ctrl+C stops`);

  const { done } = startBot(bot, options, join(dir, "dist"));
  const code = await done;
  for (const w of watchers) {
    w.close();
  }
  return code;
}

export interface PackageOptions {
  dir: string;
  /** The runtime to embed the App in (e.g. one built for another platform). */
  runtime?: string;
  /** The platform it is for, naming the file: `macos`, `linux` or `windows` (default: this one). */
  target?: string;
  /** The file to write (default: `dist/<name>-<target>`). */
  out?: string;
}

/**
 * `pollis app package`: build, then write one executable that is the bot
 * runtime with this App embedded: what a person downloads and runs. The
 * runtime is `--runtime`, else the released one for the target (downloaded),
 * else (this machine's platform only) a local `pollis-bot`.
 */
export async function packageApp(options: PackageOptions): Promise<number> {
  const target = options.target ?? platformName();
  if (!["macos", "linux", "windows"].includes(target)) {
    throw new BuildError(`--target must be macos, linux or windows, not ${target}`);
  }
  const built = await buildApp({ dir: options.dir, quiet: true });
  console.log(`built ${built.manifest.name} ${built.manifest.version} (App hash ${built.appHash})`);
  const local = findBot();
  let runtime = options.runtime ? resolve(options.runtime) : undefined;
  if (!runtime && target !== platformName()) {
    runtime = await downloadRuntime(target);
  }
  if (!runtime && !local) {
    runtime = await downloadRuntime(target);
  }
  const packer = local ?? runtime;
  if (!packer) {
    throw new BuildError("no pollis-bot runtime to package with; pass --runtime <file>");
  }
  const ext = target === "windows" ? ".exe" : "";
  const out = resolve(options.out ?? join(options.dir, "dist", `${built.manifest.name}-${target}${ext}`));
  const args = ["package", "--artifact", dirname(built.component), "--out", out, ...(runtime ? ["--runtime", runtime] : [])];
  step(packer, { dir: options.dir }, args);
  if (target === "macos" && process.platform === "darwin") {
    // A download keeps the executable bit only inside an archive; the zip is also what you notarize.
    const zip = `${out}.zip`;
    const zipped = spawnSync("ditto", ["-c", "-k", "--keepParent", out, zip], { stdio: "inherit" });
    if (zipped.status === 0) {
      console.log(`  ${zip}  (publish this one on macOS; see "Publishing it" in the developer guide)`);
    }
  }
  return 0;
}
