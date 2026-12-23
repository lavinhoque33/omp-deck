package io.github.lavinhoque33.ompdeck.push

import android.content.Intent

/**
 * A notification as it was shown: [title] carries the desktop's label, [tag] is its system tag. A button's
 * PendingIntent holds all of it, so that the notification can say what became of the answer.
 */
class Shown(val notification: PushNotification, val title: String, val tag: String) {
    fun write(intent: Intent, pressed: Int): Intent = intent
        .putExtra(DESKTOP, notification.desktop)
        .putExtra(TITLE, title)
        .putExtra(BODY, notification.body)
        .putExtra(NAVIGATE, notification.navigate)
        .putExtra(TAG, tag)
        .putExtra(TOKENS, notification.actions.map { it.token }.toTypedArray())
        .putExtra(LABELS, notification.actions.map { it.title }.toTypedArray())
        .putExtra(UNLOCKS, notification.actions.map { it.unlock }.toBooleanArray())
        .putExtra(PRESSED, pressed)

    companion object {
        private const val DESKTOP = "desktop"
        private const val TITLE = "title"
        private const val BODY = "body"
        private const val NAVIGATE = "navigate"
        private const val TAG = "tag"
        private const val TOKENS = "tokens"
        private const val LABELS = "labels"
        private const val UNLOCKS = "unlocks"
        private const val PRESSED = "pressed"

        /** The notification and the pressed button of an intent made by [write]. */
        fun read(intent: Intent): Pair<Shown, PushAction>? {
            val tokens = intent.getStringArrayExtra(TOKENS) ?: return null
            val labels = intent.getStringArrayExtra(LABELS) ?: return null
            val unlocks = intent.getBooleanArrayExtra(UNLOCKS) ?: return null
            val actions = tokens.indices.map { PushAction(tokens[it], labels[it], unlocks[it]) }
            val title = intent.getStringExtra(TITLE) ?: return null
            val tag = intent.getStringExtra(TAG) ?: return null
            val notification = PushNotification(
                desktop = intent.getStringExtra(DESKTOP) ?: return null,
                title = title,
                body = intent.getStringExtra(BODY) ?: return null,
                navigate = intent.getStringExtra(NAVIGATE) ?: return null,
                tag = null,
                silent = true,
                actions = actions,
            )
            val pressed = actions.getOrNull(intent.getIntExtra(PRESSED, -1)) ?: return null
            return Shown(notification, title, tag) to pressed
        }
    }
}
