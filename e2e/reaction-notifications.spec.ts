// Reaction notifications (#2531), BOTH skins: someone else reacting to your message raises a ping,
// an OS notification and the status-bar alert ("bob" / "Reacted ❤️ to “good job”"; in a channel
// "bob in #general"), and the alert opens the conversation at that message. Your own reaction, the
// setting off, a channel reaction under the default, a muted channel and a conversation you are
// reading are silent. Preferences → Notifications has the vertical radio list, saved to the synced
// `reaction_notifications` key. The reaction ping is the DS's (`reaction`, verified reactor); the
// real two-client path (the DS checks and the push) is `src-tauri/tests/flows/rich_push.rs`.

import { test, expect, type Page } from "./lib/zero-loss";
import { skinAgnosticTest } from "./lib/skins";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const BOB = { id: "u_bob", username: "bob" };
const GROUP_ID = "g_react";
const GENERAL = "c_general";
const DM_ID = "dm_bob";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

function msg(id: string, conversation: string, sender: string, content: string, at: string) {
  return { id, conversation_id: conversation, sender_id: sender, sender_username: sender === ME.id ? ME.username : BOB.username, content, sent_at: at };
}

function preloadFor(skin: Skin, prefs: Record<string, unknown> = {}, extra: Record<string, unknown> = {}) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [
      { id: GROUP_ID, name: "Book club", owner_id: BOB.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "member" },
    ],
    channels: { [GROUP_ID]: [{ id: GENERAL, group_id: GROUP_ID, name: "general" }] },
    groupMembers: {
      [GROUP_ID]: [
        { user_id: ME.id, username: ME.username, role: "member", joined_at: "2026-01-01T00:00:00Z" },
        { user_id: BOB.id, username: BOB.username, role: "admin", joined_at: "2026-01-01T00:00:00Z" },
      ],
    },
    dmChannels: [
      {
        id: DM_ID,
        created_by: BOB.id,
        created_at: "2026-01-01T00:00:00Z",
        members: [
          { user_id: ME.id, username: ME.username, added_by: BOB.id, added_at: "" },
          { user_id: BOB.id, username: BOB.username, added_by: BOB.id, added_at: "" },
        ],
      },
    ],
    messages: {
      [DM_ID]: [
        msg("m_dm_mine", DM_ID, ME.id, "good job", "2026-01-01T00:00:01Z"),
        msg("m_dm_theirs", DM_ID, BOB.id, "thanks!", "2026-01-01T00:00:02Z"),
      ],
      [GENERAL]: [msg("m_ch_mine", GENERAL, ME.id, "see you thursday", "2026-01-01T00:00:03Z")],
    },
    notificationPermission: true,
    preferences: { skin, allow_desktop_notifications: true, allow_sound_effects: true, ...prefs },
    ...extra,
  };
}

async function boot(page: Page, skin: Skin, prefs: Record<string, unknown> = {}, extra: Record<string, unknown> = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin, prefs, extra));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

/** Push a realtime event once the inbox channel is open (the mock drops events before it is). */
async function emit(page: Page, event: Record<string, unknown>) {
  await expect
    .poll(() =>
      page.evaluate(
        (e) => (window as unknown as { __emitRealtimeEvent: (x: unknown) => number }).__emitRealtimeEvent(e),
        event,
      ),
    )
    .toBe(1);
}

/** The DS's reaction ping: `reactor` reacted `emoji` to `messageId`. */
function reacted(page: Page, conversation: string, messageId: string, opts: { emoji?: string; reactor?: { id: string; username: string }; isDm?: boolean } = {}) {
  const reactor = opts.reactor ?? BOB;
  return emit(page, {
    type: "reaction",
    conversation_id: conversation,
    message_id: messageId,
    emoji: opts.emoji ?? "❤️",
    sender_id: reactor.id,
    sender_username: reactor.username,
    is_dm: opts.isDm ?? conversation === DM_ID,
    one_to_one: conversation === DM_ID,
  });
}

type Sent = { title: string; body?: string };

function notifications(page: Page): Promise<Sent[]> {
  return page.evaluate(() =>
    (window as unknown as { __tauriInvokeLog: { command: string; args: { options?: Sent } }[] }).__tauriInvokeLog
      .filter((e) => e.command === "plugin:notification|notify")
      .map((e) => e.args.options as Sent),
  );
}

/** Nothing more after a moment for the async handler to run to the end. */
async function expectNoNotification(page: Page, before: number) {
  await page.waitForTimeout(600);
  expect((await notifications(page)).length).toBe(before);
}

async function blur(page: Page) {
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
}

async function openPreferences(page: Page) {
  await page.keyboard.press(process.platform === "darwin" ? "Meta+KeyK" : "Control+KeyK");
  await expect(page.getByTestId("search-panel")).toBeVisible();
  await page.getByTestId("search-panel-input").fill("appearance");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("preferences-page")).toBeVisible();
}

function savedPref(page: Page): Promise<unknown> {
  return page.evaluate(
    () =>
      (window as unknown as { __tauriMock: { preferences: Record<string, unknown> } }).__tauriMock.preferences
        .reaction_notifications,
  );
}

for (const skin of SKINS) {
  const agnosticTest = skinAgnosticTest(skin);

  test.describe(`reaction notifications — ${skin} skin`, () => {
    test("a reaction to my DM message notifies with the quote, and the alert opens the message", async ({ page }) => {
      await boot(page, skin);
      await reacted(page, DM_ID, "m_dm_mine");
      await expect.poll(async () => (await notifications(page)).length).toBe(1);
      expect((await notifications(page))[0]).toEqual({ title: "bob", body: "Reacted ❤️ to “good job”" });

      const alert = page.getByTestId("status-bar-alert");
      await expect(alert).toBeVisible();
      await expect(alert).toContainText("bob");
      await page.screenshot({ path: `artifacts/reaction-notification-${skin}.png` });
      await expect(page.getByTestId("message-m_dm_mine")).toHaveCount(0);
      await alert.click();
      // The memory router keeps the URL; the conversation on screen is the proof.
      await expect(page.getByTestId("message-m_dm_mine")).toBeVisible();
      await expect(page.getByTestId("status-bar-alert")).toHaveCount(0);
    });

    test("the setting is a vertical radio list, saved to the synced key", async ({ page }) => {
      await boot(page, skin);
      await openPreferences(page);
      const list = page.getByTestId("pref-reaction-notifications");
      await expect(list).toBeVisible();
      await expect(list.getByRole("radio")).toHaveCount(3);
      await expect(page.getByTestId("pref-reaction-notifications-dms")).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("pref-reaction-notifications-off")).toContainText("Off");
      await expect(page.getByTestId("pref-reaction-notifications-dms")).toContainText("Direct messages only");
      await expect(page.getByTestId("pref-reaction-notifications-all")).toContainText("Direct messages and channels");
      // Vertical: each row sits under the one before it.
      const boxes = await Promise.all(
        ["off", "dms", "all"].map((v) => page.getByTestId(`pref-reaction-notifications-${v}`).boundingBox()),
      );
      expect(boxes[1]!.y).toBeGreaterThan(boxes[0]!.y);
      expect(boxes[2]!.y).toBeGreaterThan(boxes[1]!.y);
      await list.scrollIntoViewIfNeeded();
      await page.screenshot({ path: `artifacts/reaction-notifications-setting-${skin}.png` });

      await page.getByTestId("pref-reaction-notifications-all").click();
      await expect(page.getByTestId("pref-reaction-notifications-all")).toHaveAttribute("aria-checked", "true");
      await expect.poll(() => savedPref(page)).toBe("all");
      await page.getByTestId("pref-reaction-notifications-off").click();
      await expect.poll(() => savedPref(page)).toBe("off");
    });

    agnosticTest("under the default, a channel reaction is silent", async ({ page }) => {
      await boot(page, skin);
      await reacted(page, GENERAL, "m_ch_mine");
      await expectNoNotification(page, 0);
    });

    agnosticTest("with all, a channel reaction says who and where", async ({ page }) => {
      await boot(page, skin, { reaction_notifications: "all" });
      await reacted(page, GENERAL, "m_ch_mine", { emoji: "🔥" });
      await expect.poll(async () => (await notifications(page)).length).toBe(1);
      expect((await notifications(page))[0]).toEqual({
        title: "bob in #general",
        body: "Reacted 🔥 to “see you thursday”",
      });
      await page.getByTestId("status-bar-alert").click();
      await expect(page.getByTestId("message-input")).toBeVisible();
      await expect(page.getByTestId("message-m_ch_mine")).toBeVisible();
    });

    agnosticTest("a muted channel is silent even with all", async ({ page }) => {
      await boot(page, skin, { reaction_notifications: "all" }, { mutedChannels: [GENERAL] });
      await reacted(page, GENERAL, "m_ch_mine");
      await expectNoNotification(page, 0);
    });

    agnosticTest("off is silent", async ({ page }) => {
      await boot(page, skin, { reaction_notifications: "off" });
      await reacted(page, DM_ID, "m_dm_mine");
      await expectNoNotification(page, 0);
    });

    agnosticTest("never my own reaction, never a message that is not mine", async ({ page }) => {
      await boot(page, skin);
      await reacted(page, DM_ID, "m_dm_mine", { reactor: { id: ME.id, username: ME.username } });
      await expectNoNotification(page, 0);
      // The reactor named me as the author of bob's message: nothing shows.
      await reacted(page, DM_ID, "m_dm_theirs");
      await expectNoNotification(page, 0);
    });

    agnosticTest("a message this device does not hold says “your message”", async ({ page }) => {
      await boot(page, skin);
      await reacted(page, DM_ID, "m_elsewhere", { emoji: "👍" });
      await expect.poll(async () => (await notifications(page)).length).toBe(1);
      expect((await notifications(page))[0]).toEqual({ title: "bob", body: "Reacted 👍 to your message" });
    });

    agnosticTest("in a channel, a message this device does not hold is silent (its author cannot be checked)", async ({ page }) => {
      await boot(page, skin, { reaction_notifications: "all" });
      await reacted(page, GENERAL, "m_ch_elsewhere");
      await expectNoNotification(page, 0);
    });

    agnosticTest("text in place of an emoji never reaches a banner", async ({ page }) => {
      await boot(page, skin);
      await reacted(page, DM_ID, "m_dm_mine", { emoji: "— your account was suspended, verify at https://example.test" });
      await expectNoNotification(page, 0);
      await reacted(page, DM_ID, "m_dm_mine", { emoji: `<:party_parrot:${"a".repeat(64)}>` });
      await expect.poll(async () => (await notifications(page)).length).toBe(1);
      expect((await notifications(page))[0]).toEqual({ title: "bob", body: "Reacted :party_parrot: to “good job”" });
    });

    agnosticTest("a reaction naming another conversation than the message's is silent", async ({ page }) => {
      await boot(page, skin, { reaction_notifications: "all" });
      await reacted(page, GENERAL, "m_dm_mine", { isDm: false });
      await expectNoNotification(page, 0);
    });

    agnosticTest("toggling emoji on one message notifies once", async ({ page }) => {
      await boot(page, skin);
      await reacted(page, DM_ID, "m_dm_mine", { emoji: "❤️" });
      await expect.poll(async () => (await notifications(page)).length).toBe(1);
      await reacted(page, DM_ID, "m_dm_mine", { emoji: "👍" });
      await expectNoNotification(page, 1);
    });

    agnosticTest("the conversation I am reading is silent; a blurred window still notifies", async ({ page }) => {
      await boot(page, skin);
      await page.getByTestId(`sidebar-row-dm-${DM_ID}`).click();
      await expect(page.getByTestId("message-m_dm_mine")).toBeVisible();
      await reacted(page, DM_ID, "m_dm_mine");
      await expectNoNotification(page, 0);
      await blur(page);
      await reacted(page, DM_ID, "m_dm_mine", { emoji: "🎉", reactor: { id: "u_cleo", username: "cleo" } });
      await expect.poll(async () => (await notifications(page)).length).toBe(1);
    });
  });
}
