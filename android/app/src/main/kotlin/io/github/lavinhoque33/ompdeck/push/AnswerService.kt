package io.github.lavinhoque33.ompdeck.push

import android.app.KeyguardManager
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import androidx.core.app.ServiceCompat

/**
 * Sends the answer of a pressed notification button to the desktop that asked, without opening the app. Started by
 * the button's PendingIntent; in the foreground (a few seconds, silently) so that the connection survives with no
 * window on screen. The notification itself says what became of the answer.
 */
class AnswerService : Service() {
    private class Job(val shown: Shown, val action: PushAction, val timeout: Runnable)

    private val main = Handler(Looper.getMainLooper())
    private val notifier by lazy { PushRuntime.get(this).notifier }
    private val jobs = LinkedHashMap<Int, Job>()
    private var page: AnswerPage? = null
    private var lastStart = 0

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStart = startId
        val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) ServiceInfo.FOREGROUND_SERVICE_TYPE_SHORT_SERVICE else 0
        ServiceCompat.startForeground(this, Notifier.ANSWERING_ID, notifier.answering(), type)
        val pressed = intent?.let(Shown::read)
        if (pressed != null) press(startId, pressed.first, pressed.second)
        stopWhenIdle()
        return START_NOT_STICKY
    }

    private fun press(id: Int, shown: Shown, action: PushAction) {
        // Asked for by the notification itself since Android 12; before that a button works on the lock screen.
        if (action.unlock && getSystemService(KeyguardManager::class.java).isDeviceLocked) {
            notifier.showAgain(shown, AnswerResult.LOCKED)
            return
        }
        notifier.showSending(shown, action)
        val timeout = Runnable { finish(id, AnswerResult.OFFLINE) }
        jobs[id] = Job(shown, action, timeout)
        main.postDelayed(timeout, TIMEOUT_MS)
        try {
            val open = page ?: AnswerPage(this, ::finish, ::lost).also { page = it }
            open.answer(id, shown.notification.desktop, action.token)
        } catch (e: Exception) {
            // No usable WebView (missing, or being updated right now).
            Log.w(TAG, "cannot answer: ${e.javaClass.simpleName}")
            finish(id, AnswerResult.FAILED)
        }
    }

    private fun finish(id: Int, result: AnswerResult) {
        val job = jobs.remove(id) ?: return
        main.removeCallbacks(job.timeout)
        notifier.showResult(job.shown, job.action, result)
        stopWhenIdle()
    }

    private fun lost() {
        page?.destroy()
        page = null
        jobs.keys.toList().forEach { finish(it, AnswerResult.FAILED) }
    }

    private fun stopWhenIdle() {
        // A start that is still on its way keeps the service.
        if (jobs.isEmpty()) stopSelf(lastStart)
    }

    /** Android 14+: the time of a short foreground service is up (minutes, far beyond [TIMEOUT_MS]). */
    override fun onTimeout(startId: Int) {
        jobs.keys.toList().forEach { finish(it, AnswerResult.OFFLINE) }
        stopSelf()
    }

    override fun onDestroy() {
        jobs.keys.toList().forEach { finish(it, AnswerResult.OFFLINE) }
        page?.destroy()
        page = null
        super.onDestroy()
    }

    private companion object {
        const val TAG = "OmpDeckAnswer"

        /** The page gives up by itself after 20 s of trying; this also covers a page that never starts. */
        const val TIMEOUT_MS = 30_000L
    }
}
