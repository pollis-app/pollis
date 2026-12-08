# The Discord bridge

The Discord bridge forwards a Discord server's messages into a Pollis group, so a community can
move over without everyone switching on the same day. Messages go one way: from Discord into
Pollis.

It is a Pollis App that the group runs itself, as a bot, on a machine one of its admins controls
([Bots](./README.md)). Pollis runs a small relay that talks to Discord for it.

## What it does

- Brings in new messages from the Discord channels you choose. They appear in Pollis within about
  a minute.
- Brings in earlier messages too, if you choose: all history, history from a date, or none.
- Shows each message under its Discord author's name, with a **Discord** badge. The message itself
  is posted by the bridge bot.
- Brings in each message's files as real attachments, up to the size a member can upload
  (104 MiB). A larger file, or one Discord no longer serves, arrives as a line with its name and
  size.
- Forwards edits and deletions of messages it has already brought in, including a file removed
  from a message.

## Set it up

You need to be an admin of the Pollis group, and to have **Manage Server** on the Discord server.

1. Add the Discord bridge App to the group as a bot: **Bots** → **Add a bot** ([Approving an
   App](./app-approval.md)). Allow it at least one channel.
2. Open the group's settings and choose **Bring in a Discord server**.
3. Choose **Add to server**. Pollis sends a setup command to the bridge bot, and the bot answers
   with a link to Discord's "Add to server" page, which opens in your browser.
4. On Discord's page, choose your server. Only servers where you have Manage Server are listed.
5. Back in Pollis, choose **I've added it**. Pick the channels to forward and how much history to
   bring in, then choose **Start forwarding**.

Each Discord channel goes to the Pollis channel with the same name and category. Missing
categories and channels are created; running the setup again creates nothing new.

Only the device that started the setup can finish it. Anyone else who sees the setup command
cannot use it.

To change channels later, open the same page and choose **Change channels**. To stop, choose
**Stop forwarding**: the bot leaves the Discord server and nothing new comes in. Messages already
brought in stay.

## Claim your messages

If you wrote messages on Discord that were brought in, you can show them under your Pollis name.

1. Open the menu on one of your forwarded messages and choose **Claim your messages** (or open
   the group's menu and choose **Your Discord messages**).
2. Choose **Sign in with Discord** and sign in in your browser. Pollis asks Discord only for your
   user id.
3. Back in Pollis, every forwarded message from that Discord account shows your name and picture,
   still with the **Discord** badge.

Pollis's relay confirms which Discord account you signed in with. It never learns your Pollis
account or group, and it keeps nothing. If someone else in the group already claimed that Discord
account first, you're told so; an admin can remove a disputed claim. You can unclaim at any time,
and admins can remove anyone's claim.

## Who sees what

- **Pollis's relay** sees Discord messages while it passes them to the bridge bot, as any Discord
  bot would. It does not store them, and it never sees Pollis messages or holds a Pollis key.
- **The bridge bot** runs on your admin's machine. It reads the Discord messages and posts them
  into the group with its own keys, like any Pollis message. It downloads each file straight from
  Discord's file servers, and uploads it encrypted, as a member's file is.
- **Group members** see every forwarded channel. A channel that is private on Discord is visible to
  every member of the Pollis group once it is forwarded; the setup page warns you about these.

Messages brought in from Discord are posted by the bridge bot. Like any Pollis message, people who
join the group later won't see them unless someone copies history to them.

## How long a backfill takes

Backfill runs at about 24 messages a minute (about 34,000 a day). A server with years of history
can take days. Each channel's messages arrive in order, so a channel's new messages follow once
its backfill has caught up.

## Not forwarded yet

- Reactions and replies made in Pollis are not sent back to Discord.

## Stop forwarding

The admin who set it up chooses **Stop forwarding** on the same page. Any member can also send
`/discord unlink` to the bridge bot; `/discord status` says what is forwarded. Either way the bot
leaves the Discord server and the relay forgets the link. Messages already brought in stay.
