#!/usr/bin/env node
// Secret channels (#2555) in the real app, three clients against one backend built from the
// branch: A makes a group with B and C, then a secret channel with B only. B reads A's message
// there; C, in the group but not the channel, never sees it. A adds C from the channel's member
// page; C then sees it and reads a message sent after joining. B leaves and the channel is gone
// from B's sidebar. Needs the backend fixtures (e2e/scripts/start-backend.sh), like
// two-client-channel.js, whose sign-up and invite steps this follows.

const fs = require("fs");
const path = require("path");
const h = require("./lib/harness");

const ARTIFACTS = path.join(__dirname, "artifacts");
const shot = h.makeShot(ARTIFACTS);
const TAG = "[two-client-secret-channel]";

const PIN = "1357";
const INVITE_TIMEOUT_MS = 120_000;
const VISIBLE_TIMEOUT_MS = 120_000;
const MESSAGE_TIMEOUT_MS = 180_000;
// How long a non-member is watched for a channel it must never see.
const ABSENT_WATCH_MS = 20_000;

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

async function signUp(browser, email, tag) {
  console.log(`${TAG} ${tag}: signing up ${email}`);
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
  const me = await h.invokeApp(browser, "get_session");
  console.log(`${TAG} ${tag}: reached app-ready`);
  return me.id;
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

async function openGroup(browser, groupName) {
  await goHome(browser);
  await h.clickTestId(browser, "menu-item-groups");
  await h.waitTestId(browser, "menu-item-create-group", 15000);
  await clickByPrefixText(browser, "group-option-", groupName);
  await h.waitTestId(browser, "menu-item-members", 20000);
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

async function acceptInvite(browser, tag) {
  const end = Date.now() + INVITE_TIMEOUT_MS;
  while (Date.now() < end) {
    await goHome(browser);
    await h.clickTestId(browser, "menu-item-invites");
    await h.waitTestId(browser, "invites-page", 15000);
    if (await h.presentSelector(browser, '[data-testid^="accept-invite-"]')) {
      await h.clickSelector(browser, '[data-testid^="accept-invite-"]');
      await h.sleep(3000);
      return;
    }
    console.log(`${TAG} ${tag}: no invite yet, waiting…`);
    await h.sleep(6000);
  }
  throw new Error(`${tag}: group invite never appeared`);
}

// Whether the group page lists a channel named `channelName` (it shows only channels one may see).
async function groupListsChannel(browser, groupName, channelName) {
  await openGroup(browser, groupName);
  return prefixTextPresent(browser, "channel-option-", channelName);
}

async function waitChannelListed(browser, groupName, channelName, tag) {
  const end = Date.now() + VISIBLE_TIMEOUT_MS;
  while (Date.now() < end) {
    if (await groupListsChannel(browser, groupName, channelName).catch(() => false)) {
      return;
    }
    console.log(`${TAG} ${tag}: "${channelName}" not listed yet, waiting…`);
    await h.sleep(6000);
  }
  throw new Error(`${tag}: "${channelName}" never appeared`);
}

async function openChannel(browser, groupName, channelName) {
  await openGroup(browser, groupName);
  await clickByPrefixText(browser, "channel-option-", channelName);
  await h.waitTestId(browser, "message-form", 20000);
}

async function messageVisible(browser, token) {
  return browser.execute((tok) => {
    for (const n of document.querySelectorAll('[data-testid="message-content"]')) {
      if ((n.textContent || "").includes(tok)) { return true; }
    }
    return false;
  }, token);
}

async function waitForMessage(browser, groupName, channelName, token, tag) {
  const end = Date.now() + MESSAGE_TIMEOUT_MS;
  while (Date.now() < end) {
    if (await messageVisible(browser, token)) {
      return;
    }
    await openChannel(browser, groupName, channelName).catch(() => {});
    await h.sleep(6000);
  }
  throw new Error(`${tag}: message "${token}" never arrived`);
}

async function send(browser, text) {
  await h.setComposerText(browser, text);
  await h.clickTestId(browser, "message-send-button");
}

// C must not see the channel: watched for a while, not just once.
async function assertNeverListed(browser, groupName, channelName, tag) {
  const end = Date.now() + ABSENT_WATCH_MS;
  while (Date.now() < end) {
    if (await groupListsChannel(browser, groupName, channelName)) {
      throw new Error(`${tag}: sees the secret channel "${channelName}" it is not in`);
    }
    await h.sleep(5000);
  }
}

async function main() {
  h.reap();
  const devEnv = h.readEnvFile(".env.development");
  const turso = h.tursoEnv();
  const deliveryUrl = process.env.POLLIS_DELIVERY_URL;
  if (!deliveryUrl) {
    throw new Error("POLLIS_DELIVERY_URL is not set — run e2e/scripts/start-backend.sh first. See e2e/README.md.");
  }

  const children = [];
  const clients = [];
  const stop = (c) => { try { c && c.kill("SIGKILL"); } catch (_) {} };
  const vite = h.spawnVite(devEnv);
  children.push(vite);

  const stamp = Date.now();
  const email = (who) => `e2e_sc_${who}_${stamp}@pollis.test`;
  const groupName = `grp${stamp}`;
  const channelName = `secret${stamp}`;
  const first = `first-${stamp}`;
  const second = `second-${stamp}`;

  let code = 1;
  const named = {};
  try {
    await h.waitViteReady();
    for (const [index, who] of ["A", "B", "C"].entries()) {
      const client = await h.startClient({
        index, label: who,
        appEnv: appEnvFor(devEnv, turso, deliveryUrl, path.join(__dirname, `.tmp-data-sc-${who.toLowerCase()}`)),
      });
      clients.push(client);
      named[who] = client;
    }
    const [A, B, C] = [named.A.browser, named.B.browser, named.C.browser];

    await signUp(A, email("a"), "A");
    const bId = await signUp(B, email("b"), "B");
    const cId = await signUp(C, email("c"), "C");

    await createGroup(A, groupName);
    await inviteMember(A, email("b"));
    await inviteMember(A, email("c"));
    await acceptInvite(B, "B");
    await acceptInvite(C, "C");

    // A: a secret channel with B only.
    await openGroup(A, groupName);
    await h.clickTestId(A, "menu-item-create-channel");
    await h.waitTestId(A, "create-channel-page", 20000);
    await h.setSelectorValue(A, "#create-channel-name", channelName);
    await h.clickTestId(A, "create-channel-visibility-secret");
    await h.waitTestId(A, `create-channel-member-picker-option-${bId}`, 30000);
    await h.clickTestId(A, `create-channel-member-picker-option-${bId}`);
    await shot(A, "two-client-secret-A-create.png");
    await h.clickTestId(A, "create-channel-submit-button");
    await h.waitTestId(A, "message-form", 60000);
    await h.waitTestId(A, "channel-header-secret", 10000);
    await shot(A, "two-client-secret-A-channel.png");

    // B sees it with its lock and reads A's message.
    await waitChannelListed(B, groupName, channelName, "B");
    await openChannel(B, groupName, channelName);
    await h.waitTestId(B, "channel-header-secret", 10000);
    await openChannel(A, groupName, channelName);
    await send(A, `hello ${first}`);
    await waitForMessage(B, groupName, channelName, first, "B");
    await shot(B, "two-client-secret-B-received.png");
    console.log(`${TAG} B read A's message in the secret channel`);

    // C is in the group but not the channel: it never appears.
    await assertNeverListed(C, groupName, channelName, "C");
    await shot(C, "two-client-secret-C-not-listed.png");
    console.log(`${TAG} C does not see the secret channel`);

    // A adds C from the member page; C sees it and reads what is sent after.
    await openChannel(A, groupName, channelName);
    await h.clickTestId(A, "secret-channel-members-trigger");
    await h.waitTestId(A, "secret-members-page", 20000);
    await h.clickTestId(A, "secret-members-add");
    await h.waitTestId(A, `secret-add-picker-option-${cId}`, 30000);
    await h.clickTestId(A, `secret-add-picker-option-${cId}`);
    await h.clickTestId(A, "secret-add-submit");
    await h.waitTestId(A, `secret-member-${cId}`, 60000);
    await shot(A, "two-client-secret-A-members.png");
    await waitChannelListed(C, groupName, channelName, "C");
    await openChannel(A, groupName, channelName);
    await send(A, `hello again ${second}`);
    await waitForMessage(C, groupName, channelName, second, "C");
    await shot(C, "two-client-secret-C-received.png");
    console.log(`${TAG} C, once added, read the next message`);

    // B leaves: back on the group page, and the channel is gone from B's list.
    await openChannel(B, groupName, channelName);
    await h.clickTestId(B, "secret-channel-members-trigger");
    await h.waitTestId(B, "secret-members-page", 20000);
    await h.clickTestId(B, "secret-leave-button");
    await h.clickTestId(B, "secret-leave-confirm-button");
    await h.waitTestId(B, "menu-item-members", 30000);
    if (await groupListsChannel(B, groupName, channelName)) {
      throw new Error("B: still sees the channel after leaving");
    }
    await shot(B, "two-client-secret-B-left.png");
    console.log(`${TAG} SUCCESS`);
    code = 0;
  } catch (err) {
    console.error(`${TAG} FAILED:`, err.message);
    for (const [who, client] of Object.entries(named)) {
      if (client && client.browser) {
        await dumpClient(client.browser, who);
      }
    }
  } finally {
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
  console.error(`${TAG} ${tag} on-screen testids:`, [...new Set(ids)].join(", "));
}

main().catch((e) => { console.error(`${TAG} fatal:`, e); h.reap(); process.exit(1); });
