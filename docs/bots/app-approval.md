# Bots: approving an App

For group admins, and for developers who want to know what an admin sees. Every bot is an instance of an **App**, and runs exactly the App an admin approved, with exactly the permissions the admin chose, and nothing else. This page explains how that works and how to do it.

Everything here works the same in the desktop app and the mobile app: open the group's **Bots** page, then the bot.

## Contents

- [Before you approve](#before-you-approve)
- [The short version](#the-short-version)
- [Approve an App](#approve-an-app)
- [What the App can do, in plain language](#what-the-app-can-do-in-plain-language)
- [Narrow what it can do](#narrow-what-it-can-do)
- [Updates](#updates)
- [Updates that approve themselves](#updates-that-approve-themselves)
- [Development installations](#development-installations)
- [When a bot stops running](#when-a-bot-stops-running)
- [For developers: what your users approve](#for-developers-what-your-users-approve)
- [How it is checked](#how-it-is-checked)

## Before you approve

Every App is third-party: Pollis doesn't review or vet Apps, and isn't responsible for what one does to your group or to the computer it runs on. A bot is a member of the group, so whoever runs it can read the group's messages. Only approve Apps from people you trust. See [what Pollis does and doesn't guarantee](./README.md#what-pollis-does-and-doesnt-guarantee).

## The short version

- Every App has an **App hash**: a fingerprint of its code and its manifest together. Change one byte of either and the hash changes.
- An admin approves one App hash, with the permissions (grants) they chose, when they add the bot: the App's first run prints a pairing code, and the **Add a bot** page shows that App before anything is created. Adding the bot is the approval. The approval is signed by the admin's own device.
- The bot's runtime checks that signature, that the signer is still an admin, and that the App it is about to run has exactly the approved hash, **before every job**. If anything does not match, the App does not run and the group's admins see why on the bot's page.
- A new version needs a new approval, unless you let updates that ask for nothing more run by themselves. If it asks for more than before, the extra access is highlighted and is never switched on for you.

## Approve an App

You approve an App when you add its bot. Whoever runs the bot's machine runs the App; the first time, it prints a code, filed together with the App it runs. On **Bots** → **Add a bot**, after you type the code, you see:

- the App's name, version and description;
- its **App hash** (compare it with the hash the developer published, or with what `pollis app build` printed if you built it yourself);
- what it can do, in plain language (next section), with switches to narrow it;
- the bot's name, which starts as the App's.

Check it, narrow anything you do not want, and choose **Add bot**. The bot joins the group and runs the App from its next message or webhook call. Nothing exists until you choose **Add bot**.

Later, when the machine has a new version, the bot's page shows **Waiting for your approval** with what changed ([Updates](#updates)).

Only admins approve. Every admin sees the same bot page and can change the approval later.

## What the App can do, in plain language

The page lists what the App asked for in its manifest, one line each, for example:

- **Reads #alerts and #ops, last 30 days**: the channels it receives messages from and how far back it may look.
- **Wakes on new messages, mentions and commands**.
- **Can reply and react**.
- **Can contact: api.linear.app**: the only internet addresses the App may reach. An App sees what the bot reads, so it can send what it reads to these addresses.
- **No internet access outside Pollis**: shown instead when the App may reach no address at all.

Both describe what the App is allowed, which the runtime's sandbox enforces. They are not a promise about the bot: whoever runs a host computer controls it, and could run a modified runtime. The **Add a bot** page and every approval carry the note above about third-party Apps.
- **Keeps up to 4 KB of its own data**, sealed so only the bot's machines can read it.

## Narrow what it can do

On the **Add a bot** page, on the bot's page when an update waits, and at any time afterwards:

- switch off channels it should not read;
- shorten how far back it may read;
- switch off internet addresses it should not reach.

You can only take things away. Nothing can be added beyond what the App's manifest asked for. Saving signs a new approval for the same App with the narrower permissions.

## Updates

When the machine has a new version of the App (a new App file from its developer, or new content at the same address), the bot stops running the old approval and waits. The bot's page shows **Waiting for your approval** with a list of what changed:

- **New access** is highlighted at the top: a new channel, a longer history, a new kind of message it reads, a new action, a new internet address, a larger data allowance, a new way to wake it, a new slash command, or a new or more frequent schedule. Each one has its own switch, **off** until you switch it on. Approving without switching it on approves the update without that access. A new way to wake it, a new command, a new schedule and a larger data allowance come with the version itself, so the update can only be approved once you switch them on.
- Everything else (things it no longer asks for) is listed below.

If nothing in the update asks for more, **Approve update** takes one tap and keeps your current choices.

## Updates that approve themselves

When approving, you can switch on **Approve updates automatically**. Your signed approval then also says: "a different build from this same address may run, as long as it asks for nothing more". The bot itself checks that before every job, so an update lands even when no admin is online:

- a different build from exactly the approved address that asks for nothing more runs, with your choices carried over (anything it no longer asks for is dropped);
- a version that asks for more, or one from anywhere else, waits for an admin as usual;
- once the bot runs a newer version it never goes back to an older one under the same approval, even if the older file is served again.

The bot's page shows which version is running and that it updated itself. Every admin sees that the setting is on.

## Development installations

A developer working on an App rebuilds it many times an hour; approving each build would be unusable. `pollis app dev` runs a **development build**, signed with the developer's key. When you add such a bot, the **Add a bot** page marks it **Development build**, says in plain words that it is a developer's test build, and shows the developer's **signing key** (a short fingerprint) instead of one App hash; adding it approves that key. When a bot waiting for approval was started with `pollis app dev`, its page shows **Run the developer's test builds**; it shows nothing of the kind for an ordinary App. Either way:

- the bot runs any build signed by that key, as long as the build asks for **no more** than what you approved;
- a build that asks for more is refused until you approve it;
- every member of the group sees a **Development build** mark on the bot for as long as the setting is on.

Use it in test groups. To leave development, approve the current build as a normal App (switch it off and approve).

## When a bot stops running

If the bot cannot check its approval, it does not run the App, and its page shows why:

| What you see | What happened | What to do |
|---|---|---|
| Waiting for your approval | The machine has a different version than the approved one (or, for a bot added by an older app, no approval yet) | Check it and approve |
| The approving admin is no longer an admin | The admin who approved was removed or is no longer an admin | Any admin approves again |
| The approval's signature does not check out | The approval was changed after it was signed | Approve again; if it repeats, tell whoever runs your Pollis server |
| An older approval was served | The server sent an approval older than one the bot already accepted | The bot keeps refusing it; approve again |
| Can't load the App | The file or address given on the machine cannot be read | Whoever runs the machine fixes the path or address |

Messages that arrive while the App is waiting for an approval are not handed to it later.

## For developers: what your users approve

- **Ask for the least you need** in `pollis-app.json` ([App reference → the manifest](./app-reference.md#the-manifest-pollis-appjson)). Admins see every field in plain language, can take any of it away, and see every widening highlighted when you ship an update.
- **The App hash** is `SHA-256("pollis-app-v1" ‖ len(component) ‖ component ‖ JCS(manifest))`, with `len` an unsigned 64-bit big-endian integer and JCS the JSON Canonicalization Scheme (RFC 8785). Reformatting the manifest does not change it; any other change does. `pollis app build` prints it; publish it beside your release so admins can compare.
- **Your App never sees its grants change mid-job.** The runtime checks the approval at the start of each job and runs that job with the approved permissions; anything outside them is refused, as described in the [App reference](./app-reference.md#effective-grants).
- **Development builds.** `pollis app dev` creates your developer key (`pollis-bot app dev-key`), signs every build with it (`pollis-bot app sign`, which writes `<component>.sig.json` beside the component) and pairs: the admin who adds the bot approves the key once. After that every signed build that asks for no more runs without a new approval.
- **A bot is an App.** The pairing request carries the App's hash and manifest, so the admin approves it while adding the bot. A host running an older `pollis-bot`, which files no App, cannot be added: the page asks for a newer App.

## How it is checked

Every approval is a small record signed by the approving admin's device: which bot and group, a sequence number, the App hash (or, for development, the developer key), the manifest's own hash, the permissions, who approved and when. The Pollis server stores it but cannot make or change one, because it has no admin's key.

Before every job the bot's runtime checks, from its own copy of the group:

1. the signature, under the key of the admin's device, and that device's certificate under the admin's account key (and the public key log);
2. that the approving device is still in the group's encrypted membership, and the member list still lists its owner as an admin;
3. that the App it is about to run hashes to the approved App hash, and the manifest to the approved manifest hash;
4. that the permissions ask for nothing the manifest did not;
5. that the approval is not older than the newest one it already accepted, so the server cannot quietly bring back an older version.

The Pollis server holds the bot to the same approval, whatever software runs it: it checks the latest approval's signature under the approving admin's device and that they are still an admin, and then accepts the bot's posts, edits, deletions and reactions only in the channels and with the actions it grants, and edits and deletions only of the bot's own messages. When you narrow an approval, the bot can't post in a channel you took away from its next request on. If it tries, `pollis-bot status` and the bot's log show the refusal and its reason; it is not retried.

The full model, with the tests that pin each rule, is in the [threat model](../bots-threat-model.md#app-approval).
