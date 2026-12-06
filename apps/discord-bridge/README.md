# discord-bridge

The first-party [Pollis](https://pollis.com) App that forwards a Discord server into a group. A group admin runs it like any App and adds its bot under **Bots** → **Add a bot**. The Discord side is set up from the group's settings: **Bring in a Discord server** ([user guide](../../docs/bots/discord-bridge.md)).

How it works:

- The App talks to one service only: the Pollis-run Discord relay (`egress`: `discord-relay.pollis.com`, and `discord-relay-dev.pollis.com` for the dev environment). The relay holds the Discord bot token, reads Discord for the App, and never sees anything from the group.
- **Linking.** The setup page sends `/discord @bot link <challenge>`, where the challenge is the SHA-256 of a verifier that never leaves the admin's device. The App registers with the relay the first time (its relay secret stays in its sealed state), asks for a link bound to that challenge, and replies with Discord's **Add to server** URL. After Discord's step, the admin's device configures the link with the verifier.
- **Forwarding.** Once a minute (`schedules: pull`, every 60 s) it asks the relay for Discord messages after its cursor, one cursor per Discord channel, and posts each one with `ctx.forward`. That carries the Discord author, so members see it as an **unclaimed** Discord author (Discord badge, "via" the bot). Backfill and live forwarding are the same walk: a backfill simply starts the cursor further back.
- Edits and deletes on Discord arrive as events and become `ctx.editForwarded` / `ctx.deleteForwarded` on the bot's own forwarded messages.
- At most 24 messages and 30 actions per run: about 34,000 messages a day, so a large backfill takes a while. Live messages wait behind it.
- **What is not forwarded:** attachments become a line with the file name and size (Discord's links expire, and Apps cannot upload files yet). Reactions and replies never go back to Discord.
- Backfilled messages are ordinary group messages posted by the bot. Like any Pollis message, people who join the group later don't see them unless someone copies history to them.

Commands: `/discord status` (what is forwarded), `/discord unlink` (stop; the bot leaves the Discord server).

```sh
pnpm install --ignore-workspace   # inside this repo
pnpm test                          # build, then src/*.test.ts: the rules in Node and the built App in the sandbox, offline
pnpm build                         # dist/app.wasm, dist/pollis-app.json and the App hash
pnpm package                       # dist/discord-bridge-<platform>: one file to publish
```

Rules live in `src/bridge.ts` (pure, `src/bridge.test.ts`); `src/app.ts` wires them to the SDK and the relay (`src/app.test.ts`, with the relay answered from fixtures).
