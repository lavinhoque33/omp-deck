package io.github.lavinhoque33.ompdeck.push

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import io.github.lavinhoque33.ompdeck.MainActivity
import io.github.lavinhoque33.ompdeck.R
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

/**
 * Local notifications for decrypted pushes. Content is private on the lock screen (a generic public version is
 * shown instead), a tap opens the app's own activity through an explicit, immutable PendingIntent, and tags are
 * namespaced per desktop (`<desktop>:<tag>`) so two desktops' notifications never replace each other. A question's
 * answers are buttons that [AnswerService] sends to its desktop; the notification then says what became of them.
 */
class Notifier(private val context: Context, private val store: PushStore) : NotificationSink {
    /**
     * The answer on its way per notification tag, by its token. Android shows what was posted a little later, so
     * its own list cannot tell yet whether a notification is still the one a button was pressed on.
     */
    private val answering = ConcurrentHashMap<String, String>()

    fun ensureChannel() {
        val manager = context.getSystemService(NotificationManager::class.java)
        if (manager.getNotificationChannel(CHANNEL_ID) != null) return
        val channel = NotificationChannel(
            CHANNEL_ID,
            context.getString(R.string.notification_channel_name),
            NotificationManager.IMPORTANCE_HIGH,
        )
        channel.description = context.getString(R.string.notification_channel_description)
        manager.createNotificationChannel(channel)
    }

    /** False when the system would drop the notification (permission refused, app or channel blocked). */
    fun canNotify(): Boolean {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return false
        val channel = context.getSystemService(NotificationManager::class.java).getNotificationChannel(CHANNEL_ID)
        return channel == null || channel.importance != NotificationManager.IMPORTANCE_NONE
    }

    override fun show(notification: PushNotification, title: String, nonceText: String): String? {
        if (!canNotify()) return null
        val shown = Shown(notification, title, tagFor(notification.desktop, notification.tag, nonceText))
        answering.remove(shown.tag)
        post(shown.tag, builder(shown, notification.body).setSilent(notification.silent).buttons(shown).build())
        return shown.tag
    }

    /** [action] was pressed and is on its way. */
    fun showSending(shown: Shown, action: PushAction) {
        val text = context.getString(R.string.answer_sending, action.title)
        answering[shown.tag] = action.token
        post(shown.tag, builder(shown, said(text, shown)).setProgress(0, 0, true).build())
    }

    /** What became of [action], in the notification it was pressed on. */
    fun showResult(shown: Shown, action: PushAction, result: AnswerResult) {
        // Otherwise the session's next question has taken its place.
        if (!answering.remove(shown.tag, action.token)) return
        if (result.settled) {
            // Dismissed meanwhile: only trouble is worth bringing it back.
            val manager = context.getSystemService(NotificationManager::class.java)
            if (manager.activeNotifications.none { it.tag == shown.tag && it.id == NOTIFICATION_ID }) return
        }
        showAgain(shown, result, action)
    }

    /** The notification with [result] on top, and its buttons when they still work. */
    fun showAgain(shown: Shown, result: AnswerResult, action: PushAction? = null) {
        val text = context.getString(result.text, action?.title)
        val built = builder(shown, said(text, shown))
        if (result.again) built.buttons(shown)
        if (result.settled) built.setTimeoutAfter(SETTLED_MS)
        post(shown.tag, built.build())
    }

    /** The mandatory notification of [AnswerService], which Android shows only when it runs unusually long. */
    fun answering(): Notification {
        ensureChannel()
        return NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_ompdeck)
            .setContentTitle(context.getString(R.string.app_name))
            .setContentText(context.getString(R.string.answer_service))
            .setSilent(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_DEFERRED)
            .build()
    }

    private fun said(text: String, shown: Shown) = "$text\n${shown.notification.body}"

    @SuppressLint("MissingPermission") // Without the permission Android drops it; show() has checked, the rest updates.
    private fun post(tag: String, notification: Notification) {
        ensureChannel()
        NotificationManagerCompat.from(context).notify(tag, NOTIFICATION_ID, notification)
    }

    private fun NotificationCompat.Builder.buttons(shown: Shown): NotificationCompat.Builder {
        shown.notification.actions.forEachIndexed { index, action ->
            val press = Intent(context, AnswerService::class.java)
                .setData(Uri.Builder().scheme("ompdeck").authority("answer").appendPath(digest(action.token)).build())
            val pending = PendingIntent.getForegroundService(
                context,
                action.token.hashCode(),
                shown.write(press, index),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            addAction(
                NotificationCompat.Action.Builder(0, action.title, pending)
                    .setAuthenticationRequired(action.unlock)
                    .build(),
            )
        }
        return this
    }

    /** Silent, without buttons: the caller adds what its state needs. */
    private fun builder(shown: Shown, body: String): NotificationCompat.Builder {
        val notification = shown.notification
        val tag = shown.tag
        val open = Intent(context, MainActivity::class.java)
            .setAction(OpenRequest.ACTION)
            // A distinct data URI per notification keeps their PendingIntents (and extras) apart.
            .setData(Uri.Builder().scheme("ompdeck").authority("notification").appendPath(digest(tag)).build())
            .putExtra(OpenRequest.EXTRA_URL, notification.navigate)
            .putExtra(OpenRequest.EXTRA_DESKTOP, notification.desktop)
            .putExtra(OpenRequest.EXTRA_SECRET, store.openSecret())
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        val pending = PendingIntent.getActivity(
            context,
            tag.hashCode(),
            open,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val publicVersion = NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_ompdeck)
            .setContentTitle(context.getString(R.string.app_name))
            .setContentText(context.getString(R.string.notification_public_text))
            .build()
        return NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_ompdeck)
            .setColor(context.getColor(R.color.ompdeck_accent))
            .setContentTitle(shown.title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setContentIntent(pending)
            .setAutoCancel(true)
            .setSilent(true)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(publicVersion)
    }

    /** Dismisses every notification that came from [desktop], leaving other desktops' untouched. */
    fun cancelDesktop(desktop: String) {
        val manager = context.getSystemService(NotificationManager::class.java)
        for (active in manager.activeNotifications) {
            val tag = active.tag ?: continue
            if (tag.startsWith("$desktop:")) manager.cancel(tag, active.id)
        }
    }

    companion object {
        const val CHANNEL_ID = "ompdeck_events"
        const val NOTIFICATION_ID = 1

        /** [AnswerService]'s own notification. */
        const val ANSWERING_ID = 2

        /** How long "answered" stays. */
        private const val SETTLED_MS = 6_000L

        /** The system tag of a notification: tags coalesce per desktop; a push without a tag is never coalesced. */
        fun tagFor(desktop: String, tag: String?, nonceText: String): String =
            if (tag != null) "$desktop:$tag" else "$desktop:n:$nonceText"

        private fun digest(text: String): String =
            MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8)).take(8).joinToString("") { "%02x".format(it) }
    }
}
