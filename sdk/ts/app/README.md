# @pollis-inc/app

Write a [Pollis](https://pollis.com) App in TypeScript: handlers, a typed context and the manifest. `pollis app build` ([`@pollis-inc/cli`](https://www.npmjs.com/package/@pollis-inc/cli)) compiles it to a sandboxed component that a bot runs for a group.

```ts
import { app } from "@pollis-inc/app";

export default app({
  manifest: {
    read: { channels: ["*"] },
    actions: ["reply"],
    commands: [{ name: "hello", description: "Say hello", arg_hint: "[name]" }],
  },
  async onCommand(cmd, ctx) {
    await ctx.reply(cmd.message, `Hello, ${cmd.args.trim() || cmd.message.author.displayName}!`);
  },
});
```

Start with `npx pollis app new hello-bot --lang ts`.

## What `ctx` can do

Each call needs the manifest field shown, and the admin's approval of it; otherwise it rejects with a `RefusedError` that names the field.

| Call | Needs |
|---|---|
| `ctx.reply(message, text)` | `actions: ["reply"]` |
| `ctx.post(channel, text)` | `"post"` |
| `ctx.react(message, emoji)` | `"react"` |
| `ctx.editOwn(message, text)` · `ctx.deleteOwn(message)` | `"edit_own"` · `"delete_own"` |
| `ctx.forward(channel, text, origin, files?)` | `"post"` |
| `ctx.editForwarded(channel, sourceMessageId, text, keep?)` · `ctx.deleteForwarded(channel, sourceMessageId)` | `"edit_own"` · `"delete_own"` |
| `ctx.fetchFile(url, { name, mimeType? })` · `ctx.stageFile(name, mimeType, bytes)` | `"post"` (and the host in `egress`) |
| `ctx.messages({ channel?, since?, until?, limit? })` | `read.channels` |
| `ctx.state.get/getText/getJSON/set/setJSON/delete(key)` | `state.quota` above 0 |
| `ctx.fetch(url, init)` | the host in `egress` |
| `ctx.log.*`, `ctx.now()` | nothing |

**Forwarding** (new in 0.2). An App that brings in messages from another platform (Discord today) posts them with `ctx.forward`, naming who wrote each one there as an `Origin`; members see that author, marked with the platform and "via" the bot. `ctx.editForwarded` and `ctx.deleteForwarded` find a forwarded message by its id on that platform (`origin.messageId`), so the App never has to remember Pollis ids. A forward can carry its files: `ctx.fetchFile` downloads one from a host in `egress` into the runtime (never your App's memory), and `ctx.forward(channel, text, origin, files)` attaches them, uploaded as a member's files are, within a member's limits (`MAX_FILE_BYTES`, 104 MiB; 416 MiB a message). A refused file (too large, failed download) is yours to keep as a line of text.

```ts
await ctx.forward(channelId, text, {
  source: "discord",
  authorId: "80351110224678912",
  authorName: "Nelly",
  authorUsername: "nelly",
  authorIsBot: false,
  messageId: "1185993817327120384",
  sentAt: Date.now(),
  editedAt: null,
  replyTo: null,
});
```

## Testing

`@pollis-inc/app/testing` runs the built App offline in the same sandbox the bot runtime uses:

```ts
import { testApp } from "@pollis-inc/app/testing";

const app = await testApp();
const result = await app.command("hello", "Sam");
// result.replies, result.posts, result.forwards, result.actions, ...
```

## Docs

- [Writing a Pollis App](https://github.com/pollis-app/pollis/blob/main/docs/bots/developer-guide.md): the walkthrough.
- [App reference](https://github.com/pollis-app/pollis/blob/main/docs/bots/app-reference.md): every host function, manifest field and refusal.
