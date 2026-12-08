import { app, RefusedError, type Context, type StagedFile } from "@pollis-inc/app";

import {
  DISCORD_CDN,
  RELAYS,
  MAX_MESSAGES,
  forwardText,
  parseCommand,
  planPull,
  statusText,
  type Installation,
  type PullResponse,
  type RelayLink,
  type RelayAttachment,
  type RelayName,
  type Step,
} from "./bridge.ts";

const STATE_INSTALLATION = "installation";
const STATE_CURSORS = "cursors";
const STATE_ACK = "ack";
const STATE_LINKS = "links";

/** One request to the relay. A refusal or a non-2xx answer throws, so the job applies nothing. */
async function relay<T>(ctx: Context, relayName: RelayName, path: string, body: unknown, secret?: string): Promise<T> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (secret) {
    headers.authorization = `Bearer ${secret}`;
  }
  const res = await ctx.fetch(`https://${RELAYS[relayName]}${path}`, {
    method: "POST",
    headers,
    body: JSON.stringify(body ?? {}),
  });
  if (!res.ok) {
    let code = "";
    try {
      code = (await res.json<{ error?: string }>()).error ?? "";
    } catch {
      code = "";
    }
    throw `relay ${path} answered ${res.status}${code ? ` (${code})` : ""}`;
  }
  return res.json<T>();
}

/**
 * Forward one Discord message with its files (#2462): each one planned for
 * copying is downloaded from Discord's CDN while its link is valid and
 * attached as a member's file would be; one that is too large, or whose
 * download fails, stays a line with its name and size.
 */
async function forwardWithFiles(ctx: Context, step: Extract<Step, { kind: "forward" }>): Promise<void> {
  const files: StagedFile[] = [];
  const notCopied: RelayAttachment[] = [];
  for (const a of step.attachments) {
    if (!step.copy.includes(a) || !a.url) {
      notCopied.push(a);
      continue;
    }
    try {
      files.push(await ctx.fetchFile(a.url, { name: a.filename, mimeType: a.content_type }));
    } catch (e) {
      if (!(e instanceof RefusedError)) {
        throw e;
      }
      ctx.log.warn(`kept ${a.filename} as a line: ${e.message}`);
      notCopied.push(a);
    }
  }
  const text = forwardText(step.body, notCopied, step.stickers);
  if (!text && files.length === 0) {
    return;
  }
  await ctx.forward(step.channel, text, step.origin, files);
}

/** The installation's relay registration, made on first use. */
async function registration(ctx: Context, wanted: RelayName): Promise<Installation> {
  const current = await ctx.state.getJSON<Installation>(STATE_INSTALLATION);
  if (current && current.relay === wanted) {
    return current;
  }
  const created = await relay<{ installation_id: string; secret: string }>(ctx, wanted, "/v1/installations", {});
  const installation: Installation = { id: created.installation_id, secret: created.secret, relay: wanted };
  await ctx.state.setJSON(STATE_INSTALLATION, installation);
  // A new registration starts with nothing forwarded.
  await ctx.state.delete(STATE_CURSORS);
  await ctx.state.delete(STATE_ACK);
  await ctx.state.delete(STATE_LINKS);
  return installation;
}

export default app({
  manifest: {
    // The admin picks the channels: the setup command arrives in one, and
    // forwarded messages are posted into the ones the Discord channels map to.
    read: { channels: ["*"] },
    actions: ["post", "reply", "edit_own", "delete_own"],
    // Sealed installation secret, one cursor per Discord channel, the edit/delete ack.
    state: { quota: 65536 },
    // The Pollis-run Discord relay, which never sees anything from the group, and Discord's
    // attachment host, for the files of forwarded messages (#2462).
    egress: [RELAYS.prod, RELAYS.dev, DISCORD_CDN],
    commands: [
      {
        name: "discord",
        description: "Link a Discord server (from group settings), or show forwarding status",
        arg_hint: "status | unlink",
      },
    ],
    // One pull a minute: new Discord messages, backfill, edits and deletes.
    schedules: [{ name: "pull", every: 60 }],
  },

  async onCommand(command, ctx) {
    const parsed = parseCommand(command.args);
    if (parsed.kind === "link") {
      const installation = await registration(ctx, parsed.relay);
      const link = await relay<{ link_id: string; authorize_url: string }>(
        ctx,
        installation.relay,
        "/v1/links",
        { challenge: parsed.challenge },
        installation.secret,
      );
      await ctx.reply(command.message, `Add the Pollis relay to your Discord server: ${link.authorize_url}`);
      return;
    }
    if (parsed.kind === "status") {
      const installation = await ctx.state.getJSON<Installation>(STATE_INSTALLATION);
      const links = (await ctx.state.getJSON<RelayLink[]>(STATE_LINKS)) ?? [];
      const cursors = (await ctx.state.getJSON<Record<string, string>>(STATE_CURSORS)) ?? {};
      await ctx.reply(command.message, statusText(installation, links, Object.keys(cursors).length));
      return;
    }
    if (parsed.kind === "unlink") {
      const installation = await ctx.state.getJSON<Installation>(STATE_INSTALLATION);
      const links = (await ctx.state.getJSON<RelayLink[]>(STATE_LINKS)) ?? [];
      if (installation) {
        for (const l of links) {
          await relay(ctx, installation.relay, "/v1/unlink", { link_id: l.link_id }, installation.secret);
        }
      }
      await ctx.state.delete(STATE_LINKS);
      await ctx.state.delete(STATE_CURSORS);
      await ctx.state.delete(STATE_ACK);
      await ctx.reply(command.message, links.length ? "Stopped forwarding. The bot has left the Discord server." : "Nothing was linked.");
      return;
    }
    await ctx.reply(
      command.message,
      "Set this up from the group's settings: Bring in a Discord server. `/discord status` shows what is forwarded; `/discord unlink` stops it.",
    );
  },

  async onSchedule(_schedule, ctx) {
    const installation = await ctx.state.getJSON<Installation>(STATE_INSTALLATION);
    if (!installation) {
      return;
    }
    const cursors = (await ctx.state.getJSON<Record<string, string>>(STATE_CURSORS)) ?? {};
    const ack = (await ctx.state.getJSON<number>(STATE_ACK)) ?? null;
    const pull = await relay<PullResponse>(
      ctx,
      installation.relay,
      "/v1/pull",
      { cursors, max: MAX_MESSAGES, ack_events: ack },
      installation.secret,
    );
    const plan = planPull(pull, cursors, ack);
    for (const step of plan.steps) {
      try {
        if (step.kind === "forward") {
          await forwardWithFiles(ctx, step);
        } else if (step.kind === "edit") {
          await ctx.editForwarded(step.channel, step.sourceMessageId, step.text, step.keep ?? undefined);
        } else {
          await ctx.deleteForwarded(step.channel, step.sourceMessageId);
        }
      } catch (e) {
        // A channel the admin did not grant: skip that message, keep the rest.
        if (e instanceof RefusedError) {
          ctx.log.warn(`skipped: ${e.message}`);
          continue;
        }
        throw e;
      }
    }
    await ctx.state.setJSON(STATE_CURSORS, plan.cursors);
    if (plan.ack !== null) {
      await ctx.state.setJSON(STATE_ACK, plan.ack);
    }
    await ctx.state.setJSON(STATE_LINKS, pull.links);
    if (pull.retry_after_ms) {
      ctx.log.info(`relay is rate limited; next pull continues (${pull.retry_after_ms} ms)`);
    }
  },
});
