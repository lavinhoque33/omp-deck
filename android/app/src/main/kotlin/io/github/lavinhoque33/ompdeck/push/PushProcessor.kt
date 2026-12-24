package io.github.lavinhoque33.ompdeck.push

import java.io.IOException

enum class RejectReason { MALFORMED_ENVELOPE, UNKNOWN_DESKTOP, AUTH_FAILED, BAD_PAYLOAD, EXPIRED, TOO_FAR_IN_FUTURE, REPLAY, STORE_UNAVAILABLE }

enum class SuppressReason { DESKTOP_VISIBLE, NOTIFICATIONS_DISABLED, DISMISSED }

sealed interface PushOutcome {
    class Shown(val notificationTag: String) : PushOutcome

    /** The ongoing notification of a desktop is gone. */
    data object Ended : PushOutcome

    class Suppressed(val reason: SuppressReason) : PushOutcome

    class Rejected(val reason: RejectReason) : PushOutcome
}

interface NotificationSink {
    /** Posts the local notification; [title] already carries the desktop label. Returns its tag, or null when the system will not show it. */
    fun show(notification: PushNotification, title: String, nonceText: String): String?

    /** Shows the state of [work], or removes its notification; [label] names the desktop when there are several. */
    fun work(work: PushWork, label: String?): PushOutcome
}

/**
 * One FCM data message, end to end: envelope fields -> key of exactly the named desktop -> AES-GCM verification ->
 * payload validation and expiry -> replay check -> visibility suppression -> local notification. The ongoing
 * notification is a state, not an alert: only the newest message counts, and it is kept true while the app is open too.
 * Anything that fails
 * is dropped silently (no plaintext fallback, no notification), and no secret is ever logged.
 */
class PushProcessor(
    private val store: PushStore,
    private val presence: Presence,
    private val sink: NotificationSink,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    private class Stop(val reason: RejectReason) : Exception(null, null, false, false)

    private class Accepted(val envelope: PushEnvelope, val payload: ParsedPayload.Valid, val labels: Map<String, String>)

    fun process(data: Map<String, String>): PushOutcome {
        val accepted = try {
            accept(data)
        } catch (stop: Stop) {
            return PushOutcome.Rejected(stop.reason)
        } catch (_: IOException) {
            return PushOutcome.Rejected(RejectReason.STORE_UNAVAILABLE)
        }
        val desktop = accepted.envelope.desktop
        val label = if (accepted.labels.size >= 2) accepted.labels[desktop] else null
        val notification = when (val payload = accepted.payload) {
            is ParsedPayload.Work -> return sink.work(payload.work, hostOf(label))
            is ParsedPayload.Ok -> payload.notification
        }
        if (presence.isVisible(desktop)) return PushOutcome.Suppressed(SuppressReason.DESKTOP_VISIBLE)
        val tag = sink.show(notification, titleWithLabel(notification.title, label), accepted.envelope.nonceText)
            ?: return PushOutcome.Suppressed(SuppressReason.NOTIFICATIONS_DISABLED)
        return PushOutcome.Shown(tag)
    }

    private fun accept(data: Map<String, String>): Accepted {
        val envelope = PushEnvelope.parse(data) ?: throw Stop(RejectReason.MALFORMED_ENVELOPE)
        val key = store.keyFor(envelope.desktop) ?: throw Stop(RejectReason.UNKNOWN_DESKTOP)
        val plain = try {
            envelope.decrypt(key)
        } finally {
            key.fill(0)
        } ?: throw Stop(RejectReason.AUTH_FAILED)
        val valid = when (val parsed = PushPayload.parse(plain, envelope.desktop, clock())) {
            is ParsedPayload.Valid -> parsed
            is ParsedPayload.Rejected -> throw Stop(
                when (parsed.error) {
                    PayloadError.MALFORMED -> RejectReason.BAD_PAYLOAD
                    PayloadError.EXPIRED -> RejectReason.EXPIRED
                    PayloadError.TOO_FAR_IN_FUTURE -> RejectReason.TOO_FAR_IN_FUTURE
                },
            )
        }
        val fresh = when (valid) {
            // Only authenticated, valid, unexpired pushes enter the replay cache, so garbage cannot fill it.
            is ParsedPayload.Ok -> store.registerNonce(envelope.desktop, envelope.nonceText, valid.expiresAtMs + PushPayload.SKEW_MS)
            // An older state, or the same one again.
            is ParsedPayload.Work -> store.advanceWork(envelope.desktop, valid.work.untilMs)
        }
        if (!fresh) throw Stop(RejectReason.REPLAY)
        return Accepted(envelope, valid, store.labels())
    }

    companion object {
        /** `<title> — <label>`; the gateway's default label "OmpDeck on <host>" loses its "OmpDeck on " (the title says OmpDeck). */
        fun titleWithLabel(title: String, label: String?): String {
            val name = hostOf(label) ?: return title
            return "$title — $name"
        }

        private fun hostOf(label: String?): String? = label?.removePrefix("OmpDeck on ")?.ifEmpty { null }
    }
}
