#!/usr/bin/env node
/**
 * `pollis`: the Pollis command line for App developers.
 *
 *   pollis app new <name> --lang ts|rust   a new App: one handler, a test, a README
 *   pollis app build                  compile to dist/app.wasm + dist/pollis-app.json, print the App hash
 *   pollis app test                   build, then run the tests offline in the real sandbox
 *   pollis app dev                    run it in a test group as a development build: pairs once, rebuilds and signs on save
 *   pollis app run                    run this build in a group: pairs once (the admin approves its App hash), then runs
 *   pollis app package                one executable to publish: the bot runtime with this App inside
 */

import { parseArgs } from "node:util";

import { BuildError, buildApp } from "./build.js";
import { DevToolMissing } from "./devtool.js";
import { NewError, newApp } from "./new.js";
import { devApp, packageApp, runApp } from "./runtime.js";
import { testApp } from "./test.js";

const HELP = `pollis app <command>

  new <name> --lang ts|rust
                         Create an App in TypeScript or Rust: one handler, a test and a README.
  build                  Compile the App to dist/app.wasm and write dist/pollis-app.json.
                         Prints the App hash an admin approves.
  test [files...]        Build, then run the App's tests offline in the real sandbox.
  dev                    Run the App for a test group while you work on it. The first time
                         it prints a pairing code: a group admin types it in Pollis
                         (Bots → Add a bot) and approves your developer key and what the
                         App asks for. Then it rebuilds and signs on every save, and each
                         build that asks for no more runs at once. Needs pollis-bot.
  run                    Build and run this exact build for a group: pairs the first time
                         (the admin approves its App hash), then just runs. Needs pollis-bot.
  package                Build, then write dist/<name>-<platform>: one executable that is the
                         bot runtime with this App inside, defaulting to Pollis cloud. That
                         file is what you publish; running it pairs and runs the App.

Options:
  --dir <path>           The App's directory (default: the current directory).
  --no-build             test: use the existing dist/ instead of building first.
  --sdk <path>           new: use the SDK from a Pollis checkout (its sdk/ts directory).
  --artifact <dir|url>   run: a built App (a directory or an https:// URL) instead of building this one.
  --webhook              dev, run: also serve the App's webhook on 127.0.0.1:8787.
  --data-dir <path>      dev, run: pollis-bot's data directory, if not the App's own.
  --target <platform>    package: macos, linux or windows (default: this machine's).
  --runtime <file>       package: the pollis-bot to embed the App in (default: the released one).
  --out <file>           package: where to write it.

Guide: https://github.com/pollis-app/pollis/blob/main/docs/bots/developer-guide.md`;

async function main(argv: string[]): Promise<number> {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      dir: { type: "string" },
      lang: { type: "string" },
      sdk: { type: "string" },
      "no-build": { type: "boolean" },
      artifact: { type: "string" },
      webhook: { type: "boolean" },
      target: { type: "string" },
      runtime: { type: "string" },
      out: { type: "string" },
      "data-dir": { type: "string" },
      help: { type: "boolean", short: "h" },
    },
  });
  const [group, command, ...rest] = positionals;
  if (values.help || group !== "app" || !command) {
    console.log(HELP);
    return values.help ? 0 : 2;
  }
  const dir = values.dir ?? ".";
  switch (command) {
    case "new": {
      const name = rest[0];
      if (!name) {
        console.error("usage: pollis app new <name> --lang ts|rust");
        return 2;
      }
      if (!values.lang) {
        console.error("say which language with --lang (TypeScript: --lang ts, Rust: --lang rust)");
        return 2;
      }
      const target = newApp({ name, lang: values.lang, parent: values.dir, sdk: values.sdk });
      const next = values.lang === "rust" ? "npx pollis app test" : "pnpm install\n  pnpm test";
      console.log(`Created ${target}\n\nNext:\n  cd ${name}\n  ${next}`);
      return 0;
    }
    case "build": {
      const built = await buildApp({ dir });
      console.log(
        `built ${built.manifest.name} ${built.manifest.version}\n` +
          `  dist/app.wasm         ${(built.bytes / 1024 / 1024).toFixed(1)} MB\n` +
          `  dist/pollis-app.json\n` +
          `App hash: ${built.appHash}`,
      );
      return 0;
    }
    case "test":
      return testApp({ dir, build: !values["no-build"], patterns: rest });
    case "dev":
      return devApp({ dir, dataDir: values["data-dir"], webhook: values.webhook });
    case "run":
      return runApp({ dir, dataDir: values["data-dir"], artifact: values.artifact, webhook: values.webhook });
    case "package":
      return packageApp({ dir, target: values.target, runtime: values.runtime, out: values.out });
    default:
      console.error(`unknown command \`pollis app ${command}\`\n\n${HELP}`);
      return 2;
  }
}

main(process.argv.slice(2)).then(
  (code) => {
    process.exitCode = code;
  },
  (e: unknown) => {
    if (e instanceof BuildError || e instanceof NewError || e instanceof DevToolMissing) {
      console.error(`error: ${e.message}`);
    } else {
      console.error(e);
    }
    process.exitCode = 1;
  },
);
