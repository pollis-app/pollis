# Bots: admin guide

For group admins. No technical background needed: whoever runs the bot's machine downloads the bot's App and runs it (see [Self-hosting](./self-hosting.md)).

Everything here works the same in the desktop app and the mobile app. Only the way to the **Bots** page differs:

- **Desktop:** open the group, then choose **Bots**.
- **Mobile:** open the group's settings, then **Bots**.

Only the group's admins see the **Bots** page.

## Contents

- [What a bot is](#what-a-bot-is)
- [What a bot can read](#what-a-bot-can-read)
- [Add a bot](#add-a-bot)
- [Add a host](#add-a-host)
- [Revoke a host](#revoke-a-host)
- [Delete a bot](#delete-a-bot)
- [If every host is lost](#if-every-host-is-lost)
- [Limits](#limits)
- [The Bot badge](#the-bot-badge)
- [Approving an App](./app-approval.md) (its own page)

## What a bot is

A bot is a member of your group that is run by a program instead of a person. It has its own name and its own keys, like any member.

- It belongs to **one group only**, for its whole life.
- Any admin of the group can add it, change its hosts and delete it.
- It runs on a machine an admin controls, called a **host**: a host is a computer running this bot. A bot can have several hosts, so it keeps running when one machine goes down. The bot's page lists each host by the name it was given when it paired (`--name`; "Unnamed host" without one), its operating system and when it was last seen.
- It is not in user search. Nobody can send it a direct message, and it cannot send one.
- It can never be an admin or the owner of the group, and it cannot join other groups.

## What a bot can read

A bot is a full member of its group, so:

- It can read **every message sent in the group's public channels after it joined**, the same as a person who joined at that moment. It can't be added to a secret channel.
- It cannot read messages sent in Pollis before it joined, your direct messages, or other groups. If the group brought in history from Discord, it can read that history in public channels.
- Whoever controls a host machine can read what the bot reads. Run a bot only on a machine you trust with that.

Every App is third-party: Pollis doesn't review or vet Apps, and isn't responsible for what one does to your group or to the computer it runs on. Only add Apps from people you trust. See [what Pollis does and doesn't guarantee](./README.md#what-pollis-does-and-doesnt-guarantee).

**Bot deployments are the operator's responsibility.** A bot always connects directly to Pollis; it never goes through the relay overlay that Pollis's apps can use, and there is no option for that. Whoever runs the bot is responsible for the security and network privacy of the machine it runs on, and Pollis makes no guarantees about bot deployments.

A bot is always an instance of an **App**, approved by the admin who added it. An App with the `webhook` trigger, for example, can post the alerts it receives on its webhook ([Webhooks](./alerts-webhook.md)). An App can read and do only what its approval allows, and runs only the exact version that was approved: see [Approving an App](./app-approval.md).

## Add a bot

You need someone at the machine that will run the bot. That can be you.

1. On the machine, download the bot's **App** from its developer and run it: double-click it, or run it in a terminal ([Self-hosting](./self-hosting.md#first-run-pair)). The first time, it prints an eight-character **pairing code** and the time it expires (ten minutes later).
2. On the **Bots** page, choose **Add a bot**. Type the code and choose **Continue**. Type it yourself; it is never filled in for you, because typing it is how you confirm you are adding the machine in front of you.
3. The page shows the App the machine runs: its name, version and description, its **App hash** (compare it with the one the developer published), and what it can do in plain language. Switch off any channel, history or internet address it should not have. You can only take things away.
4. Check the **bot name** (members see it on the bot's messages; it starts as the App's name) and choose **Add bot**.

Adding the bot approves its App: there is no second step. The bot joins the group and starts running the App on the machine. If you are not sure about the App, choose **Use another code** or leave the page; nothing is created until you choose **Add bot**.

If the page says the code doesn't match, read it again from the machine and retype it. If it says the code has expired, run the App again for a new one. If it says the bot program is too old to say which App it runs, the machine runs an old version: get the App again from its developer.

## Add a host

A second host keeps the bot running when one machine is down. Each host holds the bot's keys.

1. Open the bot from the **Bots** page and choose **Add a host**. The page shows the command for the new machine: the bot's App, with the bot's id filled in.
2. On the new machine, get the same App and run that command:

   ```bash
   ./my-bot add-host --bot <bot id>
   ```

   It prints a pairing code.
3. Type the code on the **Add a host** page and choose **Add host**.

One of the bot's running hosts checks your approval and hands the new machine the bot's keys. At least one existing host must be running for this to finish. Then run the App on the new host as usual.

When a bot has several hosts, all of them see every message, and for each alert exactly one of them posts.

## Revoke a host

Revoke a host when the machine is retired, lost or no longer trusted.

1. Open the bot from the **Bots** page.
2. Next to the host, choose **Revoke**, then confirm.

That machine stops running the bot and cannot read the group's new messages. The bot's other hosts keep it running.

If it is the bot's **only** host, the page warns you first: after revoking it, the bot can never run again (see [If every host is lost](#if-every-host-is-lost)).

## Delete a bot

1. Open the bot from the **Bots** page.
2. Choose **Delete bot**, then confirm.

The bot leaves the group and stops running on every host. This cannot be undone.

Deleting a group deletes its bots too.

## If every host is lost

A bot's keys exist only on its hosts. Pollis keeps no copy and has no recovery for them, so that nobody but the bot's own machines can ever act as the bot.

If every host is gone (machines wiped, revoked or lost), the bot cannot be recovered. Delete it and add a new one. The **Bots** page says this before you revoke a last host, and shows it on a bot with no hosts left.

To avoid this, give an important bot a second host.

## Limits

- **25 bots per group.** When a group has 25, the **Bots** page says so; delete one to add another.
- **10 machines (hosts) per bot.** Revoke one to add another.
- **Rate limits.** Pollis limits how often a bot may post, react, edit or delete, and how many requests it makes, counted across all of its machines. A bot over its limit waits and carries on.
- **Bots per machine:** set by whoever runs it (default 8). See [Self-hosting → Several bots on one machine](./self-hosting.md#several-bots-on-one-machine).

## The Bot badge

Everywhere members see a bot (the member list, its messages, and when someone mentions it) its name carries a **Bot** badge. The bot's profile, and its row in the member list on mobile, add "Managed by the admins of <group>". On desktop the same words show when you hover the badge.

Apps and the terminal client that predate bots show a bot as an ordinary member, without the badge.

A bot running a development build also carries a **Development build** mark, and a bot whose App may reach no internet address carries **No internet access outside Pollis**. Every member sees both. They describe what the App is allowed; whoever runs a host computer controls the bot. See [Approving an App](./app-approval.md).
