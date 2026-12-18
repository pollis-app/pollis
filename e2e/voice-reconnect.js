#!/usr/bin/env node
// Two clients in a voice channel survive an SFU outage longer than the LiveKit SDK's own
// retry window: the session re-mints a token and reconnects in place (no leave, no join CTA),
// and both clients see each other again once the SFU is back.
//
// Needs the lab's LiveKit container (e2e/scripts/start-livekit.sh); the outage is
// `docker stop` / `docker start` of that container.

const fs = require("fs");
const path = require("path");
const { execSync } = require("child_process");
const h = require("./lib/harness");

const ARTIFACTS = path.join(__dirname, "artifacts");
const shot = h.makeShot(ARTIFACTS);

const PIN = "1357";
const INVITE_TIMEOUT_MS = 120_000;
const GROUP_VISIBLE_TIMEOUT_MS = 90_000;
const JOIN_TIMEOUT_MS = 60_000;
const CONVERGE_TIMEOUT_MS = 120_000;
// The SDK gives up after ~45 s of jittered backoff; longer than that forces the
// in-session re-mint path in pollis-core (`run_room_task` → `reconnect_session`).
const OUTAGE_MS = parseInt(process.env.VOICE_RECONNECT_OUTAGE_MS || "75000", 10);
const RECOVER_TIMEOUT_MS = 150_000;
const LIVEKIT_CONTAINER = process.env.LIVEKIT_CONTAINER || "pollis-e2e-livekit";

function appEnvFor(devEnv, turso, deliveryUrl, dataDir) {
  fs.rmSync(dataDir, { recursive: true, force: true });
  fs.mkdirSync(dataDir, { recursive: true });
  return {
    ...devEnv, ...process.env,
    TURSO_URL: turso.TURSO_URL, TURSO_TOKEN: turso.TURSO_TOKEN,
    POLLIS_DELIVERY_URL: deliveryUrl,
    POLLIS_DATA_DIR: dataDir,
    LOG_DB_URL: "", LOG_DB_TOKEN: "", LOG_DB_ADMIN_TOKEN: "",
    WEBKIT_DISABLE_COMPOSITING_MODE: "1", GDK_BACKEND: "x11",
  };
}


// One channel kind (#2557): opening a channel shows its messages; the call is joined on purpose,
// from the channel's call bar while one runs, else its header's "Start a call" (or the stage's
// Join, after a leave).
async function startOrJoinCall(browser) {
  for (const id of ["channel-call-join", "voice-join-cta", "channel-start-call"]) {
    if (await h.presentSelector(browser, `[data-testid="${id}"]`)) {
      await h.clickTestId(browser, id);
      return;
    }
  }
  throw new Error("no way to start or join the channel's call is on screen");
}

async function signUp(browser, email, tag) {
  console.log(`[voice-reconnect] ${tag}: signing up ${email}`);
  await h.waitTestId(browser, "auth-screen", 30000);
  await h.setTestIdValue(browser, "email-input", email);
  await h.clickTestId(browser, "send-otp-button");
  await h.waitTestId(browser, "otp-form-container", 20000);
  await h.typeCode(browser, "000000");
  await h.waitTestId(browser, "save-secret-key-warning-screen", 45000);
  await h.clickTestId(browser, "save-secret-key-acknowledge-button");
  await h.waitTestId(browser, "save-secret-key-screen");
  const secretKey = (await (await browser.$('[data-testid="secret-key-display"]')).getText()).trim();
  if (!secretKey) {
    throw new Error(`${tag}: secret key display was empty`);
  }
  await h.clickTestId(browser, "secret-key-saved-button");
  await h.waitTestId(browser, "save-secret-key-confirm-screen");
  await h.setTestIdValue(browser, "secret-key-confirm-input", secretKey);
  await h.clickTestId(browser, "confirm-secret-key-button");
  await h.waitTestId(browser, "pin-create-screen");
  await h.typeCode(browser, PIN);
  await h.typeCode(browser, PIN);
  await h.waitAppReadyAfterSignUp(browser, 60000);
  console.log(`[voice-reconnect] ${tag}: reached app-ready`);
}

async function clickByPrefixText(browser, prefix, text) {
  const ok = await browser.execute((pfx, needle) => {
    for (const el of document.querySelectorAll(`[data-testid^="${pfx}"]`)) {
      if ((el.textContent || "").includes(needle)) { el.click(); return true; }
    }
    return false;
  }, prefix, text);
  if (!ok) {
    throw new Error(`clickByPrefixText: no ${prefix}* containing "${text}"`);
  }
}

async function prefixTextPresent(browser, prefix, text) {
  return browser.execute((pfx, needle) => {
    for (const el of document.querySelectorAll(`[data-testid^="${pfx}"]`)) {
      if ((el.textContent || "").includes(needle)) { return true; }
    }
    return false;
  }, prefix, text);
}

async function goHome(browser) {
  const clicked = await browser.execute(() => {
    const trail = document.querySelector('[data-testid="breadcrumb-trail"]');
    const btn = trail && trail.querySelector("button");
    if (btn) { btn.click(); return true; }
    return false;
  });
  if (clicked) {
    await h.waitTestId(browser, "menu-item-groups", 15000);
  }
}

async function createGroup(browser, groupName) {
  await h.clickTestId(browser, "menu-item-groups");
  await h.clickTestId(browser, "menu-item-create-group");
  await h.waitTestId(browser, "create-group-page", 20000);
  await h.setSelectorValue(browser, "#create-group-name", groupName);
  await h.clickTestId(browser, "create-group-submit-button");
  await h.waitTestId(browser, "menu-item-create-channel", 30000);
}

async function inviteMember(browser, email) {
  await h.clickTestId(browser, "menu-item-invite-member");
  await h.waitTestId(browser, "invite-member-page", 20000);
  await h.setSelectorValue(browser, "#invite-username", email);
  await h.clickTestId(browser, "send-invite-button");
  await h.waitTestId(browser, "invite-sent-confirmation", 20000);
  await h.clickTestId(browser, "breadcrumb-back-button");
  await h.waitTestId(browser, "menu-item-create-channel", 20000);
}

async function createVoiceChannel(browser, channelName) {
  await h.clickTestId(browser, "menu-item-create-channel");
  await h.waitTestId(browser, "create-channel-page", 20000);
  await h.setSelectorValue(browser, "#create-channel-name", channelName);
  await h.clickTestId(browser, "create-channel-submit-button");
  await h.waitTestId(browser, "message-input", 30000);
}

async function acceptInvite(browser, timeoutMs) {
  const end = Date.now() + timeoutMs;
  let attempt = 0;
  while (Date.now() < end) {
    attempt++;
    await goHome(browser);
    await h.clickTestId(browser, "menu-item-invites");
    await h.waitTestId(browser, "invites-page", 15000);
    if (await h.presentSelector(browser, '[data-testid^="accept-invite-"]')) {
      await h.clickSelector(browser, '[data-testid^="accept-invite-"]');
      await h.sleep(3000);
      return;
    }
    const remaining = end - Date.now();
    console.log(`[voice-reconnect] B: no invite yet (attempt ${attempt}), waiting…`);
    await h.sleep(Math.min(remaining > 0 ? remaining : 0, attempt === 1 ? 4000 : 15000));
  }
  throw new Error("B: group invite never appeared");
}

async function openVoiceChannel(browser, groupName, channelName, groupTimeoutMs) {
  const end = Date.now() + groupTimeoutMs;
  while (Date.now() < end) {
    await goHome(browser);
    await h.clickTestId(browser, "menu-item-groups");
    await h.waitTestId(browser, "menu-item-create-group", 15000);
    if (await prefixTextPresent(browser, "group-option-", groupName)) {
      await clickByPrefixText(browser, "group-option-", groupName);
      await h.waitSelector(browser, '[data-testid^="channel-option-"]', 20000, "a channel row");
      await clickByPrefixText(browser, "channel-option-", channelName);
      await h.waitTestId(browser, "message-input", 20000);
      return;
    }
    console.log(`[voice-reconnect] group "${groupName}" not visible yet, waiting…`);
    await h.sleep(6000);
  }
  throw new Error(`group "${groupName}" never appeared`);
}

async function joinVoice(browser, tag) {
  await startOrJoinCall(browser);
  await h.waitTestId(browser, "voice-tray-leave", JOIN_TIMEOUT_MS);
  console.log(`[voice-reconnect] ${tag}: joined the voice channel`);
}

async function participantUserIds(browser) {
  return browser.execute(() => {
    const ids = new Set();
    for (const el of document.querySelectorAll('.vs-tile[data-testid^="voice-tile-"]')) {
      let id = (el.getAttribute("data-testid") || "").slice("voice-tile-".length);
      if (id.startsWith("voice-")) { id = id.slice("voice-".length); }
      const c = id.indexOf(":");
      ids.add(c === -1 ? id : id.slice(0, c));
    }
    return Array.from(ids);
  });
}

async function waitForParticipantCount(browser, tag, n, timeoutMs) {
  const end = Date.now() + timeoutMs;
  let last = -1;
  while (Date.now() < end) {
    const ids = await participantUserIds(browser).catch(() => []);
    if (ids.length !== last) {
      console.log(`[voice-reconnect] ${tag}: sees ${ids.length} participant(s)`);
      last = ids.length;
    }
    if (ids.length === n) {
      return;
    }
    await h.sleep(2000);
  }
  throw new Error(`${tag}: participant count never reached ${n} (last ${last})`);
}

// Samples whether the client ever fell back to the not-joined stage during the outage.
async function sawJoinCta(browser) {
  return h.present(browser, "voice-join-cta");
}

function docker(args) {
  execSync(`docker ${args}`, { stdio: ["ignore", "inherit", "inherit"] });
}

async function main() {
  h.reap();
  const devEnv = h.readEnvFile(".env.development");
  const turso = h.tursoEnv();
  const deliveryUrl = process.env.POLLIS_DELIVERY_URL;
  if (!deliveryUrl) {
    throw new Error("POLLIS_DELIVERY_URL is not set — run e2e/scripts/start-backend.sh first.");
  }
  if (!process.env.LIVEKIT_URL) {
    throw new Error("LIVEKIT_URL is not set — run e2e/scripts/start-livekit.sh first.");
  }

  const children = [];
  const clients = [];
  const stop = (c) => { try { c && c.kill("SIGKILL"); } catch (_) {} };

  const vite = h.spawnVite(devEnv);
  children.push(vite);

  const stamp = Date.now();
  const emailA = `e2e_vr_a_${stamp}@pollis.test`;
  const emailB = `e2e_vr_b_${stamp}@pollis.test`;
  const groupName = `vrgrp${stamp}`;
  const channelName = `vrchan${stamp}`;

  let code = 1;
  let A;
  let B;
  let sfuStopped = false;
  try {
    await h.waitViteReady();
    console.log(`[voice-reconnect] delivery ${deliveryUrl}, livekit ${process.env.LIVEKIT_URL}, outage ${OUTAGE_MS}ms`);

    A = await h.startClient({
      index: 0, label: "A",
      appEnv: appEnvFor(devEnv, turso, deliveryUrl, path.join(__dirname, ".tmp-data-vr-a")),
    });
    clients.push(A);
    B = await h.startClient({
      index: 1, label: "B",
      appEnv: appEnvFor(devEnv, turso, deliveryUrl, path.join(__dirname, ".tmp-data-vr-b")),
    });
    clients.push(B);

    await signUp(A.browser, emailA, "A");
    await signUp(B.browser, emailB, "B");

    await createGroup(A.browser, groupName);
    await inviteMember(A.browser, emailB);
    await createVoiceChannel(A.browser, channelName);
    await acceptInvite(B.browser, INVITE_TIMEOUT_MS);

    await openVoiceChannel(A.browser, groupName, channelName, GROUP_VISIBLE_TIMEOUT_MS);
    await joinVoice(A.browser, "A");
    await openVoiceChannel(B.browser, groupName, channelName, GROUP_VISIBLE_TIMEOUT_MS);
    await joinVoice(B.browser, "B");
    await waitForParticipantCount(A.browser, "A", 2, CONVERGE_TIMEOUT_MS);
    await waitForParticipantCount(B.browser, "B", 2, CONVERGE_TIMEOUT_MS);
    await shot(A.browser, "voice-reconnect-A-before.png");
    console.log("[voice-reconnect] both in the channel; stopping the SFU");

    docker(`stop ${LIVEKIT_CONTAINER}`);
    sfuStopped = true;
    const outageStart = Date.now();
    let droppedToIdle = false;
    while (Date.now() - outageStart < OUTAGE_MS) {
      if (await sawJoinCta(A.browser) || await sawJoinCta(B.browser)) {
        droppedToIdle = true;
        break;
      }
      await h.sleep(3000);
    }
    await shot(A.browser, "voice-reconnect-A-during.png");
    console.log(`[voice-reconnect] starting the SFU after ${Date.now() - outageStart}ms`);
    docker(`start ${LIVEKIT_CONTAINER}`);
    sfuStopped = false;
    if (droppedToIdle) {
      throw new Error("a client dropped to the join CTA during the outage instead of reconnecting in-session");
    }

    await waitForParticipantCount(A.browser, "A", 2, RECOVER_TIMEOUT_MS);
    await waitForParticipantCount(B.browser, "B", 2, RECOVER_TIMEOUT_MS);
    if (await sawJoinCta(A.browser) || await sawJoinCta(B.browser)) {
      throw new Error("a client shows the join CTA after the SFU came back");
    }
    await shot(A.browser, "voice-reconnect-A-after.png");
    await shot(B.browser, "voice-reconnect-B-after.png");
    console.log("[voice-reconnect] SUCCESS: both clients reconnected in-session and see each other");
    code = 0;
  } catch (err) {
    console.error("[voice-reconnect] FAILED:", err.message);
    if (A && A.browser) {
      await dumpClient(A.browser, "A");
    }
    if (B && B.browser) {
      await dumpClient(B.browser, "B");
    }
  } finally {
    if (sfuStopped) {
      try { docker(`start ${LIVEKIT_CONTAINER}`); } catch (_) {}
    }
    for (const c of clients) {
      if (c && c.browser) {
        await c.browser.deleteSession().catch(() => {});
      }
    }
    for (const c of clients) {
      stop(c && c.tauriDriver);
    }
    for (const c of children) {
      stop(c);
    }
    h.reap();
  }
  process.exit(code);
}

async function dumpClient(browser, tag) {
  await shot(browser, `${tag}-FAIL.png`).catch(() => {});
  const src = await browser.getPageSource().catch(() => "");
  fs.mkdirSync(ARTIFACTS, { recursive: true });
  fs.writeFileSync(path.join(ARTIFACTS, `${tag}-FAIL.html`), src);
  const ids = [...src.matchAll(/data-testid="([^"]+)"/g)].map((m) => m[1]);
  console.error(`[voice-reconnect] ${tag} on-screen testids:`, [...new Set(ids)].join(", "));
}

main().catch((e) => { console.error("[voice-reconnect] fatal:", e); h.reap(); process.exit(1); });
