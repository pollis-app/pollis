package com.pollisnative.push

import android.app.ActivityManager
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod

/**
 * The conversation on screen right now, as JS reports it (#1599): set when a chat gains focus,
 * cleared on blur and when the app leaves the foreground. In memory only, never persisted; a cold
 * process (no JS) has none, which is right, since then nothing is on screen.
 */
object OpenConversation {
  @Volatile
  var id: String? = null

  /**
   * Held to change [id] and clear that chat's notifications, and to check [id] and post one
   * (#2612). Without it a push being shown as the app returns to its chat could pass the check
   * before the chat counts as open and be posted after the chat's notifications were cleared.
   */
  val lock = Any()

  fun isAppInForeground(): Boolean {
    val info = ActivityManager.RunningAppProcessInfo()
    ActivityManager.getMyMemoryState(info)
    return info.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
  }
}

/** JS side: `NativeModules.PollisPushState.setOpenConversation(id | null)` (`lib/push/openConversation.ts`). */
class PollisPushStateModule(context: ReactApplicationContext) : ReactContextBaseJavaModule(context) {
  override fun getName(): String = NAME

  @ReactMethod
  fun setOpenConversation(id: String?) {
    synchronized(OpenConversation.lock) {
      val open = id?.takeIf { it.isNotEmpty() }
      OpenConversation.id = open
      // A call that ran late, after the app left the screen, must not clear what arrived since.
      if (open != null && OpenConversation.isAppInForeground()) {
        RichPushNotifier(reactApplicationContext).clearConversation(open)
      }
    }
  }

  /** The live theme bases ("#rrggbb"), kept for the letter avatars a cold process draws. */
  @ReactMethod
  fun setThemeColors(accentHex: String, bgHex: String) {
    LetterAvatar.saveTheme(reactApplicationContext, accentHex, bgHex)
  }

  companion object {
    const val NAME = "PollisPushState"
  }
}
