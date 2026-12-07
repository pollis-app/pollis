# pollis-bot

The Pollis bot runtime. It runs on a machine you control, hosts one or more bots, and runs each bot's App. Design and internals: `.codesight/wiki/bots.md` ("Runtime").

A bot can read every message in its group, because it is a member. Run it only on a machine you trust with that.

## A bot is an App

Every bot is an instance of one App, and there is no bot without one. Most people never see `pollis-bot` by that name: an App's developer packages it with the App (`pollis app package`) into one file per platform, and that file is what people download and run. A packaged App runs `start` when given no command, keeps its bots in its own data directory, and talks to Pollis cloud with no settings.

```bash
./my-bot                 # the first time: print a pairing code, wait for the admin, then run
./my-bot                 # later: just run
./my-bot --webhook       # also serve the App's webhook on 127.0.0.1:8787
./my-bot status
./my-bot add-host --bot <bot id>   # run the same bot on another machine too
```

A group admin types the code in Pollis (open the group, then **Bots** → **Add a bot**), sees the App (its name, App hash and what it asks for) and adds the bot. That is the only approval: pairing and approving the App are one step.

## Install the runtime itself

Released runtimes (`pollis-bot-linux`, `pollis-bot-macos`) are published beside the `pollis` CLI and have Pollis cloud compiled in. From source:

```bash
cargo build --release -p pollis-bot
install -m 755 target/release/pollis-bot ~/.local/bin/
```

A runtime built from source talks to the Delivery Service set in the environment (`POLLIS_DELIVERY_URL`, as for the `pollis` CLI; `R2_S3_ENDPOINT` and `R2_PUBLIC_URL` must be set, and can be empty) unless they were set when it was built. It needs no PIN: each bot's keys sit in the OS keychain, or where there is none, an encrypted file bound to the machine.

## Pair a new bot

The plain runtime names the App with `--artifact`: a directory with `pollis-app.json` and one `.wasm`, or an `https://` URL.

```bash
pollis-bot start --artifact ./dist          # pair the first time, then run (data dir: the App's own)
pollis-bot pair --artifact ./dist --name "monitoring box"   # only pair
```

It prints an eight-character code and waits. The pairing request carries the App's hash and manifest; the admin who types the code sees them on **Add a bot** and approves the App by adding the bot. When the admin confirms, the bot joins the group. A development build (signed with `app sign`) is approved by its developer key instead.

## Add another host to a bot

On the new machine, with the same App:

```bash
./my-bot add-host --bot <bot user id> --name "backup box"
pollis-bot add-host --bot <bot user id> --artifact ./dist      # the plain runtime
```

An admin opens the group, then **Bots** → the bot → **Add a host**, and types the printed code. One of the bot's running hosts checks the approval and hands over the bot's key. Both hosts then see every message, and for each trigger exactly one of them acts.

## Run

```bash
pollis-bot run                 # every installation in the data dir, until stopped
pollis-bot run --webhook       # also the webhook on 127.0.0.1:8787
pollis-bot run --once          # catch up, handle what is pending, exit (scheduled or woken hosts)
pollis-bot status              # installations and what each is doing
pollis-bot forget --installation <id>   # remove a revoked host's or deleted bot's installation
```

Run it (or the packaged App) under your service manager (systemd, launchd) so it starts on boot. It needs no network listener of its own except the optional webhook; everything else is outbound to the Delivery Service.

## Package an App

```bash
pollis-bot package --artifact ./dist --out ./my-bot                          # this runtime + the App
pollis-bot package --artifact ./dist --out ./my-bot-linux --runtime ./pollis-bot-linux   # another platform's runtime
```

`pollis app package` does this for you. The App goes inside the runtime's file (on macOS inside `__LINKEDIT`, before the code signature, so the file stays signable; it is re-signed ad hoc). Sign the macOS file with your Developer ID before publishing it ([developer guide → Publishing it](../docs/bots/developer-guide.md#publishing-it)). A macOS runtime has to be packaged on a Mac.

## Webhook

An App with the `webhook` trigger receives calls on the runtime's webhook; the body is the App's to read. The example below is for an App that takes `{"channel", "text"}` and posts the text, as the example source in [`apps/alerts`](../apps/alerts/README.md) does. Turn the webhook on in `<data dir>/config.json` (or with `--webhook`):

```json
{ "webhook": { "bind": "127.0.0.1:8787" } }
```

On the first start with the webhook on, the runtime prints each installation's secret **once**. `rotate-secret --installation <id>` issues a new one.

```bash
curl -X POST http://127.0.0.1:8787/hooks/<installation id> \
  -H "Authorization: Bearer <secret>" \
  -H "Content-Type: application/json" \
  -d '{"channel": "alerts", "text": "disk 91% on db-1"}'

pollis-bot post --installation <id> --channel alerts "deploy finished"
```

- `channel` is the id or name of a channel the admin granted; anything else is refused (500, with the reason in `error`). So is a body that is not this JSON.
- Senders that sign can send `X-Pollis-Signature: sha256=<hex HMAC-SHA256(secret, body)>` instead of the bearer header.
- A sender that posts to several hosts of one bot should send the same `X-Pollis-Delivery: <id>` to each; exactly one posts.
- Rate limit, per installation: a burst of 10, then 30 a minute (`webhook.burst`, `webhook.per_minute`). Over it: 429 with `Retry-After`.
- To take alerts from another machine on your network (Grafana on the LAN), set `bind` to that interface. Callers still need the secret.

## Apps

```bash
pollis-bot app install --installation <id> --artifact <dir or https URL>   # switch an installation to another build; prints the App hash
pollis-bot app dev-key                                                     # development builds: your signing key
pollis-bot app sign --artifact <dir>                                       # sign a build with it
```

An App runs only under a group admin's approval of its exact App hash (or, for a development installation, your key), given when the bot is added and on the bot's page for every update, and the runtime re-checks that approval and the artifact before every job. See [`docs/bots/app-approval.md`](../docs/bots/app-approval.md).

## Limits

- Installations per data directory: `max_installations` in `config.json`, default **8**. The runtime refuses to start more, and `pair`/`add-host` refuse to add more.
- Bots per group: 25, enforced by the Delivery Service.

## Files

`<data dir>` is `--data-dir`, else `POLLIS_BOT_DATA_DIR`, else the platform directory: `~/.local/share/pollis-bot` (Linux), `~/Library/Application Support/com.pollis.bot` (macOS), `%APPDATA%\pollis-bot` (Windows). A packaged App, and `start`, use `apps/<App name>` inside it (`apps/<App name>.dev` for a development build), so several Apps on one machine never share installations.

| Path | What |
|---|---|
| `config.json` | `max_installations`, `webhook {bind, per_minute, burst}` |
| `installations/<id>/` | one installation's record, including where its App is |
| `stores/<device id>/` | that installation's encrypted store, including how far it has read each channel |
| `status.json` | written by `run` on every state change, read by `status` |
| `app-cache/` | compiled App code; safe to delete |
| `developer-key` | your developer signing key (`app dev-key`); keep it secret |
| `keystore.pks` | where the machine has no OS keychain: the bots' keys, encrypted and bound to this machine |

## If something fails

Every failure in the log ends with `Fix:` and one thing to do. The common ones:

| Log says | Do |
|---|---|
| `the code expired before an admin typed it` | Run the App (or `pair` / `add-host`) again and type the new code before it expires |
| `a bot always runs an App, and this names none` | Add `--artifact <dir or https:// URL>`, or run a packaged App |
| `no installations on this host` | Run the App, or `pollis-bot start --artifact …` |
| `configured for at most N installations` | Raise `max_installations`, or run the extra bot on another host |
| `this bot was removed: …` | An admin deleted the bot or revoked this host (Pollis no longer accepts its key; a 401 while the server's clock agrees with this one). It stops that installation, remembers it, and exits 0 once none is left. Run the packaged App again to pair a new bot (it forgets the removed one first), or `forget --installation <id>` and pair again |
| `opening installation …` | The rest of the line says why it could not open |
| `not running the App: …` | An admin approves this App (or this version) on the bot's page |
| `job failed while catching up` | Check the machine reaches the Delivery Service; the next message or restart retries |
| `webhook call with a wrong secret or signature` | Give the sender the current secret (`rotate-secret` if lost) |
