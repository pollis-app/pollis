// macOS harness for NotificationService.swift (#1599): runs the real rewrite against canned
// pollis_notify_fetch results. `xcrun simctl push` posts straight to the notification center and
// never starts an extension, so this is the tier that exercises the Swift. Run: ./run.sh
import Foundation
import UserNotifications

var failures = 0

func check(_ name: String, _ ok: Bool, _ detail: String = "") {
  print("\(ok ? "ok  " : "FAIL") \(name)\(detail.isEmpty ? "" : " — \(detail)")")
  if !ok {
    failures += 1
  }
}

// The Delivery Service's English text, spelled differently from the catalogue's so a check can
// tell "as it arrived" from "the generic text in the iOS language".
func original() -> UNNotificationContent {
  let c = UNMutableNotificationContent()
  c.title = "DS title"
  c.body = "DS body"
  c.userInfo = ["body": ["h": "handle-1"], "aps": ["mutable-content": 1]]
  return c
}

// `canFilter` false = a build without the filtering entitlement (#2065), the default here.
func run(_ fixture: String?, canFilter: Bool = false) -> UNNotificationContent {
  if let fixture {
    setenv("NSE_FIXTURE", fixture, 1)
  } else {
    unsetenv("NSE_FIXTURE")
  }
  let result = PollisNotifyResult.fetch(dataDir: "/tmp/none", handle: "handle-1", budgetMs: 100)
  var out: UNNotificationContent?
  let done = DispatchSemaphore(value: 0)
  NotificationService.rewrite(original(), with: result, canFilter: canFilter) { content in
    out = content
    done.signal()
  }
  _ = done.wait(timeout: .now() + 10)
  return out ?? UNNotificationContent()
}

func item(_ extra: String) -> String {
  "{\"conversation_id\":\"c1\",\"message_id\":\"m1\",\"sender_name\":\"Ana\",\"conversation_title\":null,\"is_dm\":true,\"body\":\"hi there\",\"body_key\":null,\"muted\":false\(extra)}"
}

func dmItemIsRequest() -> Bool {
  (try? JSONDecoder().decode(PollisNotifyItem.self, from: Data(item("").utf8)))?.isRequest ?? true
}

let keepsHandle: (UNNotificationContent) -> Bool = { c in
  ((c.userInfo["body"] as? [String: Any])?["h"] as? String) == "handle-1"
}

check("handle is read from userInfo.body.h", NotificationService.handle(of: original().userInfo) == "handle-1")
check("no body → no handle", NotificationService.handle(of: [:]) == nil)

setenv("NSE_FIXTURE", "ECHO_HANDLE", 1)
let echoed = PollisNotifyResult.fetch(dataDir: "/tmp/none", handle: "handle-1", budgetMs: 1)
check("the handle reaches the core", echoed?.reason == "handle-1", echoed?.reason ?? "nil")

var c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(item(""))]}")
check("full DM: sender title", c.title == "Ana", c.title)
check("full DM: preview body", c.body == "hi there", c.body)
check("full DM: thread = conversation", c.threadIdentifier == "c1", c.threadIdentifier)
check("full DM: routing data untouched", keepsHandle(c))

let group = "{\"conversation_id\":\"g1\",\"message_id\":\"m2\",\"sender_name\":\"Ana\",\"conversation_title\":\"Team\",\"is_dm\":false,\"body\":\"standup\",\"muted\":false}"
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(group)]}")
check("strings are localised, not keys", L10n.genericTitle == "New message", L10n.genericTitle)
check("group: sender · conversation", c.title == "Ana · Team", c.title)
check("group: thread", c.threadIdentifier == "g1")

c = run("{\"ok\":true,\"mode\":\"name\",\"items\":[\(item(""))]}")
check("name only: sender title", c.title == "Ana")
check("name only: no preview", c.body == L10n.nameOnlyBody && c.body != "hi there", c.body)

c = run("{\"ok\":true,\"mode\":\"none\",\"items\":[\(item(""))]}")
check("nothing: generic", c.title == "New message" && c.body == "You have a new message", "\(c.title) / \(c.body)")
check("nothing: no thread leak", c.threadIdentifier.isEmpty)

let muted = item("").replacingOccurrences(of: "\"muted\":false", with: "\"muted\":true")
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(muted)]}")
check("all muted: generic, nothing named", c.title == L10n.genericTitle && !c.body.contains("hi"), c.title)
check("all muted: quiet", c.interruptionLevel == .passive && c.relevanceScore == 0 && c.sound == nil)

// #2531 follow-up: a push that arrives after its message was read elsewhere. The DS dismissed its
// handle; without the filtering entitlement iOS cannot drop it, so it lands as quietly as allowed.
for fixture in [
  "{\"ok\":true,\"mode\":\"full\",\"items\":[],\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"name\",\"items\":[],\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"none\",\"items\":[],\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"full\",\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[\(muted)],\"dismissed\":true}",
] {
  c = run(fixture)
  check("dismissed: generic text, nothing named", c.title == L10n.genericTitle && c.body == L10n.genericBody, c.title)
  check("dismissed: passive, silent, last", c.interruptionLevel == .passive && c.relevanceScore == 0 && c.sound == nil, fixture)
  check("dismissed: routing data untouched", keepsHandle(c))
}
// Merely empty (not delivered yet) or a failed fetch: the ordinary banner, never the quiet one.
for fixture in [
  "{\"ok\":true,\"mode\":\"full\",\"items\":[]}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[],\"dismissed\":false}",
  "{\"ok\":false,\"reason\":\"network\",\"dismissed\":true}",
  "{\"ok\":false,\"reason\":\"timeout\"}",
] {
  c = run(fixture)
  check("not dismissed: generic", c.title == L10n.genericTitle, fixture)
  check("not dismissed: not quiet", c.interruptionLevel != .passive, fixture)
}
// A burst: the first push's fetch showed every message, so the next answers `covered`.
for fixture in [
  "{\"ok\":true,\"mode\":\"full\",\"items\":[],\"covered\":true}",
  "{\"ok\":true,\"mode\":\"name\",\"items\":[],\"covered\":true}",
] {
  c = run(fixture)
  check("covered: generic text", c.title == L10n.genericTitle, fixture)
  check("covered: passive, silent, last", c.interruptionLevel == .passive && c.relevanceScore == 0 && c.sound == nil, fixture)
}
c = run("{\"ok\":false,\"reason\":\"timeout\",\"covered\":true}")
check("covered on a failure: not quiet", c.interruptionLevel != .passive)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(item(""))],\"covered\":true}")
check("covered with a visible item: shown", c.title == "Ana" && c.interruptionLevel != .passive, c.title)
// Something left to show wins over the flag.
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(item(""))],\"dismissed\":true}")
check("dismissed with a visible item: shown", c.title == "Ana" && c.interruptionLevel != .passive, c.title)

// #2065: with the filtering entitlement, every "nothing left to show" answer is dropped: empty
// content, which iOS does not display (Android's Plan.Silent).
let read = item(",\"read\":true").replacingOccurrences(of: "\"muted\":false", with: "\"muted\":true")
let readReaction = "{\"conversation_id\":\"r1\",\"message_id\":\"m7\",\"sender_name\":\"Alice\",\"is_dm\":true,\"body\":\"x\",\"muted\":true,\"read\":true,\"kind\":\"reaction\",\"emoji\":\"❤️\"}"
for fixture in [
  "{\"ok\":true,\"mode\":\"full\",\"items\":[\(muted)]}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[\(read)]}",
  "{\"ok\":true,\"mode\":\"name\",\"items\":[\(read),\(muted)]}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[\(readReaction)]}",
  "{\"ok\":true,\"mode\":\"none\",\"items\":[\(muted)]}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[],\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"none\",\"items\":[],\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"full\",\"dismissed\":true}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[],\"covered\":true}",
] {
  c = run(fixture, canFilter: true)
  check("filtering: dropped (empty content)", c.title.isEmpty && c.body.isEmpty && c.userInfo.isEmpty && c.sound == nil, fixture)
}
// Without the entitlement the same all-read answer keeps the quiet generic text.
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(read)]}")
check("no filtering, all read: quiet generic", c.title == L10n.genericTitle && c.interruptionLevel == .passive && keepsHandle(c), c.title)
// Filtering never drops anything that could still be news: a merely empty answer (not
// delivered yet), an unreadable item, or any failure keeps its banner.
for fixture in [
  "{\"ok\":true,\"mode\":\"full\",\"items\":[]}",
  "{\"ok\":true,\"mode\":\"none\",\"items\":[]}",
  "{\"ok\":true,\"mode\":\"full\",\"items\":[],\"dismissed\":false}",
  "{\"ok\":false,\"reason\":\"network\",\"dismissed\":true}",
  "{\"ok\":false,\"reason\":\"timeout\",\"covered\":true}",
  "not json",
] {
  c = run(fixture, canFilter: true)
  check("filtering, not settled: generic banner", c.title == L10n.genericTitle && c.interruptionLevel != .passive && keepsHandle(c), fixture)
}
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(item("")),\(read)]}", canFilter: true)
check("filtering, one visible beside a read one: shown", c.title == "Ana" && c.body == "hi there", c.title)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(item(""))],\"dismissed\":true}", canFilter: true)
check("filtering, dismissed with a visible item: shown", c.title == "Ana", c.title)
check("a harness binary has no filtering key", !PollisShared.canFilter())

c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(group),\(muted)]}")
check("muted newest is skipped for an unmuted one", c.title.contains("Ana") && c.threadIdentifier == "g1", c.threadIdentifier)

let image = item("").replacingOccurrences(of: "\"body_key\":null", with: "\"body_key\":\"image\"")
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(image)]}")
check("attachment placeholder", c.body == "Photo", c.body)

c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[]}")
check("nothing new: generic", c.title == L10n.genericTitle)

c = run("{\"ok\":true,\"mode\":\"none\",\"items\":[]}")
check("no escrow yet (none, empty): generic", c.title == "New message" && c.threadIdentifier.isEmpty)

let mention = item(",\"mention\":true")
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(mention)]}")
check("a mention (muted:false, extra field) is shown", c.title == "Ana" && c.body == "hi there", c.title)

// #1734: a DM request names the requester and nothing they wrote, in both modes.
let request = "{\"conversation_id\":\"d9\",\"message_id\":\"\",\"sender_name\":\"Ana L.\",\"conversation_title\":null,\"is_dm\":true,\"body\":\"\",\"body_key\":null,\"muted\":false,\"mention\":false,\"kind\":\"dm_request\"}"
for mode in ["full", "name"] {
  c = run("{\"ok\":true,\"mode\":\"\(mode)\",\"items\":[\(request)]}")
  check("request (\(mode)): title", c.title == "Message request", c.title)
  check("request (\(mode)): requester named, no preview", c.body == "Ana L. wants to message you", c.body)
  check("request (\(mode)): thread = DM", c.threadIdentifier == "d9", c.threadIdentifier)
  check("request (\(mode)): routing data untouched", keepsHandle(c))
}
c = run("{\"ok\":true,\"mode\":\"none\",\"items\":[]}")
check("request under Nothing: generic", c.title == "New message" && c.body == "You have a new message")
let requestItem = try! JSONDecoder().decode(PollisNotifyItem.self, from: Data(request.utf8))
check("request kind decodes", requestItem.isRequest)
check("no kind (older core) = a message", !dmItemIsRequest())

// #2531: a reaction to one of my messages: the reactor, the emoji and the reacted text.
func reaction(dm: Bool = true, body: String = "good job", bodyKey: String? = nil, muted: Bool = false, emoji: String? = "❤️", channel: String? = nil) -> String {
  let bk = bodyKey.map { "\"\($0)\"" } ?? "null"
  let t = channel.map { "\"Team › #\($0)\"" } ?? "null"
  let e = (emoji.map { ",\"emoji\":\"\($0)\"" } ?? "") + (channel.map { ",\"channel_name\":\"\($0)\"" } ?? "")
  return "{\"conversation_id\":\"r1\",\"message_id\":\"m7\",\"sender_name\":\"Alice\",\"conversation_title\":\(t),\"is_dm\":\(dm),\"body\":\"\(body)\",\"body_key\":\(bk),\"muted\":\(muted),\"mention\":false,\"read\":false,\"kind\":\"reaction\"\(e)}"
}
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction())]}")
check("reaction (DM): title is the reactor", c.title == "Alice", c.title)
check("reaction (DM): quotes the message", c.body == "Reacted ❤️ to “good job”", c.body)
check("reaction: thread = conversation", c.threadIdentifier == "r1", c.threadIdentifier)
check("reaction: routing data untouched", keepsHandle(c))
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(dm: false, channel: "general"))]}")
check("reaction (channel): Alice in #general", c.title == "Alice in #general", c.title)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(body: ""))]}")
check("reaction, text not held: your message", c.body == "Reacted ❤️ to your message", c.body)
c = run("{\"ok\":true,\"mode\":\"name\",\"items\":[\(reaction())]}")
check("reaction under Name only: never quotes", c.title == "Alice" && c.body == "Reacted ❤️ to your message", c.body)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(body: "", bodyKey: "image"))]}")
check("reaction to a photo: your message", c.body == "Reacted ❤️ to your message", c.body)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(body: "good\\n  job"))]}")
check("reaction: the quote is one line", c.body == "Reacted ❤️ to “good job”", c.body)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(dm: false))]}")
check("reaction (channel, no name): the reactor alone", c.title == "Alice", c.title)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(muted: true))]}")
check("reaction already read / muted: generic", c.title == L10n.genericTitle && c.body == L10n.genericBody, c.title)
c = run("{\"ok\":true,\"mode\":\"none\",\"items\":[]}")
check("reaction under Nothing: generic", c.title == L10n.genericTitle)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction(emoji: nil))]}")
check("reaction without an emoji: generic", c.title == L10n.genericTitle, c.title)
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(reaction()),\(item(""))]}")
check("reaction wins over a message stored by the same fetch", c.title == "Alice" && c.body.hasPrefix("Reacted"), c.body)

c = run("{\"ok\":false,\"reason\":\"lock_busy\"}")
check("failure: the generic text, not the DS's", c.title == L10n.genericTitle && c.body == L10n.genericBody && keepsHandle(c), "\(c.title) / \(c.body)")

c = run("not json")
check("garbage: generic", c.title == L10n.genericTitle && keepsHandle(c), c.title)

c = run(nil)
check("default stub (internal): generic", c.title == L10n.genericTitle, c.title)

// What expiry and a missing App Group deliver.
let expired = NotificationService.generic(from: original())
check("expiry / no App Group: generic, routing kept", expired.title == L10n.genericTitle && expired.body == L10n.genericBody && keepsHandle(expired))

let noMuted = "{\"conversation_id\":\"c1\",\"sender_name\":\"Ana\",\"body\":\"x\"}"
c = run("{\"ok\":true,\"mode\":\"full\",\"items\":[\(noMuted)]}")
check("an item without `muted` is not shown", c.title == L10n.genericTitle, c.title)

// Letter avatars (Android's LetterAvatar.kt pins the same numbers).
let defaults = LetterAvatar.colors(accent: LetterAvatar.defaultAccent, background: LetterAvatar.defaultBackground)
check("avatar fill = semantic.high", defaults.fill == 0x332C20, String(defaults.fill, radix: 16))
check("avatar letter = semantic.dim", defaults.letter == 0xC8B698, String(defaults.letter, radix: 16))
check("initial: first character, upper-cased", LetterAvatar.initial("  ana") == "A")
check("initial: an emoji stays whole", LetterAvatar.initial("😀 smile") == "😀")
check("initial: blank has none", LetterAvatar.initial("   ") == nil)
check("hex parses", LetterAvatar.parseHex("#fabf5a") == 0xFABF5A && LetterAvatar.parseHex("nope") == nil)
let suite = UserDefaults(suiteName: "pollis.harness.\(getpid())")
check("no saved theme: defaults", LetterAvatar.theme(suite) == (LetterAvatar.defaultAccent, LetterAvatar.defaultBackground))
suite?.set("#5ad1fa", forKey: LetterAvatar.accentKey)
suite?.set("#101010", forKey: LetterAvatar.backgroundKey)
check("saved theme is read", LetterAvatar.theme(suite) == (0x5AD1FA, 0x101010))
let png = LetterAvatar.png(label: "Ana", rounded: false, theme: (LetterAvatar.defaultAccent, LetterAvatar.defaultBackground))
check("avatar renders a PNG", png?.starts(with: [0x89, 0x50, 0x4E, 0x47]) == true, "\(png?.count ?? 0) bytes")
// NSE_AVATAR_OUT=<dir> writes the two shapes, to look at.
if let dir = ProcessInfo.processInfo.environment["NSE_AVATAR_OUT"] {
  try? png?.write(to: URL(fileURLWithPath: dir).appendingPathComponent("person.png"))
  try? LetterAvatar.png(label: "Team", rounded: true, theme: (LetterAvatar.defaultAccent, LetterAvatar.defaultBackground))?
    .write(to: URL(fileURLWithPath: dir).appendingPathComponent("group.png"))
}
check("no letter, no avatar", LetterAvatar.png(label: " ", rounded: true, theme: (0, 0)) == nil)

// The intent is a combination iOS donates: sender, recipients, conversation id; images set.
let theme = (accent: LetterAvatar.defaultAccent, background: LetterAvatar.defaultBackground)
let dmItem = try! JSONDecoder().decode(PollisNotifyItem.self, from: Data(item("").utf8))
let dmIntent = NotificationService.messageIntent(for: dmItem, groupName: nil, theme: theme)
check("DM intent: me as the one recipient", dmIntent.recipients?.count == 1 && dmIntent.recipients?.first?.isMe == true)
check("DM intent: sender with avatar", dmIntent.sender?.displayName == "Ana" && dmIntent.sender?.image != nil)
check("DM intent: conversation id, no group", dmIntent.conversationIdentifier == "c1" && dmIntent.speakableGroupName == nil)
let groupItem = try! JSONDecoder().decode(PollisNotifyItem.self, from: Data(group.utf8))
let groupIntent = NotificationService.messageIntent(for: groupItem, groupName: "Team", theme: theme)
check("group intent: two recipients", groupIntent.recipients?.count == 2)
// The group image is set with setImage(forParameterNamed:), iOS-only API; here, its PNG renders.
check("group intent: named", groupIntent.speakableGroupName?.spokenPhrase == "Team")
check("group avatar renders", LetterAvatar.png(label: "Team", rounded: true, theme: theme) != nil)
check("group intent: conversation id", groupIntent.conversationIdentifier == "g1")

check("peak footprint is measured", PollisShared.peakFootprintKB() > 0, "\(PollisShared.peakFootprintKB()) KB")

print(failures == 0 ? "all passed" : "\(failures) failed")
exit(failures == 0 ? 0 : 1)
