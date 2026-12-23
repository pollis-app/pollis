// Rewrites a content-free push into "sender: preview" by decrypting on the device (#1599).
//
// The push carries only the opaque handle `h` (aps.mutable-content = 1, data under `body`).
// pollis_notify_fetch opens the shared data dir, fetches and decrypts pending envelopes, stores
// them as the app would, and returns previews. Any failure delivers the push as it arrived.

import Darwin
import Intents
import os
import UserNotifications

// Outcomes only (mode, reason, counts) — never a name, id, handle or body.
private let log = Logger(subsystem: "com.pollis.ios.NotificationService", category: "nse")

final class NotificationService: UNNotificationServiceExtension {
  // Leaves headroom under the ~30 s the system grants before serviceExtensionTimeWillExpire.
  private static let budgetMs: UInt32 = 20_000

  private let lock = NSLock()
  private var contentHandler: ((UNNotificationContent) -> Void)?
  private var original: UNNotificationContent?

  override func didReceive(
    _ request: UNNotificationRequest,
    withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
  ) {
    lock.lock()
    self.contentHandler = contentHandler
    self.original = request.content
    lock.unlock()

    guard let dataDir = PollisShared.dataDirectory() else {
      log.error("no app group container; delivering the generic text")
      deliver(Self.generic(from: request.content))
      return
    }
    let handle = Self.handle(of: request.content.userInfo)
    DispatchQueue.global(qos: .userInitiated).async {
      let started = Date()
      let result = PollisNotifyResult.fetch(dataDir: dataDir.path, handle: handle, budgetMs: Self.budgetMs)
      let ms = Int(Date().timeIntervalSince(started) * 1000)
      let peakKB = PollisShared.peakFootprintKB()
      if let result, result.ok {
        log.info("fetch ok mode=\(result.mode ?? "?", privacy: .public) items=\(result.items?.count ?? 0, privacy: .public) dismissed=\(result.dismissed == true, privacy: .public) covered=\(result.covered == true, privacy: .public) ms=\(ms, privacy: .public) peakKB=\(peakKB, privacy: .public)")
      } else {
        log.info("fetch failed reason=\(result?.reason ?? "unparsable", privacy: .public) ms=\(ms, privacy: .public) peakKB=\(peakKB, privacy: .public)")
      }
      Self.rewrite(request.content, with: result) { content in
        self.deliver(content)
      }
    }
  }

  override func serviceExtensionTimeWillExpire() {
    lock.lock()
    let fallback = original
    lock.unlock()
    if let fallback {
      log.error("time expired; delivering the generic text")
      deliver(Self.generic(from: fallback))
    }
  }

  // Exactly once: whichever of the fetch and the expiry timer gets here first wins.
  private func deliver(_ content: UNNotificationContent) {
    lock.lock()
    let handler = contentHandler
    contentHandler = nil
    lock.unlock()
    handler?(content)
  }

  // expo-notifications puts the push's `data` under `body`; `h` is the only field in it.
  static func handle(of userInfo: [AnyHashable: Any]) -> String? {
    guard let body = userInfo["body"] as? [String: Any], let h = body["h"] as? String, !h.isEmpty else {
      return nil
    }
    return h
  }

  static func rewrite(
    _ original: UNNotificationContent,
    with result: PollisNotifyResult?,
    canFilter: Bool = PollisShared.canFilter(),
    completion: @escaping (UNNotificationContent) -> Void
  ) {
    // A failed fetch still shows the generic text in the iOS language: the push itself carries
    // the Delivery Service's text, and the server knows no language.
    guard let result, result.ok else {
      completion(generic(from: original))
      return
    }
    let mode = result.mode ?? "full"
    let visible = (result.items ?? []).filter { !$0.muted }
    // "Nothing", every pending message muted or read, or nothing new.
    guard mode == "full" || mode == "name", let newest = visible.last else {
      // Already read before it arrived (the DS dismissed its handle), already shown by an
      // earlier push's fetch (a burst), or everything it fetched is muted or read: nothing is
      // left to tell. With the filtering entitlement (#2065) the push is dropped (empty content
      // shows nothing), as Android's Plan.Silent posts nothing; without it, the quietest form iOS
      // allows. An answer that is merely empty (not delivered yet) keeps the ordinary generic
      // banner, so a message is never lost silently.
      let items = result.items ?? []
      let settled = result.dismissed == true || result.covered == true
        || (!items.isEmpty && items.allSatisfy { $0.muted })
      if settled && canFilter {
        log.info("dropped: nothing left to show")
        completion(UNNotificationContent())
        return
      }
      log.info("generic text, quiet=\(settled, privacy: .public)")
      completion(settled ? quiet(generic(from: original)) : generic(from: original))
      return
    }

    let content = (original.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
    // #2531: a reaction push is about the reaction, even when the fetch also stored messages. A
    // plain banner with exactly our title and body (a communication notification would retitle a
    // channel's with the group name); `userInfo` keeps `h`, so a tap opens the reacted message.
    if let reaction = visible.last(where: { $0.isReaction }) {
      guard let emoji = reaction.emoji, !emoji.isEmpty, !reaction.senderName.isEmpty else {
        completion(generic(from: original))
        return
      }
      let channel = reaction.channelName?.isEmpty == false ? reaction.channelName : nil
      if !reaction.isDm, let channel {
        content.title = String(format: L10n.reactionGroupTitle, reaction.senderName, channel)
      } else {
        content.title = reaction.senderName
      }
      if let text = reactionQuote(of: reaction, mode: mode) {
        content.body = String(format: L10n.reactionBody, emoji, text)
      } else {
        content.body = String(format: L10n.reactionBodyNoText, emoji)
      }
      content.threadIdentifier = reaction.conversationId
      completion(content)
      return
    }
    let item = newest
    // #1734: a pending DM request names who is asking and nothing they wrote. A plain banner, not
    // a communication notification: it is not a message from a contact yet. `userInfo` keeps `h`,
    // so a tap resolves it to the request list.
    if item.isRequest {
      content.title = L10n.requestTitle
      content.body = String(format: L10n.requestBody, item.senderName)
      content.threadIdentifier = item.conversationId
      completion(content)
      return
    }
    let isGroup = !item.isDm
    let conversation = item.conversationTitle?.isEmpty == false ? item.conversationTitle : nil
    if isGroup, let conversation {
      content.title = String(format: L10n.groupTitle, item.senderName, conversation)
    } else {
      content.title = item.senderName
    }
    content.body = mode == "full" ? preview(of: item) : L10n.nameOnlyBody
    content.threadIdentifier = item.conversationId

    communicationContent(content, item: item, groupName: isGroup ? conversation : nil, completion: completion)
  }

  /// The reacted message's preview as quoted, or nil for "your message": "Name only", a
  /// placeholder (photo, file), or no text held on this device. One line; the core bounds its
  /// length (the Android handler's `RichPush.reactionQuote`).
  static func reactionQuote(of item: PollisNotifyItem, mode: String) -> String? {
    if mode != "full" || item.bodyKey != nil {
      return nil
    }
    let line = item.body.split(whereSeparator: { $0.isWhitespace || $0.isNewline }).joined(separator: " ")
    return line.isEmpty ? nil : line
  }

  static func preview(of item: PollisNotifyItem) -> String {
    switch item.bodyKey {
    case "attachment": return L10n.attachment
    case "image": return L10n.image
    case "video": return L10n.video
    case "voice": return L10n.voice
    case "sensitive": return L10n.sensitive
    default: return item.body.isEmpty ? L10n.genericBody : item.body
    }
  }

  static func generic(from original: UNNotificationContent) -> UNNotificationContent {
    let content = (original.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
    content.title = L10n.genericTitle
    content.body = L10n.genericBody
    return content
  }

  /// No sound, no lit screen, no banner over what the user is doing: a passive notification
  /// lands in Notification Center only, ranked last in its stack. The #1508 reconcile clears it
  /// by its handle on the next foreground return.
  static func quiet(_ content: UNNotificationContent) -> UNNotificationContent {
    let quiet = (content.mutableCopy() as? UNMutableNotificationContent) ?? UNMutableNotificationContent()
    quiet.sound = nil
    quiet.interruptionLevel = .passive
    quiet.relevanceScore = 0
    return quiet
  }

  // The Messages-style look: the sender's (or group's) letter avatar and the group name. Needs
  // the Communication Notifications capability; without it `updating(from:)` throws and the
  // plain rewrite is delivered instead. The intent carries no message text, so the system's
  // interaction store never holds any.
  static func communicationContent(
    _ content: UNMutableNotificationContent,
    item: PollisNotifyItem,
    groupName: String?,
    completion: @escaping (UNNotificationContent) -> Void
  ) {
    let intent = messageIntent(
      for: item, groupName: groupName, theme: LetterAvatar.theme(PollisShared.defaults())
    )
    let interaction = INInteraction(intent: intent, response: nil)
    interaction.direction = .incoming
    interaction.donate { error in
      if let error {
        log.error("intent not donated: \(error.localizedDescription, privacy: .public)")
      }
      do {
        completion(try content.updating(from: intent))
      } catch {
        completion(content)
      }
    }
  }

  // A valid incoming combination: sender, recipients (this user, plus the sender for a group,
  // which also carries its name) and the conversation id. A DM is the group-less conversation
  // with the sender.
  static func messageIntent(
    for item: PollisNotifyItem,
    groupName: String?,
    theme: (accent: UInt32, background: UInt32)
  ) -> INSendMessageIntent {
    let senderImage = LetterAvatar.png(label: item.senderName, rounded: false, theme: theme)
      .map { INImage(imageData: $0) }
    let sender = INPerson(
      personHandle: INPersonHandle(value: item.senderName, type: .unknown),
      nameComponents: nil,
      displayName: item.senderName,
      image: senderImage,
      contactIdentifier: nil,
      customIdentifier: nil
    )
    let me = INPerson(
      personHandle: INPersonHandle(value: "me", type: .unknown),
      nameComponents: nil,
      displayName: nil,
      image: nil,
      contactIdentifier: nil,
      customIdentifier: nil,
      isMe: true
    )
    let intent = INSendMessageIntent(
      recipients: groupName == nil ? [me] : [me, sender],
      outgoingMessageType: .outgoingMessageText,
      content: nil,
      speakableGroupName: groupName.map { INSpeakableString(spokenPhrase: $0) },
      conversationIdentifier: item.conversationId,
      serviceName: nil,
      sender: sender,
      attachments: nil
    )
    #if os(iOS)
    if let groupName, let data = LetterAvatar.png(label: groupName, rounded: true, theme: theme) {
      intent.setImage(INImage(imageData: data), forParameterNamed: \.speakableGroupName)
    }
    #endif
    return intent
  }
}

enum PollisShared {
  // Written into both Info.plists by plugins/withNotificationServiceExtension.js.
  /// #2065: true only in a binary built with `com.apple.developer.usernotifications.filtering`,
  /// which may drop a push by delivering empty content. The plugin writes this key beside that
  /// entitlement (iOS offers no public way to read a process's own entitlements); without the
  /// entitlement, empty content would show the push as it arrived instead.
  static func canFilter() -> Bool {
    Bundle.main.object(forInfoDictionaryKey: "PollisNotificationFiltering") as? Bool == true
  }

  static func defaults() -> UserDefaults? {
    guard let group = Bundle.main.object(forInfoDictionaryKey: "PollisAppGroup") as? String else {
      return nil
    }
    return UserDefaults(suiteName: group)
  }

  /// Peak physical footprint of this process so far, in KB (what jetsam counts), or -1.
  static func peakFootprintKB() -> Int {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(
      MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size
    )
    let kr = withUnsafeMutablePointer(to: &info) {
      $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
        task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
      }
    }
    guard kr == KERN_SUCCESS else {
      return -1
    }
    return Int(info.ledger_phys_footprint_peak / 1024)
  }

  static func dataDirectory() -> URL? {
    guard let group = Bundle.main.object(forInfoDictionaryKey: "PollisAppGroup") as? String,
          let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
    else {
      return nil
    }
    return container.appendingPathComponent("pollis", isDirectory: true)
  }
}

struct PollisNotifyItem: Decodable {
  let conversationId: String
  let messageId: String?
  let senderName: String
  let conversationTitle: String?
  let isDm: Bool
  let body: String
  let bodyKey: String?
  let muted: Bool
  // "message", or "dm_request" for a pending DM request (#1734). Absent (an older core) = message.
  let kind: String

  // #2531: the emoji of a "reaction" item (absent on every other kind).
  let emoji: String?
  // #2531: a reaction item's bare channel name ("general"), for "Alice in #general".
  let channelName: String?

  var isRequest: Bool { kind == "dm_request" }
  var isReaction: Bool { kind == "reaction" }

  enum CodingKeys: String, CodingKey {
    case conversationId = "conversation_id"
    case messageId = "message_id"
    case senderName = "sender_name"
    case conversationTitle = "conversation_title"
    case isDm = "is_dm"
    case body
    case bodyKey = "body_key"
    case muted
    case kind
    case emoji
    case channelName = "channel_name"
  }

  init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    conversationId = try c.decode(String.self, forKey: .conversationId)
    messageId = try c.decodeIfPresent(String.self, forKey: .messageId)
    senderName = try c.decode(String.self, forKey: .senderName)
    conversationTitle = try c.decodeIfPresent(String.self, forKey: .conversationTitle)
    isDm = try c.decodeIfPresent(Bool.self, forKey: .isDm) ?? true
    body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
    bodyKey = try c.decodeIfPresent(String.self, forKey: .bodyKey)
    // Unknown means do not show.
    muted = try c.decodeIfPresent(Bool.self, forKey: .muted) ?? true
    kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "message"
    emoji = try c.decodeIfPresent(String.self, forKey: .emoji)
    channelName = try c.decodeIfPresent(String.self, forKey: .channelName)
  }
}

struct PollisNotifyResult: Decodable {
  let ok: Bool
  let mode: String?
  let items: [PollisNotifyItem]?
  let reason: String?
  // The push's handle was dismissed before it arrived (read on another device). Absent = false.
  let dismissed: Bool?
  // An earlier push's fetch on this device already showed this push's message. Absent = false.
  let covered: Bool?

  static func parse(_ data: Data) -> PollisNotifyResult? {
    try? JSONDecoder().decode(PollisNotifyResult.self, from: data)
  }

  // Blocking; call off the main thread.
  static func fetch(dataDir: String, handle: String?, budgetMs: UInt32) -> PollisNotifyResult? {
    let raw: UnsafeMutablePointer<CChar>? = dataDir.withCString { dir in
      if let handle {
        return handle.withCString { h in pollis_notify_fetch(dir, h, budgetMs) }
      }
      return pollis_notify_fetch(dir, nil, budgetMs)
    }
    guard let raw else {
      return nil
    }
    defer { pollis_string_free(raw) }
    return parse(Data(String(cString: raw).utf8))
  }
}

enum L10n {
  static var genericTitle: String { NSLocalizedString("genericTitle", comment: "") }
  static var genericBody: String { NSLocalizedString("genericBody", comment: "") }
  static var nameOnlyBody: String { NSLocalizedString("nameOnlyBody", comment: "") }
  static var groupTitle: String { NSLocalizedString("groupTitle", comment: "") }
  static var attachment: String { NSLocalizedString("bodyAttachment", comment: "") }
  static var image: String { NSLocalizedString("bodyImage", comment: "") }
  static var video: String { NSLocalizedString("bodyVideo", comment: "") }
  static var voice: String { NSLocalizedString("bodyVoice", comment: "") }
  static var sensitive: String { NSLocalizedString("bodySensitive", comment: "") }
  static var requestTitle: String { NSLocalizedString("requestTitle", comment: "") }
  static var requestBody: String { NSLocalizedString("requestBody", comment: "") }
  static var reactionGroupTitle: String { NSLocalizedString("reactionGroupTitle", comment: "") }
  static var reactionBody: String { NSLocalizedString("reactionBody", comment: "") }
  static var reactionBodyNoText: String { NSLocalizedString("reactionBodyNoText", comment: "") }
}
