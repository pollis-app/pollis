# neat

A small, complete [Pollis](https://pollis.com) App, written with the TypeScript SDK the way any developer would (`npx pollis app new neat --lang ts`). When someone says "neat" in a channel the App can read, the bot posts "I just think it's neat!" in that same channel.

Its manifest asks for the least it needs: it reads new messages in the channels the admin picks (`read.channels: ["*"]`), it may only `post`, and it has no `egress`, so it cannot send anything outside the group. "neat" counts as a whole word in any case ("Neat!", "that's neat"), not inside another word ("neatly"). The bot's own messages never reach the App, so its reply cannot set it off again.

```sh
pnpm install --ignore-workspace   # inside this repo; a standalone App project needs no flag
pnpm test                    # build, then run src/app.test.ts against the built App, offline
pnpm build                   # dist/app.wasm and dist/pollis-app.json, and the App hash
pnpm pollis app dev          # run it for a test group: pairs once, rebuilds on save
pnpm package                 # dist/neat-<platform>: one file to publish (and a .zip on macOS)
```

In this repository it uses the SDK from `sdk/ts` (`link:` dependencies), and needs `pollis-app-dev` on your `PATH` or in `POLLIS_APP_DEV_BIN` ([developer guide](../../docs/bots/developer-guide.md#quick-start-zero-to-a-tested-app)).

## Run it

Run the packaged file anywhere: double-click it, or `./neat-macos` (`./neat-linux` after `chmod +x`). The first time it prints a pairing code; a group admin types it in Pollis under **Bots** → **Add a bot**, checks the App and adds the bot. Say "neat" in a channel it can read and it answers. Later runs just run, with no new code. See [Self-hosting](../../docs/bots/self-hosting.md) to keep it running as a service.
