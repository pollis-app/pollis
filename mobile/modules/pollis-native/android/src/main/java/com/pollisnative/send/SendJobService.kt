package com.pollisnative.send

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.os.Build
import android.util.Log
import com.pollisnative.PollisNotify
import com.pollisnative.push.RichPushHandler
import java.util.concurrent.Executors

/**
 * Sends what the app left unsent, once there is a network, whether or not the app still runs.
 * Android starts the process for it if it has to, and again after a restart of the phone. While
 * something is left it runs again, less and less often; opening the app sends at once anyway.
 */
class SendJobService : JobService() {
  @Volatile private var stopped = false

  override fun onStartJob(params: JobParameters): Boolean {
    val app = applicationContext
    worker.execute {
      val left = PollisNotify.flushOutbox(RichPushHandler.dataDir(app), BUDGET_MS)
      if (!stopped) {
        jobFinished(params, left)
      }
    }
    return true
  }

  /** The network went or time ran out: run again later. The core's own pass is idempotent. */
  override fun onStopJob(params: JobParameters): Boolean {
    stopped = true
    return true
  }

  companion object {
    private const val TAG = "PollisSend"
    const val JOB_ID = 2055
    /** Under the ten minutes Android gives a job. */
    private const val BUDGET_MS = 8 * 60_000
    private const val BACKOFF_MS = 30_000L

    private val worker = Executors.newSingleThreadExecutor { r ->
      Thread(r, "pollis-send-job").apply { isDaemon = true }
    }

    fun schedule(context: Context) {
      val jobs = context.getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler ?: return
      // Scheduling the same id again would stop one already running.
      if (jobs.allPendingJobs.any { it.id == JOB_ID }) {
        return
      }
      val job = JobInfo.Builder(JOB_ID, ComponentName(context, SendJobService::class.java))
        .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
        .setBackoffCriteria(BACKOFF_MS, JobInfo.BACKOFF_POLICY_EXPONENTIAL)
        .setPersisted(true)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        job.setExpedited(true)
      }
      try {
        if (jobs.schedule(job.build()) != JobScheduler.RESULT_SUCCESS) {
          Log.w(TAG, "the send job was not scheduled")
        }
      } catch (e: Exception) {
        Log.w(TAG, "the send job was refused", e)
      }
    }
  }
}
