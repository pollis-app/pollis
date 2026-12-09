/* The soft keyboard is handled by react-native-keyboard-controller (#1246); Maestro cannot see the wiring. */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel: string) => readFileSync(join(ROOT, rel), "utf8");

function sources(): string[] {
  const out: string[] = [];
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const full = join(dir, name);
      if (statSync(full).isDirectory()) {
        walk(full);
      } else if (/\.tsx?$/.test(name)) {
        out.push(relative(ROOT, full));
      }
    }
  };
  for (const dir of ["app", "components", "hooks", "lib"]) {
    walk(join(ROOT, dir));
  }
  return out;
}

test("the root layout mounts the KeyboardProvider", () => {
  const layout = read("app/_layout.tsx");
  assert.match(layout, /from "react-native-keyboard-controller"/);
  assert.match(layout, /<KeyboardProvider>/);
});

test("<Screen> and the sheet avoid the keyboard with keyboard-controller on both platforms", () => {
  for (const file of ["components/ui.tsx", "components/chat/SheetOverlay.tsx"]) {
    const src = read(file);
    assert.match(
      src,
      /import \{ KeyboardAvoidingView \} from "react-native-keyboard-controller";/,
      `${file} must take KeyboardAvoidingView from keyboard-controller`,
    );
    const kav = src.match(/<KeyboardAvoidingView[\s\S]*?>/);
    assert.ok(kav, `${file} must render a KeyboardAvoidingView`);
    assert.match(kav[0], /behavior="padding"/, `${file}: one behaviour for iOS and Android`);
  }
});

// #1432: `automaticOffset`'s async window position can be stale on Android; the sheet keeps it (its position is always 0).
test("<Screen> avoids the keyboard from its layout frame, not automaticOffset", () => {
  const kav = read("components/ui.tsx").match(/<KeyboardAvoidingView[\s\S]*?>/);
  assert.ok(kav);
  assert.doesNotMatch(kav[0], /automaticOffset/, "<Screen>: no async window position (#1432)");
  const sheet = read("components/chat/SheetOverlay.tsx").match(/<KeyboardAvoidingView[\s\S]*?>/);
  assert.ok(sheet);
  assert.match(sheet[0], /automaticOffset/, "the sheet measures its place in the Modal's window");
});

test("nothing uses React Native's KeyboardAvoidingView or hand-rolls a keyboard inset", () => {
  for (const file of sources()) {
    const src = read(file);
    const rnImport = src.match(/import\s*\{([^}]*)\}\s*from\s*"react-native";/g) ?? [];
    for (const imp of rnImport) {
      assert.doesNotMatch(imp, /\bKeyboardAvoidingView\b/, `${file} imports RN's KeyboardAvoidingView`);
    }
    assert.doesNotMatch(
      src,
      /Keyboard\.addListener\(\s*"keyboard(Did|Will)(Show|Hide)"/,
      `${file} hand-rolls a keyboard inset from Keyboard events`,
    );
  }
});

test("react-native-keyboard-controller is pinned to the Expo SDK's version", () => {
  const pkg = JSON.parse(read("package.json"));
  const bundled = JSON.parse(read("node_modules/expo/bundledNativeModules.json"));
  assert.equal(
    pkg.dependencies["react-native-keyboard-controller"],
    bundled["react-native-keyboard-controller"],
  );
});

// #1641/#1642: Android hides the keyboard without an animation when the window is backgrounded or loses
// focus, so keyboard-controller 1.21.9 never sent the hide and every <Screen> stayed padded at the
// keyboard's height. iOS strands the same way after a background/resume or a stray KVO move.
// #1662 is the mirror image: the keyboard Android restores on resume came with no animation, so JS kept
// it closed and the composer sat under it. The pnpm patch holds one invariant on both platforms: once no
// animation runs, JS holds the real keyboard height, synced in whichever direction (show, hide, resize).
// #1687: the replay itself must be a whole transition. KeyboardAvoidingView learns the height it pads to
// only from a Start event, so a Move + End replay set progress 1 against the height of the last animated
// show (0 if it never saw one): JS said "open" and the composer stayed under the keyboard. A Modal's
// callback feeds the same JS, so what JS was told is kept per KeyboardControllerView, and handing the
// keyboard back from a Modal, like regaining focus, runs a re-check round. A transition whose end was
// lost stops blocking the check once it outlives its own duration.
// It must stay registered and applied.
test("keyboard-controller is patched to keep JS in step with the real keyboard, both ways", () => {
  const pkg = JSON.parse(read("package.json"));
  const version = pkg.dependencies["react-native-keyboard-controller"];
  const key = `react-native-keyboard-controller@${version}`;
  // pnpm-workspace.yaml → patchedDependencies, one `name@version: path` line per patch.
  const escaped = key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const patchPath = new RegExp(`^ {2}${escaped}: (\\S+)$`, "m").exec(read("pnpm-workspace.yaml"))?.[1];
  assert.equal(
    patchPath,
    `patches/${key}.patch`,
    "a keyboard-controller bump must carry the #1641 patch forward (or drop it once upstream replays a missed hide)",
  );
  assert.match(read(patchPath), /private fun reconcile\(reason: String\)/);
  const callback = read(
    "node_modules/react-native-keyboard-controller/android/src/main/java/com/reactnativekeyboardcontroller/listeners/KeyboardAnimationCallback.kt",
  );
  assert.match(callback, /private fun reconcile\(reason: String\)/, "the installed copy must carry the patch");
  assert.match(callback, /addOnWindowFocusChangeListener\(windowFocusListener\)/, "regaining window focus re-checks");
  assert.match(callback, /postDelayed\(missedMoveCheck, MISSED_MOVE_GRACE_MS\)/, "an insets change re-checks");
  // Two-way: the check compares heights, never "JS has it open" alone, and syncs to whatever is on screen.
  assert.match(callback, /abs\(realKeyboardHeight\(\) - heightInJs\) >= 1\.0/);
  assert.match(callback, /syncKeyboardPosition\(height, visible\)/);
  assert.doesNotMatch(callback, /syncKeyboardPosition\(0\.0, false\)/, "no hide-only replay");
  // #1687: the replay is Start + Move + End, so a KeyboardAvoidingView pads to the replayed height.
  assert.match(
    callback,
    /listOf\(KeyboardTransitionEvent\.Start, KeyboardTransitionEvent\.Move, KeyboardTransitionEvent\.End\)/,
  );
  assert.match(callback, /private val heightsInJs = HashMap<Int, Double>\(\)/, "one record of JS per controller view");
  assert.match(
    callback,
    /override fun suspend\(suspended: Boolean\) \{[\s\S]*?scheduleRound\(\)/,
    "a Modal's hand-back re-checks",
  );
  assert.match(callback, /LOST_END_GRACE_MS/, "a lost onEnd stops blocking the check");
  assert.doesNotMatch(callback, /ignoreTransition/, "no special-cased last check");

  const ios = "node_modules/react-native-keyboard-controller/ios/observers/movement/observer/";
  assert.match(
    read(`${ios}KeyboardMovementObserver+Lifecycle.swift`),
    /UIApplication\.didBecomeActiveNotification/,
    "iOS re-checks when the app returns to the foreground",
  );
  assert.match(
    read(`${ios}KeyboardMovementObserver+Lifecycle.swift`),
    /UIWindow\.didBecomeKeyNotification/,
    "iOS re-checks when its window becomes key again",
  );
  const listeners = read(`${ios}KeyboardMovementObserver+Listeners.swift`);
  assert.match(listeners, /func reconcileHiddenKeyboard\(_ reason: String\) -> Bool/, "iOS replays a hide JS never saw");
  assert.match(listeners, /replay show/, "iOS replays a show JS never saw (#1662)");
  assert.match(listeners, /onEvent\("onKeyboardMoveEnd", visibleHeight as NSNumber, 1, 0, tag\)/);
  // #1687: the iOS replays carry a Start too.
  assert.match(listeners, /onEvent\("onKeyboardMoveStart", visibleHeight as NSNumber, 1, 0, tag\)/);
  assert.match(listeners, /onEvent\("onKeyboardMoveStart", 0, 0, 0, tag\)/);
  // A foreground return resends the hide even when JS was last told 0: events dispatched while
  // backgrounded can be lost (#1641 coordinator run), so "JS holds 0" proves nothing there.
  assert.match(listeners, /scheduleReconcile\("active", force: true\)/);
  assert.match(listeners, /scheduleReconcile\("didHide", force: false\)/);
  // Bounded re-check after a signal, never a timer or a single fixed delay.
  assert.match(listeners, /for delay in \[0\.0, 0\.1, 0\.25, 0\.5, 1\.0, 2\.0\]/);
  assert.doesNotMatch(listeners, /Timer\.scheduledTimer|repeats: true/);
  // #2098: an edge-swipe back carries the keyboard off sideways; UIKit reports the hide, but the layout
  // guide the tracking view follows keeps the keyboard's height. The didHide re-check read that as a
  // keyboard JS had missed and replayed a show onto the screen gone back to. A show is replayed only in
  // a foreground / key-window round, and a keyboard frame with nothing focused is no keyboard at all.
  const check = listeners.slice(listeners.indexOf("func reconcileHiddenKeyboard"));
  const replayShow = check.indexOf("replay show");
  const veto = check.indexOf("if visibleHeight >= 1 && UIResponder.current == nil {");
  assert.ok(veto > 0 && veto < replayShow, "a keyboard frame with nothing focused is no keyboard");
  assert.match(check.slice(veto), /^if visibleHeight >= 1 && UIResponder\.current == nil \{[\s\S]*?visibleHeight = 0\n/);
  const forced = check.indexOf("let forced = reconcileForce");
  const onlyForced = check.indexOf("if !forced {");
  assert.ok(forced > 0 && forced < onlyForced && onlyForced < replayShow, "only a forced round replays a show");
  assert.match(check.slice(onlyForced), /^if !forced \{[\s\S]*?return false\n/);
  assert.match(
    read(`${ios}KeyboardMovementObserver+Interactive.swift`),
    /!isKeyboardShown \|\| UIApplication\.shared\.applicationState != \.active/,
    "iOS drops KVO moves of a hidden keyboard or a backgrounded app",
  );
});

// Every KeyboardAvoidingView pads with a Reanimated animated style. With Reanimated 4.5's
// FORCE_REACT_RENDER_FOR_SETTLED_ANIMATIONS on, native evicts a view's last animated value 2 s after
// it settles and relies on a 500 ms JS timer to have copied it into React state first. That timer
// misses whenever it is paused (the app in the background) or late (a busy JS thread at resume), and
// 4.5.1 also stops it whenever its view count drifts to zero with views still mounted (nested
// animated components sharing one tag register it once but unregister it twice). The value is then lost, and the next
// React render of the screen puts React's stale padding back: the composer under the keyboard after
// a few sends (rapid-send), or mid-screen with no keyboard after a notification tap. With the flag
// off, Reanimated keeps the value and re-applies it on every React commit. Static flags are compiled
// into the native binary on both platforms, so this needs a store build.
test("Reanimated keeps animated values across React renders (settled-props sync off)", () => {
  const pkg = JSON.parse(read("package.json"));
  assert.equal(
    pkg.reanimated?.staticFeatureFlags?.FORCE_REACT_RENDER_FOR_SETTLED_ANIMATIONS,
    false,
    "a settled keyboard padding must not depend on a JS timer catching it in time",
  );
  const flags = Object.keys(pkg.reanimated.staticFeatureFlags);
  assert.deepEqual(flags, ["FORCE_REACT_RENDER_FOR_SETTLED_ANIMATIONS"], "no other Reanimated flag moved with it");
  // The installed Reanimated must still read the override from the app's package.json, on both
  // platforms; a bump that drops or renames the flag must re-check this fix.
  const reanimated = "node_modules/react-native-reanimated/";
  assert.match(read(`${reanimated}src/featureFlags/staticFlags.json`), /"FORCE_REACT_RENDER_FOR_SETTLED_ANIMATIONS"/);
  assert.match(read(`${reanimated}android/build.gradle.kts`), /\?\.get\("staticFeatureFlags"\)/);
  assert.match(read(`${reanimated}scripts/reanimated_utils.rb`), /\['reanimated'\]\['staticFeatureFlags'\]/);
  // The device-tier proofs: rapid-send fails without it on Android; keyboard-recovery step 7 is
  // the notification-tap path.
  const burst = read(".maestro/subflows/rapid-send-burst.yaml");
  const taps = burst.split('- tapOn:\n    id: "btn-send"').length - 1;
  const guarded = burst.split('- assertVisible:\n    id: "btn-send"\n- tapOn:\n    id: "btn-send"').length - 1;
  assert.ok(taps > 0 && guarded === taps, "every rapid-send tap on Send first asserts Send is on screen");
  const recovery = read(".maestro/flows/keyboard-recovery.yaml");
  assert.match(recovery, /openLink: "pollis:\/\/vault"/);
  assert.match(recovery, /point: \$\{COMPOSER_POINT \|\| "50%,94%"\}/);
});

test("<Screen> draws the keyboard-state e2e probe", () => {
  assert.match(read("components/ui.tsx"), /<KeyboardProbe \/>/);
  assert.match(read("components/KeyboardProbe.tsx"), /"keyboard-open" : "keyboard-closed"/);
});

// #1642: a screen whose only input is the PIN keypad never shows the system keyboard, so it must not avoid one.
test("every PIN-keypad screen, and only those, opts out of keyboard avoidance", () => {
  const blocks: { file: string; block: string }[] = [];
  for (const file of sources().filter((f) => f.startsWith("app/"))) {
    for (const m of read(file).matchAll(/<Screen\b[\s\S]*?<\/Screen>/g)) {
      blocks.push({ file, block: m[0] });
    }
  }
  const optedOut = blocks.filter((b) => /<Screen\b[^>]*avoidKeyboard=\{false\}/.test(b.block));
  // TransferApproval (#1735) draws the keypad when the request needs the PIN.
  const keypad = blocks.filter((b) => /<PinKeypad\b|\{keypad\}|<TransferApproval\b/.test(b.block));
  assert.deepEqual(
    optedOut.map((b) => b.file).sort(),
    keypad.map((b) => b.file).sort(),
    "the Screens that opt out are exactly the ones drawing the PIN keypad",
  );
  assert.deepEqual([...new Set(optedOut.map((b) => b.file))].sort(), [
    "app/(auth)/pin.tsx",
    "app/approve-history-transfer.tsx",
    "app/self/link-device.tsx",
  ]);
  for (const { file, block } of optedOut) {
    assert.doesNotMatch(block, /<Field\b|<TextInput\b/, `${file}: an opted-out screen must have no text field`);
  }
  // link-device: the code step keeps its keyboard avoidance; only the PIN step opts out.
  const linkDevice = blocks.filter((b) => b.file === "app/self/link-device.tsx");
  assert.ok(linkDevice.some((b) => /<Field\b/.test(b.block) && !/avoidKeyboard=\{false\}/.test(b.block)));
});

test("<Screen avoidKeyboard={false}> renders no KeyboardAvoidingView", () => {
  const ui = read("components/ui.tsx");
  assert.match(ui, /avoidKeyboard = true/, "avoidance stays the default");
  assert.match(ui, /if \(!avoid\) \{\s*return <View style=\{\{ flex: 1 \}\}>\{children\}<\/View>;/);
  assert.match(ui, /<KeyboardFrame avoid=\{avoidKeyboard && !nested\}>/);
});
