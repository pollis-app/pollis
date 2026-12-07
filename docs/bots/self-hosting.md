# Bots: self-hosting

For whoever runs the machine a bot lives on. A bot is an **App** you run: one file, downloaded from the App's developer, that pairs with a group the first time it runs and then keeps running.

The full command reference is `<app> --help` (or `pollis-bot --help`) and [`pollis-bot/README.md`](../../pollis-bot/README.md).

## Contents

- [What you need](#what-you-need)
- [Get the App](#get-the-app)
- [First run: pair](#first-run-pair)
- [Run](#run)
- [Run as a service](#run-as-a-service)
- [How the keys are kept](#how-the-keys-are-kept)
- [Several bots on one machine](#several-bots-on-one-machine)
- [Add this machine as another host](#add-this-machine-as-another-host)
- [Updates](#updates)
- [The plain runtime](#the-plain-runtime)
- [Files](#files)
- [Logs and status](#logs-and-status)
- [Every failure and its fix](#every-failure-and-its-fix)
- [Troubleshooting](#troubleshooting)

## What you need

- A machine that stays on: a home server, a VM, a Raspberry Pi-class Linux box, a Mac. Linux and macOS packages are made by `pollis app package`.
- Outbound internet access to Pollis. The App opens no port of its own, except the optional webhook. A bot always connects to Pollis directly, never through the relay overlay that Pollis's apps can use. You are responsible for the security and network privacy of the machine; Pollis makes no guarantees about bot deployments.
- A group admin who can type the pairing code into Pollis ([Admin guide](./admin-guide.md#add-a-bot)).

A bot reads every message in its group. Use a machine you would trust with that.

**An App is a program from someone other than Pollis.** It runs with the permissions of the account that starts it, so it can do anything that account can. Pollis doesn't review or vet Apps and isn't responsible for what one does to your computer. The sandbox inside the runtime protects the group from the App's code; it doesn't protect your computer from the file you downloaded. Only run Apps from people you trust, and consider a separate account or machine for bots.

## Get the App

Download the App for your system from its developer's site. It is one file; put it anywhere (for example `~/bots/my-bot`). It is the Pollis bot runtime with the App inside, and it talks to Pollis cloud with no settings.

- **macOS.** Developers publish a `.zip` (it keeps the file executable); open it to get the App. A signed and notarized App opens like any download. One that is not signed is blocked on double-click ("cannot be opened because Apple cannot check it for malicious software"): open **System Settings → Privacy & Security** and choose **Open Anyway**, but only for a developer you trust.
- **Linux.** Make it executable: `chmod +x my-bot`.

Check the App hash the developer published against the one the App prints when it starts, or the one the **Add a bot** page shows.

## First run: pair

1. Double-click the App, or run it in a terminal:

   ```bash
   ./my-bot
   ```

2. The first time, it prints:

   ```text
   pollis-bot [pairing] my-bot 0.1.0 is not in a group yet; pairing it (App hash f16504bc…)

       Pairing code:  7KQ2M9XD

   A group admin types this code in Pollis: open the group, then Bots → Add a bot. It expires at 14:32 UTC.
   ```

3. Give the code to a group admin. They type it on the **Add a bot** page, check the App (its name, its hash and what it can do), and add the bot. That is the only approval: the bot joins the group as that App, and the App starts running.

The code expires ten minutes after it is printed. If it expires, run the App again for a new one. `--name "monitoring box"` names this machine (the host) on the bot's page.

Run the App as the same user, on the same machine, that will keep running it. The bot's keys are stored for that user (see [How the keys are kept](#how-the-keys-are-kept)).

## Run

Later runs just run, with no new code:

```bash
./my-bot               # pair the first time, then run until stopped
./my-bot --webhook     # also listen for webhook calls on 127.0.0.1:8787
./my-bot --once        # catch up, handle what is pending, exit
./my-bot status        # what it is doing
```

The App catches up on anything it missed, then waits for events. A host does not have to stay up: `--once` catches up, handles everything pending (including approving another host) and exits, so a machine that sleeps can run it on a schedule or at wake. Its store is unlocked only while a job runs. It stops on Ctrl-C (and on `SIGTERM` on Linux and macOS). Nothing is lost while it is stopped: the next start catches up.

To keep the webhook on without the flag, add it to `config.json` in the App's data directory (see [Files](#files)):

```json
{ "webhook": { "bind": "127.0.0.1:8787" } }
```

The first time the webhook is on, the App prints the webhook secret **once**. Store it where your alert sender can use it. [Webhooks](./alerts-webhook.md) explains the rest.

Before every job the App checks that an admin's approval names its exact App hash. If you replace the file with another version, it waits until an admin approves that one ([Updates](#updates)).

## Run as a service

Run the App under your service manager so it starts on boot and restarts if it stops. Run it as the user who paired it, with the same data directory. Pair once in a terminal first, then hand it to the service: the service never needs a code.

### Linux (systemd)

On a server, a system unit running as a dedicated user. Pair as that user first, with the same data directory, so the keys are stored where the service looks for them.

`/etc/systemd/system/my-bot.service`:

```ini
[Unit]
Description=my-bot, a Pollis bot
Wants=network-online.target
After=network-online.target

[Service]
User=pollis-bot
Environment=HOME=/var/lib/pollis-bot
ExecStart=/usr/local/bin/my-bot --data-dir /var/lib/pollis-bot/my-bot
Restart=on-failure
RestartSec=10

[Install]
WantedBy=multi-user.target
```

```bash
sudo useradd --system --home-dir /var/lib/pollis-bot --create-home pollis-bot
sudo install -m 755 my-bot /usr/local/bin/
# Pair as the service user (an admin types the code it prints), then stop it with Ctrl-C:
sudo -u pollis-bot -H my-bot --data-dir /var/lib/pollis-bot/my-bot --name "$(hostname)"
sudo systemctl daemon-reload
sudo systemctl enable --now my-bot
journalctl -u my-bot -f       # the log
```

On a desktop Linux machine where you paired from your own session, use a user unit instead (`~/.config/systemd/user/my-bot.service`, the same `[Service]` section without `User=`, `HOME=` and `--data-dir`, `WantedBy=default.target`), then `systemctl --user enable --now my-bot`. It uses the same keychain your session does.

### macOS (launchd)

A LaunchAgent for the user who paired the App. It starts when that user logs in, because the macOS keychain it uses is unlocked at login.

`~/Library/LaunchAgents/com.example.my-bot.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.example.my-bot</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Users/you/bots/my-bot</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>StandardErrorPath</key><string>/tmp/my-bot.log</string>
</dict>
</plist>
```

```bash
launchctl load ~/Library/LaunchAgents/com.example.my-bot.plist
tail -f /tmp/my-bot.log
```

## How the keys are kept

A bot starts with nobody present, so it has no PIN. Each bot's keys and the key to its encrypted local store sit in the machine's keystore: the OS keychain where there is one, otherwise an encrypted file bound to this machine. They are never stored in plain text.

This protects against someone who copies the disk or a backup to another machine: the copy does not open there. It does not protect against someone who can run programs as the same user on this machine, or who has a full image of it. Keep the machine, and the account the bot runs as, as private as the conversations the bot can read. The security whitepaper covers the details (§3.5, "Bot hosts").

## Several bots on one machine

Each App keeps its bots in its own data directory, named after the App, so several downloaded Apps on one machine never share anything: run each one. Each bot is a separate **installation** with its own keys, its own keystore entry and its own encrypted store.

The runtime refuses to host more than `max_installations` (default **8**) per data directory, so one machine is not overloaded by accident. Raise it in that App's `config.json`, or for one run with `--max-installations N`:

```json
{ "max_installations": 12 }
```

## Add this machine as another host

To make this machine a second host of an existing bot:

1. Get the command from the bot's page in Pollis (**Add a host**). For an App called `my-bot` it is:

   ```bash
   ./my-bot add-host --bot <bot id> --name "backup box"
   ```

2. Run it here, with the same App. It prints a pairing code; the admin types it on the **Add a host** page.
3. One of the bot's running hosts checks the admin's approval and hands this machine the bot's keys. At least one existing host must be running.
4. Run the App here as usual (`./my-bot`).

A machine can be one host of a given bot only once; `add-host` for a bot it already runs is refused.

## Updates

A new version of the App is a new file from its developer, with a new App hash.

1. Stop the App (Ctrl-C, `sudo systemctl stop my-bot`, `launchctl unload …`).
2. Replace the file with the new one, at the same path.
3. Start it again.

It keeps its bot, keys and settings (they are in its data directory, which is named after the App). It does not run the new version until a group admin approves it on the bot's page; if it asks for nothing new, that is one tap ([Approving an App](./app-approval.md#updates)). The first job after that catches up on everything sent meanwhile.

## The plain runtime

`pollis-bot` without an App inside is the same runtime. It pairs and runs an App from a directory (with `pollis-app.json` and one `.wasm`) or an `https://` address, so every command that creates or adds a host names one:

```bash
pollis-bot start --artifact /opt/apps/triage           # pair the first time, then run
pollis-bot pair --artifact /opt/apps/triage            # only pair
pollis-bot add-host --bot <bot id> --artifact /opt/apps/triage
pollis-bot run                                          # run every installation in the data dir
pollis-bot app install --installation <id> --artifact /opt/apps/triage-v2   # switch an installation to another build
```

Build it with `cargo build --release -p pollis-bot`. A runtime built from source has no Pollis server compiled in: set `POLLIS_DELIVERY_URL=https://api.pollis.com`, `R2_S3_ENDPOINT=` and `R2_PUBLIC_URL=` (the same variables the `pollis` terminal client reads). Released runtimes and the Apps packaged from them need none of this.

## Files

A packaged App's data directory is `--data-dir`, else `POLLIS_BOT_DATA_DIR`, else `apps/<App name>` under the platform directory below (`apps/<App name>.dev` for a development build from `pollis app dev`). The plain runtime's `run`, `pair` and `add-host` use the platform directory itself; `start` uses the App's.

| System | Platform data directory |
|---|---|
| Linux | `$XDG_DATA_HOME/pollis-bot`, or `~/.local/share/pollis-bot` |
| macOS | `~/Library/Application Support/com.pollis.bot` |
| Windows | `%APPDATA%\pollis-bot` |

Inside it:

| Path | What |
|---|---|
| `config.json` | Optional settings: `max_installations`, and `webhook` with `bind`, `per_minute`, `burst`. Unknown fields are refused. |
| `installations/<id>/installation.json` | One installation: its bot, group, this host's device id and where its App is. |
| `stores/<device id>/` | That installation's encrypted local store, including how far its job loop has read each channel. |
| `status.json` | Written while running whenever an installation's state changes; read by `status`. |
| `app-cache/` | Compiled App code, safe to delete. |
| `keystore.pks` | Only where the machine has no OS keychain: the keystore itself, encrypted and bound to this machine. |

The bot's keys are not in the other files; they are in the keystore (the OS keychain, or `keystore.pks`). To remove a bot from this machine, run `./my-bot forget --installation <id>`: it deletes the record, the store and the keys together. You rarely need to: when an admin deletes the bot or revokes this host, the App stops that bot by itself, and running the App again removes it and pairs a new one ([below](#when-an-admin-deletes-the-bot)). See also [`pollis-bot/README.md`](../../pollis-bot/README.md#files).

## Logs and status

The App logs to standard error, one line per event:

```text
2026-11-18T09:14:02Z pollis-bot [installation 01JD…] opening (bot 01JD… in group 01HZ…)
2026-11-18T09:14:03Z pollis-bot [webhook] listening on 127.0.0.1:8787
2026-11-18T09:15:40Z pollis-bot [installation 01JD…] webhook hook:01JD…: posted 1
```

Every failure line reads `FAILED: <what happened>. Fix: <one thing to do>`.

`./my-bot status` shows the data directory, how many installations there are, whether the runtime is running, and each installation's state:

| State | Meaning |
|---|---|
| `starting` | The runtime has opened the installation. |
| `catching up` | It is reading what arrived since its last job. |
| `connected` | Caught up and waiting for the next message or alert. |
| `job failed` | The last job stopped. `status` shows the error and the fix; the next message, alert or restart tries again. |
| `removed` | An admin deleted the bot or revoked this host. It does not run here again. |

During pairing the log shows `filing a pairing request`, then `waiting for approval`, then `approved; joining the bot's group`.

### When an admin deletes the bot

When an admin deletes the bot, or revokes this host on the bot's page, Pollis stops accepting this machine for it. At its next wake-up the App logs one line, `FAILED: this bot was removed: a group admin deleted it or revoked this host …`, stops that bot and, with nothing left to run, exits with status 0, so a service manager that restarts on failure leaves it stopped. Later runs do not try that bot again.

To run it as a bot again, run the App again with no command: it removes the old bot from this machine and prints a new pairing code for an admin to type. With the plain runtime, run `pollis-bot forget --installation <id>`, then pair again.

## Every failure and its fix

| The message says | Do this |
|---|---|
| `the code expired before an admin typed it` | Run the App (or `add-host`) again and have the admin type the new code within ten minutes. |
| `this host already runs bot <id>` | Run `add-host` on a different machine. |
| `this runtime is configured for at most N installations` | Raise `max_installations` in `config.json`, or run the extra bot on another machine. |
| `no installations on this host` | Run the App with no command (or `pollis-bot start --artifact …`) and have an admin type the code. |
| `a bot always runs an App, and this names none` | The plain runtime needs `--artifact <directory or https:// URL>`; a packaged App needs nothing. |
| `not running the App: …` | An admin approves this App (or this version of it) on the bot's page in Pollis. |
| `this bot was removed: a group admin deleted it or revoked this host` | Nothing, if that was meant. To add it again, run the App again with no command: it prints a new pairing code. |
| `opening installation <id>` | The rest of the line says why it could not open. If its keys are missing (`no bot installation for this account on this machine`), see the next line. |
| `unattended_refused: no bot installation for this account on this machine` | The keystore entry is missing: the App is running as a different user than paired it, or the keystore was cleared. Run as the user who paired, or pair again. |
| `installation.json is missing: remove the directory if its pairing never finished` | A pairing was interrupted. Remove that directory. |
| `config.json is not valid config` / `max_installations must be at least 1` | Fix `config.json`; `pollis-bot --help` lists its fields. |
| `binding the webhook listener to <addr>` | Another program uses that address. Pick a free one in `webhook.bind` or `run --webhook ADDR`. |
| `job failed while catching up` | Check the machine reaches the Delivery Service. The next message or a restart retries. |
| `job failed while reading the group's channels` | Check the connection, and that the bot is still in its group. |
| `job failed while claiming the trigger` | Check the connection, and that this host was not revoked (`pollis-bot status`). The alert is retried. |
| `job failed while posting` | Check the connection. The message is kept and retried under the same id, so it is never posted twice. |
| `job failed while saving progress` | Check the data directory is writable and the disk has space. |
| `` `post` to `<channel>` refused: not a text channel of this bot's group `` | Send to a text channel of the bot's group, by name or id. |
| `webhook call with a wrong secret or signature` | Give the sender this installation's current secret (`rotate-secret --installation <id>` makes a new one). |
| `writing status.json` | Check the data directory is writable. Only `status` is affected. |

## Troubleshooting

**The admin says the code doesn't match.** They should read it again from this machine's screen. Codes ignore case and spaces. If it still fails, run the App again for a fresh code. If the page says the bot program is too old to say which App it runs, the machine runs an old `pollis-bot`: get the App again from its developer.

**`add-host` keeps waiting after the admin typed the code.** One of the bot's existing hosts has to hand over the keys. Make sure at least one is running and can reach Pollis.

**The service starts and prints a new code.** It is using a different data directory or user than the run that paired. Use the same `--data-dir` and the same user for both.

**Alerts are refused with 401.** The secret is wrong, or was rotated: `rotate-secret` takes effect after the App restarts.

**I lost the webhook secret.** Run `./my-bot rotate-secret --installation <id>`, restart the App, and give the new secret to your sender.

**I want to move a bot to a new machine.** Add the new machine as a host ([above](#add-this-machine-as-another-host)), check it runs, then revoke the old one on the bot's page. Copying the data directory to another machine does not work, by design.
