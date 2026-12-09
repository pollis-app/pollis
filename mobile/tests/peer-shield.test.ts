/* The shield beside a peer in the DM list and member lists (#2481), and when its flags are re-read. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { flagsPredateNotice, peerShieldKind } from "../lib/peerShield.ts";

const here = import.meta.dirname;
const read = (rel: string) => readFileSync(join(here, rel), "utf8");

test("key changed overrides verified; neither draws nothing (desktop's rule)", () => {
  assert.equal(peerShieldKind({ verified: true, key_changed: true }), "changed");
  assert.equal(peerShieldKind({ verified: false, key_changed: true }), "changed");
  assert.equal(peerShieldKind({ verified: true, key_changed: false }), "verified");
  assert.equal(peerShieldKind({ verified: false, key_changed: false }), null);
  assert.equal(peerShieldKind(undefined), null);
});

test("a notice recorded after the flags were read means they predate a re-pin", () => {
  const readAt = Date.parse("2026-12-08T10:00:00.000Z");
  assert.equal(flagsPredateNotice(readAt, "2026-12-08T10:00:01.000Z"), true);
  assert.equal(flagsPredateNotice(readAt, "2026-12-08T09:59:59.000Z"), false);
  assert.equal(flagsPredateNotice(readAt, null), false);
  assert.equal(flagsPredateNotice(0, "2026-12-08T10:00:01.000Z"), false);
  assert.equal(flagsPredateNotice(readAt, "not a date"), false);
});

test("the DM list and every member list draw the shield from the shared map", () => {
  for (const screen of [
    "../app/(tabs)/direct.tsx",
    "../app/group/members.tsx",
    "../app/conversation/info.tsx",
    "../app/dm/info.tsx",
  ]) {
    const src = read(screen);
    assert.match(src, /usePeerVerificationMap\(\)/, `${screen} reads the flags`);
    assert.match(src, /<PeerShield\b/, `${screen} draws the shield`);
    assert.match(src, /peerShieldLabel\(/, `${screen} speaks the shield`);
  }
});

test("the shield is warning-toned for a changed key and accent for verified, from the theme", () => {
  const src = read("../components/PeerShield.tsx");
  assert.match(src, /shieldAlert[^\n]*semantic\.warning/);
  assert.match(src, /shieldCheck[^\n]*semantic\.accent/);
  assert.doesNotMatch(src, /["'`]#[0-9a-fA-F]{3,8}["'`]/);
});
