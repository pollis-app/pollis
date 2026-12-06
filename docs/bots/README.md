# Pollis bots

A Pollis bot is a member of one group that is run by a program, not a person.

- It runs on a machine that one of the group's admins controls, never on Pollis's servers.
- It is a real member: it decrypts the group's messages and posts into its channels with its own keys.
- It belongs to exactly one group, for its whole life, and is managed by that group's admins.
- Members see it in the member list and on its messages with a **Bot** badge.
- No developer and no Pollis server holds its keys.

## Contents

| Page | For | What it covers |
|---|---|---|
| [Using bots](./using-bots.md) | Everyone in a group | The Bot badge, slash commands, mentioning a bot, what happens when it is offline |
| [Admin guide](./admin-guide.md) | Group admins | What a bot can read, adding a bot, adding and revoking hosts, deleting a bot, limits |
| [Approving an App](./app-approval.md) | Group admins, App developers | Approving exactly one App, narrowing what it can do, updates and new access, development installations, when a bot stops running |
| [Self-hosting](./self-hosting.md) | Whoever runs the bot's machine | Installing `pollis-bot`, pairing, running it as a service, logs, troubleshooting |
| [The Discord bridge](./discord-bridge.md) | Group admins | Forwarding a Discord server into a group: setup, who sees what, backfill, what isn't forwarded yet |
| [Alerts webhook](./alerts-webhook.md) | Developers and operators | Posting alerts into a channel with `curl`, Grafana or `pollis-bot post` |
| [Concepts for developers](./concepts-for-developers.md) | Developers | How a job runs, triggers and trigger keys, why only one host acts, grants |
| [App reference](./app-reference.md) | App developers | Handlers, host functions, the manifest, slash commands and how they are routed, limits |
| [Writing an App in TypeScript](./developer-guide.md) | Developers | Quick start, the manifest, handlers and `ctx`, testing, building, the App hash, limits |

Internals (schema, endpoints, protocol details) live in the contributor wiki: [`.codesight/wiki/bots.md`](../../.codesight/wiki/bots.md). The runtime's own reference is [`pollis-bot/README.md`](../../pollis-bot/README.md).

## Four words, four different things

These words are kept apart everywhere in Pollis: in the apps, in these docs and in the code.

| Word | What it is |
|---|---|
| **App** | Code that decides what a bot does. Written by anyone, run only inside the runtime. |
| **Installation** | One App set up in one group, with the permissions (grants) an admin chose. |
| **Bot** | The installation's user: the member everyone in the group sees. |
| **Runtime** | Pollis's `pollis-bot` program. The only thing that ever holds a bot's keys or talks to the network for it. |

A bot is not the machine it runs on, and not the code it runs. Machines (hosts) can be added and removed, and the code can change, while the bot stays the same member.

A bot is always an instance of an App: there is no bot without one. An App is one file you download from its developer and run; the first time, it prints a pairing code, and the admin who types that code sees the App and approves it in the same step ([Approving an App](./app-approval.md)). The [neat App](../../apps/neat/README.md) is a small example (it says "I just think it's neat!" when someone says "neat"), and the [alerts App](../../apps/alerts/README.md) posts the alerts it receives on its webhook into a channel. To write your own, start with [Writing a Pollis App](./developer-guide.md); [Concepts for developers](./concepts-for-developers.md) describes the job loop it plugs into.

## Quick start

1. Download the App from its developer's site and put the file anywhere on the machine that will run the bot ([Self-hosting](./self-hosting.md#get-the-app)).
2. Run it: double-click it, or `./neat` in a terminal. It needs no settings. The first time, it prints an eight-character code.
3. An admin opens the group in Pollis, then **Bots** → **Add a bot**, types the code and chooses **Continue**.
4. The page shows the App: its name, its App hash and what it can do. The admin switches off anything it should not have, names the bot, and chooses **Add bot**. That is the only approval: the bot joins the group as that App.
5. The bot starts responding. Later runs of the App just run, with no new code.

The bot's id is shown by `./neat status`.
