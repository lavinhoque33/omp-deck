package io.github.lavinhoque33.ompdeck.push

import androidx.annotation.StringRes
import io.github.lavinhoque33.ompdeck.R

/** What became of an answer given on a notification: the bundled page's verdicts ([wire]), and the app's own. */
enum class AnswerResult(
    val wire: String?,
    @param:StringRes val text: Int,
    /** The buttons still work. */
    val again: Boolean,
) {
    ANSWERED("answered", R.string.answer_answered, false),
    GONE("gone", R.string.answer_gone, false),
    EXPIRED("expired", R.string.answer_expired, false),
    OFFLINE("offline", R.string.answer_offline, true),
    UNPAIRED("unpaired", R.string.answer_unpaired, false),
    REFUSED("refused", R.string.answer_refused, false),
    FAILED("failed", R.string.answer_failed, true),
    LOCKED(null, R.string.answer_locked, true),
    ;

    /** Nothing is left to do: the notification leaves by itself. */
    val settled get() = this == ANSWERED || this == GONE

    companion object {
        fun of(wire: String): AnswerResult = entries.find { it.wire == wire } ?: FAILED
    }
}
