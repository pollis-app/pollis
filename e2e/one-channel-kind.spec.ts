// One channel kind (#2557), desktop: every channel holds text, any channel can host a call, and
// opening a channel never joins it. The sidebar shows who is in each channel's call, one click to
// join; the open channel shows its call controls; calls notify nobody and leave no line in history.
// SHOTS=<dir> also writes review screenshots of the sidebar and the call bar.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_one";
const GENERAL = "c_general";
// Made as a voice channel before #2557: an ordinary channel now, with empty history.
const LOUNGE = "c_lounge";
const BOB_IDENTITY = "voice-u_bob";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

type TestWindow = Window & {
  __pollisVoice: { injectEvent: (event: unknown) => void };
  __emitRealtimeEvent: (event: unknown) => number;
  __tauriInvokeCounts: Record<string, number>;
  __resetTauriInvokeCounts: () => void;
  __tauriMock: {
    messages: Record<string, { content?: string; sender_id?: string }[]>;
    voiceRooms: Record<string, { identity: string; name: string }[]>;
  };
};

function preloadFor(skin: Skin, extra: Record<string, unknown> = {}) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [
      { id: GROUP_ID, name: "Book club", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" },
    ],
    channels: {
      [GROUP_ID]: [
        { id: GENERAL, group_id: GROUP_ID, name: "general", channel_type: "text" },
        { id: LOUNGE, group_id: GROUP_ID, name: "lounge", channel_type: "voice" },
      ],
    },
    groupMembers: {
      [GROUP_ID]: [
        { user_id: ME.id, username: "mia", role: "admin", joined_at: "2026-01-01T00:00:00Z" },
        { user_id: "u_bob", username: "bob", role: "member", joined_at: "2026-01-01T00:00:00Z" },
      ],
    },
    messages: { [GENERAL]: [], [LOUNGE]: [] },
    dmChannels: [],
    notificationPermission: true,
    preferences: { skin, allow_desktop_notifications: true, allow_sound_effects: true },
    ...extra,
  };
}

async function boot(page: Page, skin: Skin, extra: Record<string, unknown> = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin, extra));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

function count(page: Page, command: string): Promise<number> {
  return page.evaluate((cmd) => (window as unknown as TestWindow).__tauriInvokeCounts[cmd] ?? 0, command);
}

function sidebarRow(page: Page, channelId: string) {
  return page.getByTestId("sidebar").getByTestId(`sidebar-row-channel-${channelId}`);
}

/** A message from bob lands in `channelId`, announced as the DS would. */
async function arrive(page: Page, channelId: string, id: string) {
  await page.evaluate(
    ({ channelId, id }) => {
      const w = window as unknown as TestWindow;
      w.__tauriMock.messages[channelId].push({
        id,
        conversation_id: channelId,
        sender_id: "u_bob",
        sender_username: "bob",
        content: `chatter ${id}`,
        sent_at: new Date().toISOString(),
      } as never);
      w.__emitRealtimeEvent({ type: "new_message", channel_id: channelId, conversation_id: null, sender_id: "u_bob" });
    },
    { channelId, id },
  );
}

async function send(page: Page, text: string) {
  await page.getByTestId("message-input").click();
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

async function shot(page: Page, name: string) {
  if (process.env.SHOTS) {
    await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` });
  }
}

for (const skin of SKINS) {
  test.describe(`one channel kind — ${skin} skin`, () => {
    test("creating a channel asks no text-or-voice question and opens its messages", async ({ page }) => {
      await boot(page, skin);
      await page.getByTestId("menu-item-groups").click();
      await page.getByTestId(`group-option-${GROUP_ID}`).click();
      await page.getByTestId("menu-item-create-channel").click();
      await expect(page.getByTestId("create-channel-form")).toBeVisible();
      await expect(page.getByTestId("create-channel-type-input")).toHaveCount(0);
      await expect(page.locator("#create-channel-type")).toHaveCount(0);
      await expect(page.getByTestId("create-channel-form").getByRole("switch")).toHaveCount(0);

      await page.locator("#create-channel-name").fill("standup");
      await page.getByTestId("create-channel-submit-button").click();
      await expect(page.getByTestId("create-channel-form")).toHaveCount(0);
      await expect(page.getByTestId("message-input")).toBeVisible();
      await expect(page.getByTestId("channel-start-call")).toBeVisible();
      expect(await count(page, "join_voice_channel")).toBe(0);
    });

    test("a former voice channel opens on its messages; the call is a separate click", async ({ page }) => {
      await boot(page, skin);
      await sidebarRow(page, LOUNGE).click();
      await expect(page.getByTestId("message-input")).toBeVisible();
      await expect(page.getByTestId("voice-tray-mute")).toHaveCount(0);
      await expect(page.getByTestId("channel-call-bar")).toHaveCount(0);
      // Opening is never a join.
      await page.waitForTimeout(300);
      expect(await count(page, "join_voice_channel")).toBe(0);

      await page.getByTestId("channel-start-call").click();
      await expect(page.getByTestId("voice-tray-mute")).toBeEnabled();
      await expect.poll(() => count(page, "join_voice_channel")).toBe(1);
      // The channel's call stage, one click from its messages.
      await expect(page.getByTestId("voice-stage-messages")).toBeVisible();
    });

    test("text keeps working in a call, and the call leaves no line in the history", async ({ page }) => {
      await boot(page, skin);
      await sidebarRow(page, LOUNGE).click();
      await page.getByTestId("channel-start-call").click();
      await expect(page.getByTestId("voice-tray-mute")).toBeEnabled();

      // Back to the channel's messages, still in the call.
      await page.getByTestId("voice-stage-messages").click();
      const bar = page.getByTestId("channel-call-bar");
      await expect(bar).toBeVisible();
      await expect(bar).toHaveAttribute("data-in-call", "true");
      await expect(page.getByTestId("channel-call-return")).toBeVisible();
      await expect(page.getByTestId("channel-start-call")).toHaveCount(0);
      await shot(page, `one-channel-kind-call-bar-${skin}`);

      await send(page, "notes from the call");
      await expect(page.getByText("notes from the call")).toBeVisible();

      await page.getByTestId("channel-call-leave").click();
      await expect(bar).toHaveCount(0);
      await expect(page.getByTestId("channel-start-call")).toBeVisible();

      // Only what was typed is in the history: no "started a call" record, before or after.
      const stored = await page.evaluate((id) => (window as unknown as TestWindow).__tauriMock.messages[id], LOUNGE);
      expect(stored.map((m) => m.content)).toEqual(["notes from the call"]);
      await expect(page.getByText("notes from the call")).toHaveCount(1);
    });

    test("the sidebar shows who is in each channel's call, one click to join", async ({ page }) => {
      await boot(page, skin, { voiceRooms: { [GENERAL]: [{ identity: BOB_IDENTITY, name: "bob" }] } });
      const roster = page.getByTestId("sidebar").getByTestId(`sidebar-voice-members-${GENERAL}`);
      await expect(roster.getByTestId(`sidebar-voice-member-${GENERAL}-u_bob`)).toBeVisible();
      await expect(page.getByTestId("sidebar").getByTestId(`sidebar-voice-members-${LOUNGE}`)).toHaveCount(0);
      const join = page.getByTestId(`sidebar-join-call-${GENERAL}`);
      await expect(join).toBeVisible();
      await expect(page.getByTestId(`sidebar-join-call-${LOUNGE}`)).toHaveCount(0);
      await shot(page, `one-channel-kind-sidebar-${skin}`);

      // The open channel shows its running call, with Join.
      await sidebarRow(page, GENERAL).click();
      await expect(page.getByTestId("channel-call-bar")).toHaveAttribute("data-in-call", "false");
      await expect(page.getByTestId("channel-call-member-u_bob")).toBeVisible();
      await expect(page.getByTestId("channel-call-join")).toBeVisible();
      await expect(page.getByTestId("channel-start-call")).toHaveCount(0);
      expect(await count(page, "join_voice_channel")).toBe(0);
      await shot(page, `one-channel-kind-join-bar-${skin}`);

      // One click from the sidebar joins.
      await join.click();
      await expect(page.getByTestId("voice-tray-mute")).toBeEnabled();
      await expect.poll(() => count(page, "join_voice_channel")).toBe(1);
      await expect(page.getByTestId(`sidebar-join-call-${GENERAL}`)).toHaveCount(0);
    });

    test("starting or joining a call notifies nobody; its channel's messages are quiet only for those in it", async ({ page }) => {
      await boot(page, skin);
      await page.evaluate(() => (window as unknown as TestWindow).__resetTauriInvokeCounts());

      await sidebarRow(page, LOUNGE).click();
      await page.getByTestId("channel-start-call").click();
      await expect(page.getByTestId("voice-tray-mute")).toBeEnabled();
      // Bob joins the call: the group room says so, which cues the room and nothing else.
      await page.evaluate((id) => {
        const w = window as unknown as TestWindow;
        w.__tauriMock.voiceRooms[id] = [{ identity: "voice-u_bob", name: "bob" }];
        w.__emitRealtimeEvent({ type: "voice_joined", channel_id: id, user_id: "u_bob", display_name: "bob" });
        w.__pollisVoice.injectEvent({ type: "participant_joined", identity: "voice-u_bob", name: "bob", is_muted: false });
      }, LOUNGE);
      await page.waitForTimeout(800);
      expect(await count(page, "plugin:notification|notify")).toBe(0);
      await expect(page.getByTestId("status-bar-alert")).toHaveCount(0);

      // A message in the call's channel: this device is in the call, so it stays quiet.
      await arrive(page, LOUNGE, "m_l1");
      await page.waitForTimeout(1000);
      expect(await count(page, "plugin:notification|notify")).toBe(0);

      // Anywhere else notifies as usual.
      await arrive(page, GENERAL, "m_g1");
      await expect.poll(() => count(page, "plugin:notification|notify")).toBe(1);

      // Out of the call, its channel notifies again.
      await page.getByTestId("voice-tray-leave").click();
      await arrive(page, LOUNGE, "m_l2");
      await expect.poll(() => count(page, "plugin:notification|notify")).toBe(2);
    });
  });
}
