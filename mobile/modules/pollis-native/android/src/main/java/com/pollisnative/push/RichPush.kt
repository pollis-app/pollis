package com.pollisnative.push

import org.json.JSONObject

/**
 * The pure half of the Android rich-push handler (#1599): which FCM messages are ours, and what the
 * core's fetch reply says to post. No Android APIs, so JVM unit tests cover it.
 */
object RichPush {
  /** A handle is the DS's 16 random bytes, base64url without padding (as `lib/push/dismiss.ts`). */
  private val HANDLE = Regex("^[A-Za-z0-9_-]{1,64}$")

  /**
   * The handle of a rich push, or null when expo-notifications should get the message unchanged.
   *
   * Ours = data-only (no FCM notification block, no Expo `title`/`message`) and carrying `h`, either
   * top level (raw FCM) or inside the Expo push service's JSON `body` envelope. A dismissal push
   * (`{d}`), today's alert push and anything else falls through.
   */
  fun richHandle(data: Map<String, String>, hasNotificationBlock: Boolean): String? {
    if (hasNotificationBlock) {
      return null
    }
    if (!data["title"].isNullOrEmpty() || !data["message"].isNullOrEmpty()) {
      return null
    }
    val h = data["h"] ?: data["body"]?.let { body ->
      try {
        val parsed = JSONObject(body)
        if (parsed.has("h") && !parsed.isNull("h")) parsed.optString("h") else null
      } catch (e: Exception) {
        null
      }
    }
    return if (h != null && HANDLE.matches(h)) h else null
  }

  /** The FCM key expo-notifications' lifecycle listener requires before it treats a launch intent as a tap. */
  const val GOOGLE_MESSAGE_ID = "google.message_id"
  const val GOOGLE_SENT_TIME = "google.sent_time"

  /**
   * The string extras of the tap intent behind EVERY notification this handler posts (rich,
   * name-only, generic, the deadline fallback and its late replacement), so a tap routes the same
   * whichever one is showing (#1614).
   *
   * The shape is FCM's own system notification's: the push's data plus `google.message_id`
   * (`google.sent_time` goes as a long, beside these). expo-notifications turns it into the tap
   * response: a JSON `body` becomes `content.data` (the Expo push service's envelope), anything
   * else is copied as is. Either way `h` must end up in `data`, so it is written into whichever
   * of the two expo will read, never left to whatever the delivery happened to carry.
   */
  fun tapExtras(handle: String, data: Map<String, String>, messageId: String?): Map<String, String> {
    val out = LinkedHashMap(data)
    val envelope = data["body"]?.let { jsonObject(it) }
    if (envelope != null) {
      if (envelope.optString("h", "") != handle) {
        envelope.put("h", handle)
        out["body"] = envelope.toString()
      }
    } else {
      out["h"] = handle
    }
    out[GOOGLE_MESSAGE_ID] = messageId?.takeIf { it.isNotEmpty() } ?: handle
    return out
  }

  private fun jsonObject(s: String): JSONObject? = try {
    JSONObject(s)
  } catch (e: Exception) {
    null
  }

  /** The core's failure reason (`not_logged_in`, `timeout`, …) or the mode for an empty reply; never content. */
  fun outcomeDetail(json: String?): String {
    val root = jsonObject(json ?: return "no reply") ?: return "unparseable"
    if (!root.optBoolean("ok", false)) {
      return "reason=" + root.optString("reason", "unknown")
    }
    val items = root.optJSONArray("items")?.length() ?: 0
    val dismissed = if (root.optBoolean("dismissed", false)) " dismissed" else ""
    val covered = if (root.optBoolean("covered", false)) " covered" else ""
    return "mode=" + root.optString("mode", "full") + " items=" + items + dismissed + covered
  }

  enum class BodyKey { ATTACHMENT, IMAGE, VIDEO, VOICE, SENSITIVE }

  sealed class Text {
    data class Literal(val text: String) : Text()
    data class Placeholder(val key: BodyKey) : Text()
    /** Name-only mode, or nothing to preview: the generic "New message". */
    object NameOnly : Text()
  }

  data class Message(val messageId: String, val sender: String, val text: Text)

  sealed class Plan {
    /**
     * The outcome class for logs. A literal, not the class name: R8 renames these classes in a
     * release build, where `javaClass.simpleName` logs "a" / "b".
     */
    abstract val outcome: String

    /** Every item is muted (read ones included), or the push was already read: post nothing. */
    object Silent : Plan() {
      override val outcome = "silent"
    }
    /** Failure, nothing fetched, or the user's setting is "Nothing": today's text. */
    object Generic : Plan() {
      override val outcome = "generic"
    }
    data class Rich(
      val conversationId: String,
      val isDm: Boolean,
      val conversationTitle: String?,
      val messages: List<Message>,
    ) : Plan() {
      override val outcome = "rich"
    }
    /**
     * #1734: a pending DM request. "Message request" and the requester's display name, never a
     * preview; the tap opens the request list (JS routes the handle's `dm_request` kind there).
     */
    data class Request(val conversationId: String, val requester: String) : Plan() {
      override val outcome = "request"
    }
    /**
     * #2531: someone reacted to one of my messages. Title the reactor (a channel: "Ana in
     * #general"), body "Reacted ❤️ to “good job”", or "… to your message" when [text] is null (the
     * reacted message is not held here, has no text, or the setting is "Name only"). Its own
     * notification on the reactions channel; the tap opens the conversation at that message.
     */
    data class Reaction(
      val conversationId: String,
      val messageId: String,
      val isDm: Boolean,
      val channelName: String?,
      val reactor: String,
      val emoji: String,
      val text: String?,
    ) : Plan() {
      override val outcome = "reaction"
    }
  }

  /** The `kind` of a fetched item that is a pending DM request (pollis_notify.h). */
  const val KIND_DM_REQUEST = "dm_request"

  /** The `kind` of a fetched item that is a reaction to one of my messages (#2531). */
  const val KIND_REACTION = "reaction"

  /**
   * True when the user is already looking at this push's conversation: the app is in the foreground
   * and that conversation is the one on screen. Posting would only flash a heads-up that #1508 then
   * clears; the open chat shows the message itself. A generic plan (conversation unknown) and any
   * other conversation still post.
   */
  fun suppressForOpenConversation(plan: Plan, foreground: Boolean, openConversationId: String?): Boolean =
    foreground && openConversationId != null && when (plan) {
      is Plan.Rich -> plan.conversationId == openConversationId
      // The open chat shows the reaction itself.
      is Plan.Reaction -> plan.conversationId == openConversationId
      else -> false
    }

  private fun bodyKey(raw: String?): BodyKey? = when (raw) {
    "attachment" -> BodyKey.ATTACHMENT
    "image" -> BodyKey.IMAGE
    "video" -> BodyKey.VIDEO
    "voice" -> BodyKey.VOICE
    "sensitive" -> BodyKey.SENSITIVE
    else -> null
  }

  private fun JSONObject.str(key: String): String? =
    if (has(key) && !isNull(key)) optString(key).takeIf { it.isNotEmpty() } else null

  /** What to post for one push, from `pollis_notify_fetch`'s JSON (pollis-core/include/pollis_notify.h). */
  fun plan(json: String?): Plan {
    val root = try {
      JSONObject(json ?: return Plan.Generic)
    } catch (e: Exception) {
      return Plan.Generic
    }
    if (!root.optBoolean("ok", false)) {
      return Plan.Generic
    }
    // Nothing left to tell, said explicitly by the core, which sends these only when nothing in
    // the answer is left to show: `dismissed`, the push's message was read (or cleared) before
    // it arrived (the DS dismissed its handle); `covered`, an earlier push's fetch on this device
    // already showed it (a burst: the first fetch stores and shows them all). Only those post
    // nothing; an answer that is merely empty (the message not delivered yet, a fetch that found
    // nothing) keeps the generic text, so a message is never lost silently.
    val settled = root.optBoolean("dismissed", false) || root.optBoolean("covered", false)
    val empty = if (settled) Plan.Silent else Plan.Generic
    val mode = root.optString("mode", "full")
    if (mode == "none") {
      return empty
    }
    val items = root.optJSONArray("items") ?: return empty
    if (items.length() == 0) {
      return empty
    }
    data class Item(val obj: JSONObject, val conversationId: String)
    val visible = ArrayList<Item>()
    var muted = 0
    for (i in 0 until items.length()) {
      val obj = items.optJSONObject(i) ?: continue
      if (obj.optBoolean("muted", false)) {
        muted += 1
        continue
      }
      val conversationId = obj.str("conversation_id") ?: continue
      visible.add(Item(obj, conversationId))
    }
    if (visible.isEmpty()) {
      // Only when everything fetched is muted; an unreadable item never counts as muted.
      return if (muted == items.length()) Plan.Silent else empty
    }
    // #2531: a reaction push is about the reaction, even when the fetch also stored messages.
    visible.lastOrNull { it.obj.optString("kind", "message") == KIND_REACTION }?.let { item ->
      return reactionPlan(item.obj, item.conversationId, mode)
    }
    // One notification per push, for the newest message's conversation.
    val latest = visible.last()
    if (latest.obj.optString("kind", "message") == KIND_DM_REQUEST) {
      val requester = latest.obj.str("sender_name") ?: return Plan.Generic
      return Plan.Request(latest.conversationId, requester)
    }
    val sameConversation = visible.filter { it.conversationId == latest.conversationId }
    val messages = sameConversation.mapNotNull { item ->
      val sender = item.obj.str("sender_name") ?: return@mapNotNull null
      val key = bodyKey(item.obj.str("body_key"))
      val body = item.obj.str("body")
      val text = when {
        mode == "name" -> Text.NameOnly
        key != null -> Text.Placeholder(key)
        body != null && body.isNotBlank() -> Text.Literal(body)
        else -> Text.NameOnly
      }
      Message(item.obj.str("message_id") ?: "", sender, text)
    }
    if (messages.isEmpty()) {
      return Plan.Generic
    }
    val isDm = latest.obj.optBoolean("is_dm", false)
    return Plan.Rich(
      conversationId = latest.conversationId,
      isDm = isDm,
      conversationTitle = if (isDm) null else latest.obj.str("conversation_title"),
      messages = messages,
    )
  }

  private val WHITESPACE = Regex("\\s+")

  /** The reacted message's preview as quoted, on one line; the core already bounds its length. */
  fun reactionQuote(body: String?): String? {
    val line = body?.replace(WHITESPACE, " ")?.trim()
    return if (line.isNullOrEmpty()) null else line
  }

  private fun reactionPlan(obj: JSONObject, conversationId: String, mode: String): Plan {
    val reactor = obj.str("sender_name") ?: return Plan.Generic
    val emoji = obj.str("emoji") ?: return Plan.Generic
    val messageId = obj.str("message_id") ?: return Plan.Generic
    val isDm = obj.optBoolean("is_dm", false)
    // "Name only" hides what was written, so it never quotes the message; nor is a placeholder
    // (a photo, a file) quoted: "your message" says enough.
    val text = if (mode == "name" || bodyKey(obj.str("body_key")) != null) null else reactionQuote(obj.str("body"))
    return Plan.Reaction(
      conversationId = conversationId,
      messageId = messageId,
      isDm = isDm,
      channelName = if (isDm) null else obj.str("channel_name"),
      reactor = reactor,
      emoji = emoji,
      text = text,
    )
  }
}
