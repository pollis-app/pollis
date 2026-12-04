#!/usr/bin/env node
// #2262: the unread indicator on the Linux panel/taskbar icon, in the real app.
// X11 (default): the renderer's own badge sync (`syncUnreadBadge` in useBadge.ts) swaps the
// window icon, so the window's _NET_WM_ICON — what Cinnamon/MATE/Xfce panel buttons draw — gains
// the red dot while anything is unread and loses it at zero. Read with xprop off the Xvfb display.
// TASKBAR_ICON_BACKEND=wayland: the same calls under a headless Weston, where the compositor takes
// the icon from the .desktop file, must be harmless: they settle, nothing throws, the page lives.
// No DS or Turso needed: it runs on the first screen the renderer shows (the login screen, or the
// update-required screen when the baked-in version is below the live client policy).

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const dotenv = require("dotenv");
const { remote } = require("webdriverio");
const h = require("./lib/harness");

const ARTIFACTS = path.join(__dirname, "artifacts");
const shot = h.makeShot(ARTIFACTS);
const BACKEND = process.env.TASKBAR_ICON_BACKEND === "wayland" ? "wayland" : "x11";
const TAG = `[taskbar-icon-${BACKEND}]`;
const WAYLAND_SOCKET = "pollis-e2e-wayland";
const FIRST_SCREENS = ["auth-screen", "client-blocked-screen"];

const REQUIRED_PLACEHOLDERS = {
  R2_S3_ENDPOINT: "https://placeholder.invalid",
  R2_PUBLIC_URL: "https://placeholder.invalid",
};

// scripts/gen-icons.sh draws the dot at (192,64) on the 256px icon, in #E5484D.
const DOT = { x: 192 / 256, y: 64 / 256 };

function readDevEnv() {
  try {
    return dotenv.parse(fs.readFileSync(path.join(h.ROOT, ".env.development")));
  } catch {
    return {};
  }
}

function within(ms, promise, what) {
  return Promise.race([
    promise,
    new Promise((_, reject) => setTimeout(() => reject(new Error(`${what}: no answer in ${ms} ms`)), ms)),
  ]);
}

// Runs the renderer's own badge sync, loaded from the Vite dev server the app is pointed at.
async function syncBadge(browser, total) {
  const res = await within(
    20000,
    browser.executeAsync((n, done) => {
      import("/src/hooks/useBadge.ts")
        .then((m) => m.syncUnreadBadge(n))
        .then(
          () => done({ ok: true }),
          (e) => done({ ok: false, e: String(e) }),
        );
    }, total),
    `syncUnreadBadge(${total})`,
  );
  if (!res.ok) {
    throw new Error(`syncUnreadBadge(${total}) rejected: ${res.e}`);
  }
}

// Each half on its own, through the bridge, so a refusal is reported rather than swallowed.
async function bridgeCalls(browser) {
  return within(
    20000,
    browser.executeAsync((done) => {
      Promise.all([import("/src/bridge.ts"), import("/src/utils/unreadBadge.ts")]).then(async ([b, u]) => {
        const out = {};
        const win = b.getCurrentWindow();
        try {
          await win.setBadgeCount(2);
          await win.setBadgeCount(undefined);
          out.badge = "ok";
        } catch (e) {
          out.badge = `rejected: ${String(e)}`;
        }
        try {
          const bytes = new Uint8Array(await (await fetch(u.TASKBAR_ICON_UNREAD)).arrayBuffer());
          await win.setIcon(await b.Image.fromBytes(bytes));
          out.icon = "ok";
        } catch (e) {
          out.icon = `rejected: ${String(e)}`;
        }
        done(out);
      });
    }),
    "bridge setBadgeCount/setIcon",
  );
}

// The X11 windows titled "Pollis" (GTK may make more than one; the toplevel carries the icon).
function pollisWindows() {
  const tree = spawnSync("xwininfo", ["-root", "-tree"], { encoding: "utf8" });
  if (tree.status !== 0) {
    throw new Error(`xwininfo failed: ${tree.stderr}`);
  }
  return [...tree.stdout.matchAll(/^\s*(0x[0-9a-f]+) "Pollis"/gim)].map((m) => m[1]);
}

// _NET_WM_ICON as [{ w, h, argb[] }], or null when the window has none.
function wmIcons(id) {
  const out = spawnSync("xprop", ["-id", id, "-notype", "-f", "_NET_WM_ICON", "32c", "_NET_WM_ICON"], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  const eq = out.stdout.indexOf("=");
  if (out.status !== 0 || eq < 0) {
    return null;
  }
  const nums = out.stdout.slice(eq + 1).split(",").map((s) => Number(s.trim()));
  const icons = [];
  for (let i = 0; i + 2 <= nums.length; ) {
    const w = nums[i];
    const hgt = nums[i + 1];
    if (!w || !hgt) {
      break;
    }
    icons.push({ w, h: hgt, argb: nums.slice(i + 2, i + 2 + w * hgt) });
    i += 2 + w * hgt;
  }
  return icons.length ? icons : null;
}

function currentIcons() {
  for (const id of pollisWindows()) {
    const icons = wmIcons(id);
    if (icons) {
      return { id, icons };
    }
  }
  throw new Error("no Pollis window with a _NET_WM_ICON");
}

function hasDot(icon) {
  const x = Math.min(icon.w - 1, Math.round(DOT.x * icon.w));
  const y = Math.min(icon.h - 1, Math.round(DOT.y * icon.h));
  const p = icon.argb[y * icon.w + x] >>> 0;
  const a = p >>> 24;
  const r = (p >>> 16) & 0xff;
  const g = (p >>> 8) & 0xff;
  const b = p & 0xff;
  return a > 200 && r > 180 && g < 120 && b < 120;
}

function describe({ id, icons }) {
  return `${id}: ${icons.map((i) => `${i.w}x${i.h}${hasDot(i) ? "+dot" : ""}`).join(", ")}`;
}

async function waitIcons(predicate, label) {
  const deadline = Date.now() + 10000;
  let last = null;
  while (Date.now() < deadline) {
    try {
      last = currentIcons();
      if (predicate(last.icons)) {
        console.log(`${TAG} ${label}: ${describe(last)}`);
        return last;
      }
    } catch (err) {
      last = err;
    }
    await h.sleep(250);
  }
  throw new Error(`${label}: timed out; last ${last instanceof Error ? last.message : describe(last)}`);
}

// Either first screen proves the renderer (and with it the badge sync) is live.
async function waitFirstScreen(browser) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    for (const id of FIRST_SCREENS) {
      if (await h.present(browser, id)) {
        return id;
      }
    }
    await h.sleep(500);
  }
  throw new Error(`none of ${FIRST_SCREENS.join(", ")} appeared`);
}

function startWeston() {
  let runtime = process.env.XDG_RUNTIME_DIR;
  if (!runtime || !fs.existsSync(runtime)) {
    runtime = fs.mkdtempSync(path.join(os.tmpdir(), "pollis-xdg-"));
    fs.chmodSync(runtime, 0o700);
  }
  const weston = spawn("weston", ["--backend=headless", `--socket=${WAYLAND_SOCKET}`, "--idle-time=0"], {
    env: { ...process.env, XDG_RUNTIME_DIR: runtime },
    stdio: ["ignore", "inherit", "inherit"],
  });
  return { weston, runtime };
}

async function waitWaylandSocket(runtime) {
  const sock = path.join(runtime, WAYLAND_SOCKET);
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    if (fs.existsSync(sock)) {
      return;
    }
    await h.sleep(200);
  }
  throw new Error(`weston socket ${sock} never appeared`);
}

async function main() {
  h.reap();
  const devEnv = readDevEnv();
  const children = [];
  const stop = (c) => { try { c && c.kill("SIGKILL"); } catch (_) {} };

  const appEnv = { ...process.env, ...REQUIRED_PLACEHOLDERS, ...devEnv,
    POLLIS_DATA_DIR: path.join(__dirname, `.tmp-data-taskbar-icon-${BACKEND}`),
    WEBKIT_DISABLE_COMPOSITING_MODE: "1" };
  let runtime = null;
  if (BACKEND === "wayland") {
    const w = startWeston();
    children.push(w.weston);
    runtime = w.runtime;
    Object.assign(appEnv, { GDK_BACKEND: "wayland", WAYLAND_DISPLAY: WAYLAND_SOCKET, XDG_RUNTIME_DIR: runtime });
    delete appEnv.DISPLAY;
  } else {
    appEnv.GDK_BACKEND = "x11";
    delete appEnv.WAYLAND_DISPLAY;
  }
  fs.rmSync(appEnv.POLLIS_DATA_DIR, { recursive: true, force: true });
  fs.mkdirSync(appEnv.POLLIS_DATA_DIR, { recursive: true });

  const vite = h.spawnVite(devEnv);
  children.push(vite);

  let tauriDriver;
  let browser;
  let code = 1;
  try {
    if (runtime) {
      await waitWaylandSocket(runtime);
    }
    await h.waitViteReady();

    tauriDriver = spawn(h.TAURI_DRIVER, ["--port", "4444"], {
      stdio: ["ignore", "inherit", "inherit"], env: appEnv,
    });
    await h.waitPort(4444, "127.0.0.1", 15000);

    browser = await remote({
      hostname: "127.0.0.1", port: 4444, path: "/",
      capabilities: { "tauri:options": { application: h.APP_BIN } },
      logLevel: "error",
      connectionRetryTimeout: 45000,
      connectionRetryCount: 1,
    });
    await h.sleep(6000);
    const screen = await waitFirstScreen(browser);
    console.log(`${TAG} renderer up on ${screen}`);

    const env = await browser.execute(() => [navigator.platform, navigator.userAgent]);
    console.log(`${TAG} webview platform: ${env[0]} | ${env[1]}`);

    if (BACKEND === "x11") {
      const before = currentIcons();
      console.log(`${TAG} launch icon: ${describe(before)}`);

      await syncBadge(browser, 3);
      await waitIcons((icons) => icons.every(hasDot), "unread icon");

      await syncBadge(browser, 0);
      await waitIcons((icons) => icons.every((i) => !hasDot(i)), "read icon");

      // Back and forth again, so neither state is a leftover of launch.
      await syncBadge(browser, 1);
      await waitIcons((icons) => icons.every(hasDot), "unread icon again");
      await syncBadge(browser, 0);
      await waitIcons((icons) => icons.every((i) => !hasDot(i)), "read icon again");
    }

    const calls = await bridgeCalls(browser);
    console.log(`${TAG} setBadgeCount: ${calls.badge}; setIcon: ${calls.icon}`);
    if (calls.icon !== "ok") {
      throw new Error(`setIcon on ${BACKEND}: ${calls.icon}`);
    }
    await syncBadge(browser, 5);
    await syncBadge(browser, 0);

    // The page is still alive and still on the same screen.
    await h.waitTestId(browser, screen, 5000);
    await shot(browser, `taskbar-icon-${BACKEND}.png`);
    console.log(`${TAG} SUCCESS`);
    code = 0;
  } catch (err) {
    console.error(`${TAG} FAILED:`, err.message);
    if (browser) {
      await h.dumpFailure(browser, ARTIFACTS, shot);
    }
  } finally {
    if (browser) {
      await browser.deleteSession().catch(() => {});
    }
    stop(tauriDriver);
    for (const c of children) {
      stop(c);
    }
    h.reap();
  }
  process.exit(code);
}

main().catch((e) => { console.error(`${TAG} fatal:`, e); h.reap(); process.exit(1); });
