# @pollis-inc/cli

The `pollis app` command: create, build, test, run and package [Pollis](https://pollis.com) Apps, in TypeScript ([`@pollis-inc/app`](https://www.npmjs.com/package/@pollis-inc/app)) or Rust (the [`pollis-app`](https://crates.io/crates/pollis-app) crate).

```sh
npx pollis app new hello-bot --lang ts   # or --lang rust
cd hello-bot
pollis app test       # build, then run the App's tests offline in the real sandbox
pollis app dev        # run it for a test group: prints a code to type in Bots → Add a bot; rebuilds on save
pollis app package    # one file to publish: the bot runtime with this App inside
```

| Command | Does |
|---|---|
| `new <name> --lang ts\|rust` | A new App: one handler, a test and a README. A Rust App asks for `pollis-app` at this CLI's major.minor. |
| `build` | Compile to `dist/app.wasm`, write `dist/pollis-app.json`, print the App hash an admin approves. |
| `test [files...]` | Build, then run the tests offline. |
| `dev` | Run for a test group as a development build: pairs once (the admin approves your developer key), then rebuilds and signs on every save. Needs `pollis-bot`. |
| `run` | Build and run this exact build for a group: pairs the first time (the admin approves its App hash), then runs. Needs `pollis-bot`. |
| `package [--target macos\|linux\|windows]` | Write `dist/<name>-<platform>`: one executable, the bot runtime with this App inside. |

`pollis app --help` lists every option. Since 0.2, `dev` and `run` pair the App with a group themselves (there is no `--installation`), and `package` is new.

Guide: [docs/bots/developer-guide.md](https://github.com/pollis-app/pollis/blob/main/docs/bots/developer-guide.md)
