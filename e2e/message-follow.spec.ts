// Following the newest message in a DM (#2263): a reader at the bottom sees every incoming message
// land fully in view, however tall it is, however fast they come, and whatever grows late (a
// reaction pill, a link preview). A reader who scrolled up stays put and gets "N new messages".
// Unit half: `frontend/tests/live-append.test.ts`; motion half: `message-motion.spec.ts`.

import { test, expect, type Page } from "./lib/zero-loss";

const USER = { id: "u-alice", email: "alice@example.com", username: "alice" };
const BOB = "u-bob";
const DM_ID = "01HQ7Z3K9M2P5R8T1V4W6Y5DMF";
const TOTAL = 60;
const idAt = (i: number) => `01HQ7Z3K9M2P5R8T1V4W6Y5${String(i).padStart(3, "0")}`;
const NEWEST = idAt(TOTAL - 1);
let seq = 0;
const freshId = () => `01HQ7Z3K9M2P5R8T1V4W6Y5N${String(++seq).padStart(2, "0")}`;

function dmMember(userId: string, username: string) {
  return { user_id: userId, username, added_by: USER.id, added_at: "" };
}

function history() {
  const out = [];
  for (let i = 0; i < TOTAL; i++) {
    out.push({
      id: idAt(i),
      conversation_id: DM_ID,
      sender_id: i % 2 === 0 ? BOB : USER.id,
      content: `message number ${i}`,
      sent_at: `2026-08-01T10:${String(Math.floor(i / 2)).padStart(2, "0")}:${i % 2 === 0 ? "00" : "30"}.000Z`,
    });
  }
  return out;
}

async function boot(page: Page, reducedMotion: "reduce" | "no-preference" = "no-preference") {
  await page.emulateMedia({ reducedMotion });
  await page.addInitScript(
    (preload) => {
      (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = preload;
    },
    {
      session: USER,
      profile: { id: USER.id, username: USER.username },
      preferences: JSON.stringify({ skin: "modern" }),
      groups: [],
      channels: {},
      dmChannels: [
        {
          id: DM_ID,
          created_by: USER.id,
          created_at: new Date().toISOString(),
          members: [dmMember(USER.id, "alice"), dmMember(BOB, "bob")],
        },
      ],
      messages: { [DM_ID]: history() },
      bookmarks: [],
    },
  );
  await page.goto("/");
  await expect(page.getByTestId("sidebar")).toBeVisible();
  await page.getByTestId(`sidebar-row-dm-${DM_ID}`).click();
  await expect(page.getByTestId(`message-${NEWEST}`)).toBeInViewport({ ratio: 0.99 });
  await settle(page);
}

interface Incoming {
  id: string;
  content?: string;
  link_preview?: Record<string, unknown> | null;
}

/** Bob's messages land, announced as the DS would. */
async function arrive(page: Page, ...messages: Incoming[]) {
  await page.evaluate(
    ({ dmId, bob, messages }) => {
      const w = window as unknown as {
        __tauriMock: { messages: Record<string, unknown[]> };
        __emitRealtimeEvent: (event: unknown) => number;
      };
      for (const m of messages) {
        w.__tauriMock.messages[dmId].push({
          id: m.id,
          conversation_id: dmId,
          sender_id: bob,
          sender_username: "bob",
          content: m.content ?? `fresh ${m.id}`,
          sent_at: new Date().toISOString(),
          link_preview: m.link_preview ?? null,
        });
      }
      w.__emitRealtimeEvent({ type: "new_message", channel_id: null, conversation_id: dmId, sender_id: bob });
    },
    { dmId: DM_ID, bob: BOB, messages },
  );
}

/** Bob reacts to a message: a pill row lands late on it. */
async function react(page: Page, messageId: string) {
  await page.evaluate(
    ({ messageId, bob }) => {
      const w = window as unknown as {
        __tauriMock: { reactions: Record<string, unknown[]> };
        __pollisQueryClient: { invalidateQueries: (f: unknown) => Promise<void> };
      };
      w.__tauriMock.reactions[messageId] = [{ emoji: "👍", user_ids: [bob], count: 1 }];
      void w.__pollisQueryClient.invalidateQueries({ queryKey: ["reactions"] });
    },
    { messageId, bob: BOB },
  );
}

/** Distance from the log's end, once the scroll stops moving. */
async function settle(page: Page): Promise<number> {
  return page.evaluate(async () => {
    const el = document.querySelector('[data-testid="message-list"]') as HTMLElement;
    const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));
    let last = -1;
    let still = 0;
    for (let i = 0; i < 120 && still < 12; i++) {
      await frame();
      const key = el.scrollTop * 100000 + el.scrollHeight;
      still = key === last ? still + 1 : 0;
      last = key;
    }
    return el.scrollHeight - el.scrollTop - el.clientHeight;
  });
}

/** The message is wholly on screen and the log sits at its end. */
async function expectFollowed(page: Page, id: string) {
  await expect(page.getByTestId(`message-${id}`)).toBeVisible();
  expect(await settle(page)).toBeLessThan(2);
  await expect(page.getByTestId(`message-${id}`)).toBeInViewport({ ratio: 0.99 });
  await expect(page.getByTestId("new-messages-button")).toHaveCount(0);
}

const TALL = [
  "a longer one, over a few lines",
  "with a second line",
  "and a third",
  "and a fourth, then a link https://example.com/article",
].join("\n");

const PREVIEW = {
  url: "https://example.com/article",
  title: "An article with a long title that wraps across the card on a narrow window",
  description:
    "A description long enough to take two or three lines in the card, so the row measures well past the row estimate the virtualizer guessed for it.",
  image: null,
};

for (const motion of ["no-preference", "reduce"] as const) {
  test.describe(`following the newest DM message (#2263), motion ${motion}`, () => {
    test("at the bottom, a short incoming message lands fully in view", async ({ page }) => {
      await boot(page, motion);
      const id = freshId();
      await arrive(page, { id });
      await expectFollowed(page, id);
    });

    test("at the bottom, a tall message with a link preview lands fully in view", async ({ page }) => {
      await boot(page, motion);
      const id = freshId();
      await arrive(page, { id, content: TALL, link_preview: PREVIEW });
      await expect(page.getByTestId(`message-${id}`).getByText(PREVIEW.title)).toBeVisible();
      await expectFollowed(page, id);
    });

    test("a row that measures taller than its estimate does not leave the reader behind for the next one", async ({ page }) => {
      await boot(page, motion);
      const tall = freshId();
      await arrive(page, { id: tall, content: TALL, link_preview: PREVIEW });
      await expect(page.getByTestId(`message-${tall}`).getByText(PREVIEW.title)).toBeVisible();
      await settle(page);
      // No reader action in between: the next message must still be followed.
      const next = freshId();
      await arrive(page, { id: next });
      await expectFollowed(page, next);
    });

    test("three messages in quick succession all follow", async ({ page }) => {
      await boot(page, motion);
      const a = freshId();
      const b = freshId();
      const c = freshId();
      await arrive(page, { id: a, content: TALL, link_preview: PREVIEW });
      await page.waitForTimeout(30);
      await arrive(page, { id: b, content: TALL });
      await page.waitForTimeout(30);
      await arrive(page, { id: c });
      await expectFollowed(page, c);
    });

    test("a late reaction pill on the newest row, then a message: still follows", async ({ page }) => {
      await boot(page, motion);
      await react(page, NEWEST);
      await expect(page.getByTestId(`message-${NEWEST}`).getByTestId("reaction-pill")).toHaveCount(1);
      // The grown row keeps the reader pinned.
      expect(await settle(page)).toBeLessThan(2);
      const id = freshId();
      await arrive(page, { id });
      await expectFollowed(page, id);
    });

    test("a reaction lands while a follow is under way, then the next message still follows", async ({ page }) => {
      await boot(page, motion);
      const a = freshId();
      await arrive(page, { id: a, content: TALL, link_preview: PREVIEW });
      await expect(page.getByTestId(`message-${a}`)).toBeVisible();
      await react(page, a);
      await expect(page.getByTestId(`message-${a}`).getByTestId("reaction-pill")).toHaveCount(1);
      expect(await settle(page)).toBeLessThan(2);
      const b = freshId();
      await arrive(page, { id: b });
      await expectFollowed(page, b);
    });

    test("a reader a row or so above the end still counts as at the bottom", async ({ page }) => {
      await boot(page, motion);
      const list = page.getByTestId("message-list");
      await list.hover();
      // Just past one row estimate (3.25rem), well inside "near the end".
      await page.mouse.wheel(0, -70);
      const before = await settle(page);
      expect(before).toBeGreaterThan(52);
      expect(before).toBeLessThan(120);
      const id = freshId();
      await arrive(page, { id });
      await expectFollowed(page, id);
    });

    test("scrolled up, nothing moves and the new-messages button counts", async ({ page }) => {
      await boot(page, motion);
      const list = page.getByTestId("message-list");
      await list.hover();
      for (let i = 0; i < 6; i++) {
        await page.mouse.wheel(0, -500);
        await page.waitForTimeout(60);
      }
      await settle(page);
      const top = await list.evaluate((el) => el.scrollTop);
      const a = freshId();
      const b = freshId();
      await arrive(page, { id: a, content: TALL, link_preview: PREVIEW });
      await arrive(page, { id: b });
      await expect(page.getByTestId("new-messages-button")).toHaveText("2 new messages");
      await settle(page);
      expect(Math.abs((await list.evaluate((el) => el.scrollTop)) - top)).toBeLessThan(1);
      await expect(page.getByTestId(`message-${b}`)).not.toBeInViewport();
      // A late reaction far below does not drag the reader either.
      await react(page, a);
      await page.waitForTimeout(300);
      await settle(page);
      expect(Math.abs((await list.evaluate((el) => el.scrollTop)) - top)).toBeLessThan(1);

      // The button sits wholly inside the log, clear of the composer, so it can be clicked.
      await expect(page.getByTestId("new-messages-button")).toBeInViewport({ ratio: 1 });
      await page.getByTestId("new-messages-button").click();
      await expectFollowed(page, b);
      // Back at the bottom, following resumes.
      const c = freshId();
      await arrive(page, { id: c });
      await expectFollowed(page, c);
    });
  });
}
