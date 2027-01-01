#!/usr/bin/env node
// The Linux window keeps its content when only part of it repaints, and keeps its rounded corners.
// WebKitGTK 2.54 dropped everything outside the damaged area of a transparent webview with
// compositing off; `src-tauri/src/linux_corners.rs` avoids that. WebDriver's own screenshots are
// drawn afresh and cannot show it, so this reads the window's pixels off the X display.
// Run it under xvfb-run; needs ImageMagick. No DS or Turso.

const fs = require("fs");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const { remote } = require("webdriverio");
const h = require("./lib/harness");

const ARTIFACTS = path.join(__dirname, "artifacts");
const SHOT = path.join(ARTIFACTS, "window-repaint-linux.png");
const TAG = "[window-repaint-linux]";
const PAGE = [192, 16, 64];

function run(cmd, args) {
  const out = spawnSync(cmd, args, { encoding: "utf8" });
  if (out.status !== 0) {
    throw new Error(`${cmd} failed: ${out.stderr || out.error}`);
  }
  return out.stdout;
}

function pixel(x, y) {
  const spec = `%[fx:round(255*p{${x},${y}}.r)] %[fx:round(255*p{${x},${y}}.g)] %[fx:round(255*p{${x},${y}}.b)] %[fx:round(255*p{${x},${y}}.a)]`;
  const [r, g, b, a] = run("convert", [SHOT, "-format", spec, "info:"]).trim().split(" ").map(Number);
  return { rgb: [r, g, b], a };
}

const isPage = (p) => p.a > 250 && p.rgb.every((c, i) => Math.abs(c - PAGE[i]) < 12);

async function main() {
  h.reap();
  fs.mkdirSync(ARTIFACTS, { recursive: true });
  const devEnv = h.readEnvFile(".env.development");
  const appEnv = { R2_S3_ENDPOINT: "https://placeholder.invalid", R2_PUBLIC_URL: "https://placeholder.invalid",
    ...process.env, ...devEnv, GDK_BACKEND: "x11",
    POLLIS_DATA_DIR: path.join(__dirname, ".tmp-data-window-repaint") };
  delete appEnv.WAYLAND_DISPLAY;
  // The shipped default is what is under test.
  delete appEnv.POLLIS_ENABLE_COMPOSITING;
  fs.rmSync(appEnv.POLLIS_DATA_DIR, { recursive: true, force: true });
  fs.mkdirSync(appEnv.POLLIS_DATA_DIR, { recursive: true });

  const vite = h.spawnVite(devEnv);
  let driver;
  let browser;
  let code = 1;
  try {
    await h.waitViteReady();
    driver = spawn(h.TAURI_DRIVER, ["--port", "4444"], { stdio: ["ignore", "inherit", "inherit"], env: appEnv });
    await h.waitPort(4444, "127.0.0.1", 15000);
    browser = await remote({
      hostname: "127.0.0.1", port: 4444, path: "/",
      capabilities: { "tauri:options": { application: process.env.POLLIS_APP_BIN || h.APP_BIN } },
      logLevel: "error", connectionRetryTimeout: 45000, connectionRetryCount: 1,
    });
    await h.sleep(5000);

    // A flat page with one small box that keeps changing, so only the box is ever damaged.
    await browser.execute((rgb) => {
      const root = document.getElementById("root");
      const cover = document.createElement("div");
      cover.style.cssText = `position:fixed;inset:0;z-index:99999;border-radius:10px;background:rgb(${rgb})`;
      const box = document.createElement("div");
      box.style.cssText = "position:absolute;left:100px;top:100px;width:120px;height:40px";
      cover.appendChild(box);
      root.appendChild(cover);
      let n = 0;
      setInterval(() => { box.style.background = n++ % 2 ? "#00f" : "#0f0"; }, 150);
    }, PAGE);
    await h.sleep(2500);

    // No window manager or compositor here, so the window's place on the root is its own.
    const win = await browser.execute(() => ({ x: window.screenX, y: window.screenY, w: window.innerWidth, h: window.innerHeight }));
    run("import", ["-window", "root", SHOT]);
    const inside = [[win.w / 2, win.h / 2], [40, 40], [win.w - 40, win.h - 40]].map(([x, y]) => pixel(win.x + Math.round(x), win.y + Math.round(y)));
    const corners = [[0, 0], [win.w - 1, 0], [0, win.h - 1], [win.w - 1, win.h - 1]].map(([x, y]) => pixel(win.x + x, win.y + y));
    console.log(`${TAG} ${win.w}x${win.h}+${win.x}+${win.y} inside ${JSON.stringify(inside)} corners ${JSON.stringify(corners)}`);
    if (!inside.every(isPage)) {
      throw new Error("the window lost the content outside the repainted box");
    }
    if (corners.some(isPage)) {
      throw new Error("the window's corners are not rounded");
    }
    console.log(`${TAG} SUCCESS`);
    code = 0;
  } catch (err) {
    console.error(`${TAG} FAILED:`, err.message);
  } finally {
    if (browser) {
      await browser.deleteSession().catch(() => {});
    }
    for (const c of [driver, vite]) {
      if (c) {
        c.kill("SIGKILL");
      }
    }
    h.reap();
  }
  process.exit(code);
}

main().catch((e) => { console.error(`${TAG} fatal:`, e); h.reap(); process.exit(1); });
