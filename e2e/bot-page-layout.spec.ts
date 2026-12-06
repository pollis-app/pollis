// The bot page and Add a bot's review (#2387), desktop, both skins: one screenshot per state an
// admin meets (waiting for approval, running, an App with and without internet access, a
// developer's test build, several hosts), plus what each state must and must not say.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const WORK = "g_work";
const BOT = "u_bot_neat";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

const SHOTS = process.env.BOT_LAYOUT_SHOTS ?? "artifacts/bot-page-layout";

const CHANNELS = [
  { id: "c_general", group_id: WORK, name: "general" },
  { id: "c_bugs", group_id: WORK, name: "bugs" },
  { id: "c_requests", group_id: WORK, name: "requests" },
];
const ALL_GRANTED = CHANNELS.map((c) => ({ id: c.id, name: c.name }));

const NEAT = {
  name: "neat",
  version: "0.1.0",
  description: "Says it is neat whenever someone else does.",
  triggers: ["messages"],
  read: { channels: ["*"], history: 0, events: ["created"] },
  actions: ["post"],
  state: { quota: 0 },
  egress: [],
};
const NEAT_HASH = "f16504bc0dd146980c0e7566b8c2a1b85bc663e948962616aae6e8a445b4ddc4";

const TRIAGE = {
  name: "triage",
  version: "1.0.0",
  description: "Files alerts as Linear issues.",
  triggers: ["messages", "webhook"],
  read: { channels: ["#general", "#bugs"], history: 30, events: ["created"] },
  actions: ["post", "reply", "react"],
  state: { quota: 4096 },
  egress: ["api.linear.app"],
};
const TRIAGE_HASH = "1".repeat(64);
const DEV_KEY = "Zm9vYmFyYmF6cXV4cXV1eGNvcmdlZ3JhdWx0Z2FycGx5d2FsZG8=";

const waiting = (developerKey: string | null) => ({
  approved: null,
  approvalRefusal: null,
  report: { state: "awaiting_approval", reason: "not_approved", detail: "no approval", updatedAt: "2026-12-05T09:00:00Z" },
  pending: {
    appHash: developerKey ? null : NEAT_HASH,
    manifestHash: "m".repeat(64),
    manifest: NEAT,
    source: "embedded:app.wasm",
    developerKey,
    changes: [],
    widens: false,
    suggestedGrants: { channels: ALL_GRANTED, history: 0, events: ["created"], actions: ["post"], egress: [] },
  },
  latestSeq: 0,
});

const runningWithEgress = {
  approved: {
    seq: 2,
    development: false,
    appHash: TRIAGE_HASH,
    developerKey: null,
    manifestHash: "t".repeat(64),
    manifest: TRIAGE,
    grants: {
      channels: ALL_GRANTED.slice(0, 2),
      history: 30,
      events: ["created"],
      actions: ["post", "reply", "react"],
      egress: ["api.linear.app"],
    },
    source: "https://apps.example.com/triage/triage.wasm",
    autoUpdate: false,
    approverUserId: ME.id,
    issuedAt: 1_764_900_000,
    cannotSendOutside: false,
  },
  approvalRefusal: null,
  report: { state: "running", reason: "", detail: "", updatedAt: "2026-12-05T09:00:00Z" },
  pending: null,
  latestSeq: 2,
};

const ONE_HOST = [
  { deviceId: "dev_neat_1", name: "host", lastSeenAt: "2026-12-05T07:57:19Z", createdAt: "2026-12-05T07:50:00Z" },
];
const SEVERAL_HOSTS = [
  { deviceId: "dev_triage_1", name: "rack-2", platform: "linux", lastSeenAt: "2026-12-05T09:00:00Z", createdAt: "2026-11-01T00:00:00Z" },
  { deviceId: "dev_triage_2", name: "host", platform: "macos", lastSeenAt: "2026-12-04T21:30:00Z", createdAt: "2026-11-20T00:00:00Z" },
  { deviceId: "dev_triage_3", name: "host", lastSeenAt: null, createdAt: "2026-12-01T00:00:00Z" },
];

function preloadFor(skin: Skin, app: unknown, hosts: unknown[], botName: string) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" }],
    channels: { [WORK]: CHANNELS },
    groupMembers: {
      [WORK]: [
        { user_id: ME.id, username: "mia", role: "admin", joined_at: "2026-01-01T00:00:00Z" },
        { user_id: BOT, username: `${botName}_bot`, display_name: botName, role: "member", joined_at: "2026-11-01T00:00:00Z", is_bot: true },
      ],
    },
    bots: app
      ? [
          {
            userId: BOT,
            groupId: WORK,
            displayName: botName,
            username: `${botName}_bot`,
            createdBy: ME.id,
            createdAt: "2026-11-01T00:00:00Z",
            hosts,
          },
        ]
      : [],
    botApps: app ? { [BOT]: app } : {},
    preferences: { skin },
  };
}

async function boot(page: Page, skin: Skin, app: unknown, hosts: unknown[] = ONE_HOST, botName = "neat") {
  // Tall enough to show a whole page in one shot.
  await page.setViewportSize({ width: 1000, height: 2200 });
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin, app, hosts, botName));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId("menu-item-bots").click();
  await expect(page.getByTestId("bots-page")).toBeVisible();
}

async function openBot(page: Page) {
  await page.getByTestId(`bot-row-${BOT}`).click();
  await expect(page.getByTestId("bot-page")).toBeVisible();
  await expect(page.getByTestId("bot-app")).toBeVisible();
  await expect(page.getByTestId("bot-hosts")).toBeVisible();
}

async function openReview(page: Page, code: string) {
  await page.getByTestId("bots-add").click();
  await page.getByTestId("bot-pair-code").fill(code);
  await page.getByTestId("bot-pair-submit").click();
  await expect(page.getByTestId("add-bot-review")).toBeVisible();
}

const TRUST =
  "Apps are made by other people, not by Pollis. Pollis doesn't review them and isn't responsible for what an App does to your group or to the computer it runs on. A bot is a member of the group, so whoever runs it can read the group's messages. Only add Apps from people you trust.";

/** No colour stripe down one edge of anything on the page (Dan's rule: no "fingernail" borders). */
async function expectNoEdgeStripes(page: Page) {
  const striped = await page.getByTestId("bot-page").evaluate((root) =>
    [...root.querySelectorAll<HTMLElement>("*")].filter((el) => {
      const s = getComputedStyle(el);
      const start = parseFloat(s.borderLeftWidth);
      const end = parseFloat(s.borderRightWidth);
      return start !== end && Math.max(start, end) >= 2;
    }).length,
  );
  expect(striped).toBe(0);
}

/** Every channel name appears once on the page, never in two lists. */
async function expectEachChannelOnce(page: Page, names: string[]) {
  const text = (await page.getByTestId("bot-page").innerText()).split("\n");
  for (const name of names) {
    expect(text.filter((line) => line.includes(`#${name}`)).length, `#${name}`).toBe(1);
  }
}

for (const skin of SKINS) {
  test.describe(`bot page layout — ${skin} skin`, () => {
    test("waiting for approval, no internet access", async ({ page }) => {
      await boot(page, skin, waiting(null));
      await openBot(page);

      await expect(page.getByTestId("bot-app-pending-title")).toHaveText("Approve neat to run as this bot");
      await expect(page.getByTestId("bot-app-pending-trust")).toContainText(TRUST);
      await expect(page.getByTestId("bot-page")).not.toContainText("offers this App");
      await expect(page.getByTestId("bot-page")).not.toContainText("embedded:app.wasm");
      await expect(page.getByTestId("bot-page")).not.toContainText("Source");
      // The hash is one line: its box is no taller than one line of its text.
      const hash = page.getByTestId("bot-app-pending-summary-hash");
      await expect(hash).toHaveText(NEAT_HASH);
      const box = await hash.boundingBox();
      expect(box?.height ?? 0).toBeLessThan(30);
      // What it is allowed, never a promise about the bot.
      await expect(page.getByTestId("bot-app-pending-grants-no-internet")).toHaveText("No internet access outside Pollis");
      await expect(page.getByTestId("bot-page")).not.toContainText("Can't send data");
      // No developer key: no developer switch, and no jargon.
      await expect(page.getByTestId("bot-app-development")).toHaveCount(0);
      await expect(page.getByTestId("bot-page")).not.toContainText("Development installation");
      // Every permission on its own line, every channel once.
      await expect(page.getByTestId("bot-app-pending-grants-can").locator("li")).toHaveText(["Post messages"]);
      await expectEachChannelOnce(page, ["general", "bugs", "requests"]);
      await expect(page.getByTestId("bot-host-name-dev_neat_1")).toHaveText("Unnamed host");
      await expectNoEdgeStripes(page);
      await page.screenshot({ path: `${SHOTS}/${skin}-bot-waiting.png` });
    });

    test("waiting for approval of a developer's test build", async ({ page }) => {
      await boot(page, skin, waiting(DEV_KEY));
      await openBot(page);
      const dev = page.getByTestId("bot-app-development");
      await expect(dev).toBeVisible();
      await expect(dev).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("bot-page")).toContainText("Run the developer's test builds");
      await expect(page.getByTestId("bot-page")).toContainText("pollis app dev");
      await expect(page.getByTestId("bot-page")).toContainText(DEV_KEY.slice(0, 16));
      await page.screenshot({ path: `${SHOTS}/${skin}-bot-waiting-developer.png` });
    });

    test("running, with internet access and several hosts", async ({ page }) => {
      await boot(page, skin, runningWithEgress, SEVERAL_HOSTS, "triage");
      await openBot(page);
      await expect(page.getByTestId("bot-app-notice")).toHaveCount(0);
      await expect(page.getByTestId("bot-app-approved")).toContainText("This bot runs triage.");
      // The download address is meaningful, so it shows.
      await expect(page.getByTestId("bot-app-approved-summary-source")).toHaveText(
        "https://apps.example.com/triage/triage.wasm",
      );
      await expect(page.getByTestId("bot-app-edit-grants-internet")).toContainText("Can contact");
      await expect(page.getByTestId("bot-app-edit-grants-egress-api.linear.app")).toBeVisible();
      await expect(page.getByTestId("bot-app-edit-grants-can").locator("li")).toHaveText([
        "Post messages",
        "Reply to messages",
        "React to messages",
      ]);
      await expectEachChannelOnce(page, ["general", "bugs"]);
      // Hosts: what a host is, then each one's name, platform and last seen.
      await expect(page.getByTestId("bot-hosts")).toContainText("A host is a computer running this bot.");
      await expect(page.getByTestId("bot-host-name-dev_triage_1")).toHaveText("rack-2");
      await expect(page.getByTestId("bot-host-meta-dev_triage_1")).toContainText("Linux · Last seen");
      await expect(page.getByTestId("bot-host-name-dev_triage_2")).toHaveText("Unnamed host");
      await expect(page.getByTestId("bot-host-meta-dev_triage_2")).toContainText("macOS · Last seen");
      await expect(page.getByTestId("bot-host-meta-dev_triage_3")).toHaveText("Not seen yet");
      await expect(page.getByTestId("bot-host-revoke-dev_triage_3")).toBeVisible();
      // Room under the last action, like every settings page.
      const del = await page.getByTestId("bot-delete-section").evaluate((el) => getComputedStyle(el).marginBottom);
      expect(parseFloat(del)).toBeGreaterThan(0);
      await expectNoEdgeStripes(page);
      await page.screenshot({ path: `${SHOTS}/${skin}-bot-running-egress-hosts.png` });
    });

    test("Add a bot review, no internet access", async ({ page }) => {
      await boot(page, skin, null);
      await openReview(page, "K7M2Q9XA");
      const review = page.getByTestId("add-bot-review");
      await expect(page.getByTestId("add-bot-review-title")).toHaveText("This bot will run neat");
      await expect(page.getByTestId("add-bot-trust")).toContainText(TRUST);
      await expect(review).not.toContainText("embedded:app.wasm");
      await expect(page.getByTestId("add-bot-app-grants-no-internet")).toHaveText("No internet access outside Pollis");
      await expect(page.getByTestId("add-bot-developer-note")).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/${skin}-review.png` });
    });

    test("Add a bot review, an App that may contact the internet", async ({ page }) => {
      await boot(page, skin, null);
      await openReview(page, "NETW0RKA");
      await expect(page.getByTestId("add-bot-review-title")).toHaveText("This bot will run linear-sync");
      await expect(page.getByTestId("add-bot-app-grants-internet")).toContainText("Can contact");
      await expect(page.getByTestId("add-bot-app-grants-egress-api.example.com")).toBeVisible();
      await expect(page.getByTestId("add-bot-app-grants-history")).toHaveValue("7");
      await page.screenshot({ path: `${SHOTS}/${skin}-review-egress.png` });
    });

    test("Add a bot review, a developer's test build", async ({ page }) => {
      await boot(page, skin, null);
      await openReview(page, "D3VK3YAA");
      await expect(page.getByTestId("add-bot-developer-note")).toContainText("pollis app dev");
      await expect(page.getByTestId("add-bot-development-mark")).toHaveText("Development build");
      await expect(page.getByTestId("add-bot-app-summary-developer-key")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/${skin}-review-developer.png` });
    });

    test("an App Pollis has blocked cannot be approved, and the page says so", async ({ page }) => {
      // The mock's DS has blocked this hash (`MOCK_BLOCKED_APP_HASH`).
      const blocked = waiting(null);
      blocked.pending.appHash = "b".repeat(64);
      await boot(page, skin, blocked);
      await openBot(page);
      await page.getByTestId("bot-app-approve").click();
      await expect(page.getByTestId("bot-app-approve-error")).toHaveText(
        "Pollis has blocked this App, so it can't be added or approved.",
      );
    });
  });
}
