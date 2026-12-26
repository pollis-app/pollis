package com.pollisnative.send

import android.app.Activity
import android.app.Application
import android.content.Context
import android.os.Bundle
import android.util.Log
import com.pollisnative.PollisNotify
import com.pollisnative.push.PushFetchKeeper
import java.util.concurrent.Executors

/**
 * Finishes a message sent just before the user leaves the app.
 *
 * Android cuts a backgrounded app's network, sometimes at once, and may end its process, so a
 * send still going out stopped until the app was next opened. When the app leaves the screen:
 * - [SendJobService] is scheduled if a send is in flight, which works even if the process ends;
 * - the push fetch's foreground service (#1804) is held until the sends finish, which keeps the
 *   network open now. Android allows starting it in the first seconds after the app leaves.
 */
object SendKeeper {
  private const val TAG = "PollisSend"
  /** A send tapped just before leaving may still be on its way to the core. */
  private const val GRACE_MS = 1_000L
  private const val GRACE_STEP_MS = 50L
  /** Longest one hold lasts; a big upload on a slow link then continues in the job. */
  private const val MAX_HOLD_MS = 10 * 60_000

  private val worker = Executors.newSingleThreadExecutor { r ->
    Thread(r, "pollis-send-keeper").apply { isDaemon = true }
  }

  /** The foreground service is up for a send. */
  @Volatile
  var isHolding = false
    private set

  private var installed = false
  private val onScreen = mutableSetOf<Activity>()

  /** Watch the app leave the screen. Idempotent. An activity already started when this runs is
   *  unknown here, and its stop still counts as leaving, which is right. */
  @Synchronized
  fun install(context: Context) {
    val app = context.applicationContext as? Application ?: return
    if (installed) {
      return
    }
    installed = true
    app.registerActivityLifecycleCallbacks(object : Application.ActivityLifecycleCallbacks {
      override fun onActivityStarted(activity: Activity) {
        onScreen.add(activity)
      }

      override fun onActivityStopped(activity: Activity) {
        onScreen.remove(activity)
        if (onScreen.isEmpty() && !activity.isChangingConfigurations) {
          onLeave(app)
        }
      }

      override fun onActivityCreated(activity: Activity, state: Bundle?) {}
      override fun onActivityResumed(activity: Activity) {}
      override fun onActivityPaused(activity: Activity) {}
      override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) {}
      override fun onActivityDestroyed(activity: Activity) {}
    })
  }

  private fun onLeave(app: Application) {
    worker.execute {
      try {
        if (awaitSend()) {
          finishSends(app)
        }
        // One that already failed, or that failed just now: the job sends it when it can.
        if (PollisNotify.hasUnsent()) {
          SendJobService.schedule(app)
        }
      } catch (e: Exception) {
        Log.w(TAG, "could not hold for a send", e)
      }
    }
  }

  private fun awaitSend(): Boolean {
    var waited = 0L
    while (!PollisNotify.sendsInFlight()) {
      if (waited >= GRACE_MS) {
        return false
      }
      Thread.sleep(GRACE_STEP_MS)
      waited += GRACE_STEP_MS
    }
    return true
  }

  private fun finishSends(app: Application) {
    // First, so it stands even if the process ends in the next moment.
    SendJobService.schedule(app)
    isHolding = true
    val held = PushFetchKeeper.acquire(app)
    try {
      PollisNotify.waitForSends(MAX_HOLD_MS)
    } finally {
      isHolding = false
      if (held) {
        PushFetchKeeper.release()
      }
    }
  }
}
