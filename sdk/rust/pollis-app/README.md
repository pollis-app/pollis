# pollis-app

Write a [Pollis](https://pollis.com) App in Rust.

```rust
use pollis_app::{Action, Command, CommandSpec, Context, Manifest};

fn on_command(cmd: Command, ctx: &Context) -> pollis_app::Result {
    ctx.reply(&cmd.message, format!("Hello, {}!", cmd.message.author.display_name))
}

pollis_app::app! {
    manifest: Manifest::new()
        .channels(["*"])
        .actions([Action::Reply])
        .command(CommandSpec::new("hello", "Say hello")),
    on_command: on_command,
}
```

Start with `npx pollis app new hello-bot --lang rust`.

## What `ctx` can do

Each call needs the manifest action shown, and the admin's approval of it; otherwise it returns an error that names the field.

| Call | Needs |
|---|---|
| `ctx.reply(&message, text)` | `Action::Reply` |
| `ctx.post(channel, text)` | `Action::Post` |
| `ctx.react(&message, emoji)` | `Action::React` |
| `ctx.edit_own(&message, text)` · `ctx.delete_own(&message)` | `Action::EditOwn` · `Action::DeleteOwn` |
| `ctx.forward(channel, text, &origin)` | `Action::Post` |
| `ctx.edit_forwarded(channel, source_message_id, text)` · `ctx.delete_forwarded(channel, source_message_id)` | `Action::EditOwn` · `Action::DeleteOwn` |
| `ctx.fetch_file(url, name, mime_type, headers)` · `ctx.stage_file(name, mime_type, &bytes)` · `ctx.forward_with_files(channel, text, &origin, &files)` | `Action::Post` (and the host in `.egress([..])`) |
| `ctx.edit_forwarded_keeping(channel, source_message_id, text, &keep)` | `Action::EditOwn` |
| `ctx.messages(MessageQuery { .. })` | `.channels([..])` |
| `ctx.state.get/get_text/get_json/set/set_json/delete(key)` | `.state_quota(bytes)` above 0 |
| `ctx.fetch(url, FetchInit::new()..)` | the host in `.egress([..])` |
| `ctx.log`, `ctx.now()` | nothing |

**Forwarding** (new in 0.2). An App that brings in messages from another platform (Discord today) posts them with `ctx.forward`, naming who wrote each one there as a `pollis_app::Origin`; members see that author, marked with the platform and "via" the bot. `ctx.edit_forwarded` and `ctx.delete_forwarded` find a forwarded message by its id on that platform (`Origin::message_id`). A forward can carry its files: `ctx.fetch_file` downloads one from a host in `egress` into the runtime, and `ctx.forward_with_files` attaches them, uploaded as a member's files are, within a member's limits (`pollis_app::MAX_FILE_BYTES`). In tests, `JobResult::forwards` lists what was forwarded, with its files.

The full list, with every refusal, is the
[App reference](https://github.com/pollis-app/pollis/blob/main/docs/bots/app-reference.md). The walkthrough is the
[developer guide](https://github.com/pollis-app/pollis/blob/main/docs/bots/developer-guide.md).
