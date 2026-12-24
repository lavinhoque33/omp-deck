package io.github.lavinhoque33.ompdeck.push

import io.github.lavinhoque33.ompdeck.bridge.Text
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.net.URI
import java.net.URISyntaxException

/** An answer of the question a push is about: a button that sends [token] back, after an unlock when [unlock]. */
class PushAction(val token: String, val title: String, val unlock: Boolean)

/** What a push shows: [navigate] is a path and hash of the app (`/` or `/#…`, already naming [desktop] in the hash). */
class PushNotification(
    val desktop: String,
    val title: String,
    val body: String,
    val navigate: String,
    val tag: String?,
    val silent: Boolean,
    val actions: List<PushAction>,
)

/**
 * What a desktop is working on, for its one ongoing notification: [working] sessions, [waiting] for the user, the
 * longest-running session's [current] work (only when the user lets titles through) and when its turn began. The
 * links are paths of the app like [PushNotification.navigate]. [untilMs], the payload's expiry, is how long this is
 * believed; it rises with every message of a desktop, so it orders them too.
 */
class PushWork(
    val desktop: String,
    val working: Int,
    val waiting: Int,
    val current: String,
    val sinceMs: Long?,
    val navigate: String,
    val needs: String?,
    val untilMs: Long,
) {
    val ended get() = working == 0 && waiting == 0
}

enum class PayloadError { MALFORMED, EXPIRED, TOO_FAR_IN_FUTURE }

sealed interface ParsedPayload {
    sealed interface Valid : ParsedPayload

    /** [expiresAtMs] is the gateway's `expires_unix_ms`. */
    class Ok(val notification: PushNotification, val expiresAtMs: Long) : Valid

    class Work(val work: PushWork) : Valid

    class Rejected(val error: PayloadError) : ParsedPayload
}

/**
 * The decrypted declarative payload `{web_push: 8030, notification: {title, body, navigate, tag, silent,
 * actions: [{action, title, unlock}]}, expires_unix_ms}` (the Web Push payload plus the expiry the gateway adds for
 * FCM), or `{web_push: 8030, ongoing: {working, waiting, current, since_unix_ms, navigate, needs}, expires_unix_ms}`
 * for the ongoing notification, where both counts being 0 ends it. It is authenticated by the envelope, but still validated: types, sizes and the expiry window.
 */
object PushPayload {
    const val WEB_PUSH_MARKER = 8030
    const val MAX_PAYLOAD_BYTES = 4096
    const val MAX_TITLE = 200
    const val MAX_BODY = 1000
    const val MAX_TAG = 128
    const val MAX_NAVIGATE = 2048
    const val MAX_HASH = 1024

    /** Buttons Android shows on a notification. */
    const val MAX_ACTIONS = 3
    const val MAX_ACTION_TITLE = 40
    private val ACTION_TOKEN = Regex("[A-Za-z0-9_-]{1,64}")

    /** The gateway's FCM lifetime: `expires_unix_ms` is the enqueue time plus this. */
    const val TTL_MS = 3_600_000L

    /** The same for the ongoing notification, which is believed for as long. */
    const val WORK_TTL_MS = 12 * 3_600_000L
    const val MAX_CURRENT = 200
    private const val MAX_SESSIONS = 10_000L

    /** Tolerated difference between the phone's and the desktop's clocks, each way. */
    const val SKEW_MS = 5 * 60_000L

    private val HASH_CHARS = Regex("[A-Za-z0-9._~%!$'()*+,;:@/?=&-]*")

    fun parse(plain: ByteArray, desktop: String, nowMs: Long): ParsedPayload {
        if (plain.size > MAX_PAYLOAD_BYTES) return ParsedPayload.Rejected(PayloadError.MALFORMED)
        val root = try {
            JSONObject(String(plain, Charsets.UTF_8))
        } catch (_: JSONException) {
            return ParsedPayload.Rejected(PayloadError.MALFORMED)
        }
        if (integer(root.opt("web_push")) != WEB_PUSH_MARKER.toLong()) return ParsedPayload.Rejected(PayloadError.MALFORMED)
        val expires = integer(root.opt("expires_unix_ms")) ?: return ParsedPayload.Rejected(PayloadError.MALFORMED)
        if (expires <= 0) return ParsedPayload.Rejected(PayloadError.MALFORMED)
        if (nowMs > expires + SKEW_MS) return ParsedPayload.Rejected(PayloadError.EXPIRED)
        val ongoing = root.opt("ongoing")
        val ttl = if (ongoing == null) TTL_MS else WORK_TTL_MS
        if (expires > nowMs + ttl + SKEW_MS) return ParsedPayload.Rejected(PayloadError.TOO_FAR_IN_FUTURE)
        if (ongoing != null) {
            val work = work(ongoing as? JSONObject, desktop, expires) ?: return ParsedPayload.Rejected(PayloadError.MALFORMED)
            return ParsedPayload.Work(work)
        }

        val notification = root.opt("notification") as? JSONObject ?: return ParsedPayload.Rejected(PayloadError.MALFORMED)
        val title = notification.opt("title") as? String ?: return ParsedPayload.Rejected(PayloadError.MALFORMED)
        val cleanTitle = Text.clean(title, MAX_TITLE, keepNewlines = false)
        if (cleanTitle.isEmpty()) return ParsedPayload.Rejected(PayloadError.MALFORMED)
        val body = when (val value = notification.opt("body")) {
            null, JSONObject.NULL -> ""
            is String -> Text.clean(value, MAX_BODY, keepNewlines = true)
            else -> return ParsedPayload.Rejected(PayloadError.MALFORMED)
        }
        val tag = when (val value = notification.opt("tag")) {
            null, JSONObject.NULL -> null
            is String -> Text.clean(value, MAX_TAG, keepNewlines = false).ifEmpty { null }
            else -> return ParsedPayload.Rejected(PayloadError.MALFORMED)
        }
        val silent = when (val value = notification.opt("silent")) {
            null, JSONObject.NULL -> false
            is Boolean -> value
            else -> return ParsedPayload.Rejected(PayloadError.MALFORMED)
        }
        val actions = when (val value = notification.opt("actions")) {
            null, JSONObject.NULL -> emptyList()
            is JSONArray -> actions(value) ?: return ParsedPayload.Rejected(PayloadError.MALFORMED)
            else -> return ParsedPayload.Rejected(PayloadError.MALFORMED)
        }
        return ParsedPayload.Ok(
            PushNotification(desktop, cleanTitle, body, navigate(notification.opt("navigate"), desktop), tag, silent, actions),
            expires,
        )
    }

    private fun work(value: JSONObject?, desktop: String, expires: Long): PushWork? {
        val working = integer(value?.opt("working"))?.takeIf { it in 0..MAX_SESSIONS } ?: return null
        val waiting = integer(value?.opt("waiting"))?.takeIf { it in 0..MAX_SESSIONS } ?: return null
        val current = when (val text = value?.opt("current")) {
            null -> ""
            is String -> Text.clean(text, MAX_CURRENT, keepNewlines = false)
            else -> return null
        }
        val since = when (val at = value?.opt("since_unix_ms")) {
            null -> null
            else -> integer(at)?.takeIf { it > 0 } ?: return null
        }
        val needs = when (val link = value?.opt("needs")) {
            null -> null
            is String -> navigate(link, desktop)
            else -> return null
        }
        return PushWork(
            desktop,
            working.toInt(),
            waiting.toInt(),
            current,
            since,
            navigate(value?.opt("navigate"), desktop),
            needs,
            expires,
        )
    }

    /** The question's answers, or null when one of them is malformed (a question never loses single answers). */
    private fun actions(values: JSONArray): List<PushAction>? {
        if (values.length() > MAX_ACTIONS) return null
        return (0 until values.length()).map { index ->
            val value = values.opt(index) as? JSONObject ?: return null
            val token = value.opt("action") as? String ?: return null
            val title = Text.clean(value.opt("title") as? String ?: return null, MAX_ACTION_TITLE, keepNewlines = false)
            if (!ACTION_TOKEN.matches(token) || title.isEmpty()) return null
            val unlock = when (val flag = value.opt("unlock")) {
                null -> false
                is Boolean -> flag
                else -> return null
            }
            PushAction(token, title, unlock)
        }
    }

    /** An integral JSON number (`8030`, not `8030.0` or `"8030"`), or null. */
    private fun integer(value: Any?): Long? = when (value) {
        is Int -> value.toLong()
        is Long -> value
        else -> null
    }

    /**
     * The in-app destination of the payload's `navigate` (an absolute `https://` URL on the relay's origin): the
     * origin is dropped (the app is served from its own bundle), the hash is kept with any `d` parameter replaced by
     * `d=<desktop>` so the tap opens that desktop. Anything that is not such a URL becomes `/#d=<desktop>`.
     */
    fun navigate(value: Any?, desktop: String): String {
        val fallback = "/#d=$desktop"
        if (value !is String || value.length > MAX_NAVIGATE) return fallback
        val uri = try {
            URI(value)
        } catch (_: URISyntaxException) {
            return fallback
        }
        if (uri.scheme != "https" || uri.rawUserInfo != null || uri.host.isNullOrEmpty()) return fallback
        val hash = uri.rawFragment.orEmpty()
        if (hash.length > MAX_HASH || !HASH_CHARS.matches(hash)) return fallback
        val kept = hash.split('&').filter { it.isNotEmpty() && it.substringBefore('=') != "d" }
        return "/#" + (kept + "d=$desktop").joinToString("&")
    }
}
