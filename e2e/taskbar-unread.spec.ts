// The unread indicator on the app icon, per platform (#2262): macOS badges the Dock, Windows swaps
// the taskbar icon to the red-dot copy, Linux does both (docks with the Unity launcher API read the
// count; Cinnamon/MATE/Xfce panels draw the window icon). A read clears it everywhere.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const DM_ID = "dm_bob";

const PRELOAD = {
  session: ME,
  profile: { id: ME.id, username: ME.username },
  groups: [],
  channels: {},
  dmChannels: [
    {
      id: DM_ID,
      created_by: "u_bob",
      created_at: "2026-01-01T00:00:00Z",
      members: [
        { user_id: ME.id, username: "mia", added_by: ME.id, added_at: "" },
        { user_id: "u_bob", username: "bob", added_by: ME.id, added_at: "" },
      ],
    },
  ],
  messages: {
    [DM_ID]: [
      {
        id: "m_unread",
        conversation_id: DM_ID,
        sender_id: "u_bob",
        sender_username: "bob",
        content: "are you around?",
        sent_at: "2026-01-01T00:00:01Z",
      },
    ],
  },
  // No read cursor: the message above is unread on launch.
  readCursors: {},
};

const PLATFORMS = {
  mac: {
    userAgent:
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)",
    platform: "MacIntel",
  },
  windows: {
    userAgent:
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
    platform: "Win32",
  },
  // WebKitGTK's own user agent.
  linux: {
    userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)",
    platform: "Linux x86_64",
  },
} as const;

type Chrome = { badge: number | null; iconBytes: number | null };

function chrome(page: Page): Promise<Chrome> {
  return page.evaluate(() => ({ ...(window as unknown as { __tauriWindowChrome: Chrome }).__tauriWindowChrome }));
}

async function iconSizes(page: Page): Promise<{ plain: number; unread: number }> {
  return page.evaluate(async () => {
    const size = async (url: string) => (await (await fetch(url)).arrayBuffer()).byteLength;
    return { plain: await size("/taskbar-icon-default.png"), unread: await size("/taskbar-icon-notification.png") };
  });
}

async function boot(page: Page, platform: keyof typeof PLATFORMS) {
  await page.addInitScript((p) => {
    Object.defineProperty(Navigator.prototype, "platform", { get: () => p });
  }, PLATFORMS[platform].platform);
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, PRELOAD);
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await expect(page.getByTestId("status-bar-dms-unread")).toHaveText("1");
}

// Another device reads the message; the DS nudge brings the read here (as in cross-device-unread).
async function readElsewhere(page: Page) {
  await page.evaluate((dm) => {
    const w = window as unknown as {
      __tauriMock: { readElsewhere: Record<string, string> };
      __emitRealtimeEvent: (event: unknown) => number;
    };
    w.__tauriMock.readElsewhere = { [dm]: "m_unread" };
    w.__emitRealtimeEvent({ type: "read_cursors_changed" });
  }, DM_ID);
  await expect(page.getByTestId("status-bar-dms-unread")).toHaveText("");
}

test.describe("Linux", () => {
  test.use({ userAgent: PLATFORMS.linux.userAgent });

  test("unread sets the launcher count and the red-dot window icon; a read clears both", async ({ page }) => {
    await boot(page, "linux");
    const sizes = await iconSizes(page);
    expect(sizes.plain).not.toBe(sizes.unread);
    await expect.poll(() => chrome(page)).toEqual({ badge: 1, iconBytes: sizes.unread });

    await readElsewhere(page);
    await expect.poll(() => chrome(page)).toEqual({ badge: null, iconBytes: sizes.plain });
  });
});

test.describe("Windows", () => {
  test.use({ userAgent: PLATFORMS.windows.userAgent });

  test("unread swaps the taskbar icon only; a read swaps it back", async ({ page }) => {
    await boot(page, "windows");
    const sizes = await iconSizes(page);
    await expect.poll(() => chrome(page)).toEqual({ badge: null, iconBytes: sizes.unread });

    await readElsewhere(page);
    await expect.poll(() => chrome(page)).toEqual({ badge: null, iconBytes: sizes.plain });
  });
});

test.describe("macOS", () => {
  test.use({ userAgent: PLATFORMS.mac.userAgent });

  test("unread badges the Dock and leaves the icon alone; a read clears the badge", async ({ page }) => {
    await boot(page, "mac");
    await expect.poll(() => chrome(page)).toEqual({ badge: 1, iconBytes: null });

    await readElsewhere(page);
    await expect.poll(() => chrome(page)).toEqual({ badge: null, iconBytes: null });
  });
});
