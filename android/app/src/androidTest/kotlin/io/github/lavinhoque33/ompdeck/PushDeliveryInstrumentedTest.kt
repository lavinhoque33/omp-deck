package io.github.lavinhoque33.ompdeck

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.service.notification.StatusBarNotification
import androidx.test.platform.app.InstrumentationRegistry
import com.google.firebase.messaging.RemoteMessage
import io.github.lavinhoque33.ompdeck.push.AnswerResult
import io.github.lavinhoque33.ompdeck.push.Base64Url
import io.github.lavinhoque33.ompdeck.push.Notifier
import io.github.lavinhoque33.ompdeck.push.OmpDeckMessagingService
import io.github.lavinhoque33.ompdeck.push.Presence
import io.github.lavinhoque33.ompdeck.push.PushAction
import io.github.lavinhoque33.ompdeck.push.PushNotification
import io.github.lavinhoque33.ompdeck.push.PushRuntime
import io.github.lavinhoque33.ompdeck.push.Shown
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * An FCM data message injected into the real service, through the Keystore-sealed store and Android notifier,
 * without an Activity: authentication, replay, suppression and lock-screen privacy. BridgeInstrumentedTest covers
 * authenticated open routes; a real notification-shade tap is part of the live FCM smoke.
 */
class PushDeliveryInstrumentedTest {
    private class TestService : OmpDeckMessagingService() {
        fun attach(context: Context) = attachBaseContext(context)
    }

    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context = instrumentation.targetContext
    private val runtime = PushRuntime.get(context)
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val random = SecureRandom()
    private val service = TestService().also { it.attach(context) }

    // Random desktop ids: the real store may hold the user's own desktops, which must stay untouched.
    private val desktop = hex()
    private val otherDesktop = hex()
    private lateinit var key: ByteArray
    private lateinit var savedLabels: Map<String, String>

    private fun hex() = ByteArray(32).also(random::nextBytes).joinToString("") { "%02x".format(it) }

    @Before
    fun setUp() {
        // Granted at install (`installation` block in app/build.gradle.kts): no UiAutomation involved.
        assertEquals(
            "POST_NOTIFICATIONS must be granted at install; grant it with `adb shell pm grant ${context.packageName} android.permission.POST_NOTIFICATIONS`",
            PackageManager.PERMISSION_GRANTED,
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS),
        )
        savedLabels = runtime.store.labels()
        key = runtime.store.getOrCreateKey(desktop)!!
        Presence.shared.set(null, false)
        cancelOurs()
    }

    @After
    fun tearDown() {
        cancelOurs()
        runtime.store.forget(desktop)
        runtime.store.forget(otherDesktop)
        runtime.store.replaceLabels(savedLabels)
        Presence.shared.set(null, false)
        Presence.shared.setStarted(false)
    }

    /** Ours on screen. Android posts and cancels in order but later, so a marker posted last tells when it is done. */
    private fun ours(): List<StatusBarNotification> {
        runtime.notifier.ensureChannel()
        val marker = Notification.Builder(context, Notifier.CHANNEL_ID).setSmallIcon(R.drawable.ic_stat_ompdeck).setGroup("test").build()
        val tag = "test:${hex()}"
        manager.notify(tag, Notifier.NOTIFICATION_ID, marker)
        val deadline = System.currentTimeMillis() + 10_000
        var active = manager.activeNotifications
        while (active.none { it.tag == tag }) {
            assertTrue("the marker was not posted", System.currentTimeMillis() < deadline)
            Thread.sleep(20)
            active = manager.activeNotifications
        }
        manager.cancel(tag, Notifier.NOTIFICATION_ID)
        return active.filter { it.tag?.startsWith("$desktop:") == true || it.tag?.startsWith("$otherDesktop:") == true }
    }

    private fun cancelOurs() = ours().forEach { manager.cancel(it.tag, it.id) }

    /** Android drops updates of a notification while an app posts more than five a second, as [ours] does. */
    private fun calmDown() = Thread.sleep(2_000)

    private fun payload(expires: Long = System.currentTimeMillis() + 3_600_000, navigate: String = "https://relay.example.com/#s=session-1", tag: String = "turn-1") =
        """{"web_push":8030,"notification":{"title":"OmpDeck","body":"Session finished","navigate":"$navigate","tag":"$tag","silent":false},"expires_unix_ms":$expires}"""

    private fun seal(plain: String, nonce: ByteArray, forDesktop: String = desktop, withKey: ByteArray = key): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(withKey, "AES"), GCMParameterSpec(128, nonce))
        cipher.updateAAD("ompdeck-android-push-v1:$forDesktop".toByteArray())
        return Base64Url.encode(cipher.doFinal(plain.toByteArray()))
    }

    /** A question of the desktop with its two answers. */
    private fun question(tag: String = "ask-1", token: String = "tokenA") = JSONObject(payload(tag = tag)).apply {
        getJSONObject("notification").put(
            "actions",
            JSONArray()
                .put(JSONObject().put("action", "$token-deny").put("title", "Deny"))
                .put(JSONObject().put("action", "$token-allow").put("title", "Allow").put("unlock", true)),
        )
    }.toString()

    private fun textOf(posted: StatusBarNotification) =
        posted.notification.extras.getCharSequence(Notification.EXTRA_TEXT).toString()

    private fun nonce() = ByteArray(12).also(random::nextBytes)

    private fun message(
        plain: String = payload(),
        nonce: ByteArray = nonce(),
        claimed: String = desktop,
        sealedFor: String = desktop,
        withKey: ByteArray = key,
        tamper: Boolean = false,
    ): RemoteMessage {
        var ciphertext = seal(plain, nonce, sealedFor, withKey)
        if (tamper) ciphertext = (if (ciphertext[0] == 'A') "B" else "A") + ciphertext.drop(1)
        return RemoteMessage.Builder("ompdeck-test@fcm.googleapis.com")
            .setData(mapOf("v" to "1", "desktop" to claimed, "nonce" to Base64Url.encode(nonce), "ciphertext" to ciphertext))
            .build()
    }

    @Test
    fun aValidPushBecomesAPrivateNotification() {
        service.onMessageReceived(message())

        val posted = ours().single()
        assertEquals("$desktop:turn-1", posted.tag)
        val notification = posted.notification
        assertEquals("OmpDeck", notification.extras.getString(Notification.EXTRA_TITLE))
        assertEquals("Session finished", notification.extras.getCharSequence(Notification.EXTRA_TEXT).toString())
        assertEquals(Notification.VISIBILITY_PRIVATE, notification.visibility)
        // The lock screen sees a generic version, never the session text.
        val publicText = notification.publicVersion.extras.getCharSequence(Notification.EXTRA_TEXT).toString()
        assertTrue(publicText != "Session finished")
    }


    @Test
    fun forgedWrongDesktopExpiredAndTamperedPushesShowNothing() {
        // Authentic bytes for another desktop's AAD, relabelled to ours.
        service.onMessageReceived(message(claimed = desktop, sealedFor = otherDesktop))
        // Ciphertext for our desktop moved to a desktop we do not know.
        service.onMessageReceived(message(claimed = otherDesktop, sealedFor = desktop))
        // A flipped ciphertext byte.
        service.onMessageReceived(message(tamper = true))
        // Encrypted under a key that is not ours.
        service.onMessageReceived(message(withKey = ByteArray(32) { 5 }))
        // Valid crypto but already expired.
        service.onMessageReceived(message(plain = payload(expires = System.currentTimeMillis() - 20 * 60_000)))
        // Plaintext FCM (no envelope at all) is not understood.
        service.onMessageReceived(
            RemoteMessage.Builder("ompdeck-test@fcm.googleapis.com").setData(mapOf("title" to "x", "body" to "leak")).build(),
        )
        assertEquals(emptyList<String>(), ours().map { it.tag })
    }

    @Test
    fun aQuestionHasItsAnswersAndAllowNeedsAnUnlock() {
        service.onMessageReceived(message(question()))

        val posted = ours().single().notification
        assertEquals(listOf("Deny", "Allow"), posted.actions.map { it.title.toString() })
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            assertEquals(listOf(false, true), posted.actions.map { it.isAuthenticationRequired })
        }
        // The lock screen's version has no buttons to press.
        assertNull(posted.publicVersion.actions)
    }

    /** The whole way of a press: the service, the bundled page without a window, its verdict, the notification. */
    @Test
    fun anAnswerForADesktopThisPhoneDoesNotKnowSaysSo() {
        service.onMessageReceived(message(question()))
        val press = ours().single().notification.actions.first().actionIntent
        calmDown()
        press.send()

        val said = context.getString(R.string.answer_unpaired)
        val deadline = System.currentTimeMillis() + 25_000
        while (System.currentTimeMillis() < deadline && manager.activeNotifications.none { textOf(it).startsWith(said) }) Thread.sleep(100)
        val posted = ours().single()
        assertEquals("$said\nSession finished", textOf(posted))
        assertNull("nothing is left to press", posted.notification.actions)
        // The service and its own notification are gone with the last answer.
        while (System.currentTimeMillis() < deadline && manager.activeNotifications.any { it.id == Notifier.ANSWERING_ID }) Thread.sleep(100)
        assertTrue(manager.activeNotifications.none { it.id == Notifier.ANSWERING_ID })
    }

    @Test
    fun aVerdictNeverReplacesTheNextQuestion() {
        val shown = Shown(
            PushNotification(desktop, "OmpDeck", "First question", "/#d=$desktop", "ask-1", false, listOf(PushAction("tokenA-deny", "Deny", false))),
            "OmpDeck",
            Notifier.tagFor(desktop, "ask-1", ""),
        )
        val action = shown.notification.actions.single()
        calmDown()
        runtime.notifier.showSending(shown, action)
        assertTrue(textOf(ours().single()).endsWith("First question"))
        service.onMessageReceived(message(question(token = "tokenB")))
        runtime.notifier.showResult(shown, action, AnswerResult.ANSWERED)
        assertEquals("Session finished", textOf(ours().single()))
        assertEquals(2, ours().single().notification.actions.size)

        // Dismissed while on its way: an answer that arrived stays quiet, trouble comes back with its buttons.
        runtime.notifier.showSending(shown, action)
        cancelOurs()
        assertEquals(0, ours().size)
        runtime.notifier.showResult(shown, action, AnswerResult.ANSWERED)
        assertEquals(0, ours().size)
        runtime.notifier.showSending(shown, action)
        cancelOurs()
        assertEquals(0, ours().size)
        runtime.notifier.showResult(shown, action, AnswerResult.OFFLINE)
        assertEquals(1, ours().single().notification.actions.size)
    }

    @Test
    fun aDuplicateNonceIsPostedOnce() {
        val n = nonce()
        service.onMessageReceived(message(nonce = n))
        assertEquals(1, ours().size)
        cancelOurs()
        service.onMessageReceived(message(nonce = n))
        assertEquals("replay must not pop up again", 0, ours().size)
        service.onMessageReceived(message(nonce = nonce()))
        assertEquals(1, ours().size)
    }

    @Test
    fun theDesktopBeingWatchedIsSilentOthersAreNot() {
        runtime.store.getOrCreateKey(otherDesktop)!!.let { otherKey ->
            Presence.shared.setStarted(true)
            Presence.shared.set(desktop, true)
            service.onMessageReceived(message())
            assertEquals(0, ours().size)
            service.onMessageReceived(message(claimed = otherDesktop, sealedFor = otherDesktop, withKey = otherKey, plain = payload(tag = "t2")))
            assertEquals(listOf("$otherDesktop:t2"), ours().map { it.tag })
        }
    }

    @Test
    fun twoDesktopsKeepTheirOwnNotificationsAndTitles() {
        val otherKey = runtime.store.getOrCreateKey(otherDesktop)!!
        runtime.store.replaceLabels(mapOf(desktop to "OmpDeck on work", otherDesktop to "Home PC"))
        service.onMessageReceived(message(plain = payload(tag = "same")))
        service.onMessageReceived(message(claimed = otherDesktop, sealedFor = otherDesktop, withKey = otherKey, plain = payload(tag = "same")))

        val byTag = ours().associateBy { it.tag }
        assertEquals(setOf("$desktop:same", "$otherDesktop:same"), byTag.keys)
        assertEquals("OmpDeck — work", byTag.getValue("$desktop:same").notification.extras.getString(Notification.EXTRA_TITLE))
        assertEquals("OmpDeck — Home PC", byTag.getValue("$otherDesktop:same").notification.extras.getString(Notification.EXTRA_TITLE))
    }

    private fun work(sent: Long, state: String) =
        message("""{"web_push":8030,"ongoing":{$state},"expires_unix_ms":${sent + 12 * 3_600_000}}""")

    @Test
    fun theOngoingNotificationFollowsTheDesktopSilentlyAndGoesWhenItIsDone() {
        val now = System.currentTimeMillis()
        val since = now - 90_000
        val busy = """"working":2,"waiting":1,"current":"Fix the parser: Write tests","since_unix_ms":$since,"navigate":"https://r.example/#s=a","needs":"https://r.example/#s=b""""
        service.onMessageReceived(work(now, busy))
        val posted = ours().single()
        assertEquals("$desktop:work", posted.tag)
        val n = posted.notification
        assertEquals("2 sessions working · 1 waiting for you", n.extras.getCharSequence(Notification.EXTRA_TITLE).toString())
        assertEquals("Fix the parser: Write tests", textOf(posted))
        assertTrue(n.flags and Notification.FLAG_ONGOING_EVENT != 0)
        assertTrue("Android runs the clock", n.extras.getBoolean(Notification.EXTRA_SHOW_CHRONOMETER))
        assertEquals(since, n.`when`)
        assertEquals(listOf("Open", "Needs you"), n.actions.map { it.title.toString() })
        assertTrue("two destinations", n.actions[0].actionIntent != n.actions[1].actionIntent)
        assertEquals(NotificationManager.IMPORTANCE_LOW, manager.getNotificationChannel(n.channelId).importance)
        assertEquals(Notification.VISIBILITY_PRIVATE, n.visibility)
        assertTrue(n.publicVersion.extras.getCharSequence(Notification.EXTRA_TEXT).toString() != textOf(posted))
        calmDown()

        // The desktop on screen keeps it true, and an event has its own notification beside it.
        Presence.shared.setStarted(true)
        Presence.shared.set(desktop, true)
        service.onMessageReceived(work(now + 1, """"working":1,"waiting":0,"navigate":"https://r.example/#s=a""""))
        assertEquals("1 session working", ours().single().notification.extras.getCharSequence(Notification.EXTRA_TITLE).toString())
        Presence.shared.set(null, false)
        service.onMessageReceived(message())
        assertEquals(2, ours().size)
        calmDown()

        // Swiped away: it stays away until the work has ended once.
        manager.cancel("$desktop:work", Notifier.WORK_ID)
        service.onMessageReceived(work(now + 2, busy))
        assertEquals(listOf("$desktop:turn-1"), ours().map { it.tag })
        service.onMessageReceived(work(now + 3, """"working":0,"waiting":0"""))
        service.onMessageReceived(work(now + 4, busy))
        assertEquals(2, ours().size)
        // An older state arrives last.
        service.onMessageReceived(work(now + 6, """"working":0,"waiting":0"""))
        service.onMessageReceived(work(now + 5, busy))
        assertEquals(listOf("$desktop:turn-1"), ours().map { it.tag })
    }

    @Test
    fun forgettingADesktopDismissesItsNotificationsAndStopsNewOnes() {
        val otherKey = runtime.store.getOrCreateKey(otherDesktop)!!
        service.onMessageReceived(message())
        service.onMessageReceived(message(claimed = otherDesktop, sealedFor = otherDesktop, withKey = otherKey))
        assertEquals(2, ours().size)

        runtime.store.forget(desktop)
        runtime.notifier.cancelDesktop(desktop)
        assertEquals(listOf(otherDesktop), ours().map { it.tag!!.substringBefore(':') })

        service.onMessageReceived(message())
        assertEquals("a revoked desktop gets no notification", 1, ours().size)
        assertNull(runtime.store.keyFor(desktop))
        assertNotNull(runtime.store.keyFor(otherDesktop))
    }
}
