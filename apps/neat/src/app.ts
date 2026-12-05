import { app } from "@pollis-inc/app";

/** "neat" as a word, in any case: "Neat!", "that's neat", not "neatly". */
const NEAT = /\bneat\b/i;

export default app({
  manifest: {
    // Whichever channels the admin picks when adding the bot.
    read: { channels: ["*"] },
    // It only ever posts, in the channel the message came from.
    actions: ["post"],
    // No `egress`: it cannot send anything outside the group.
  },

  // Every new message in a granted channel. The bot's own messages never
  // arrive here, so its reply cannot set it off again.
  async onMessage(message, ctx) {
    if (NEAT.test(message.text)) {
      await ctx.post(message.channel, "I just think it's neat!");
    }
  },
});
