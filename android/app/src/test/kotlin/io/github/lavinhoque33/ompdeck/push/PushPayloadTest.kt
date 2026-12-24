package io.github.lavinhoque33.ompdeck.push

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PushPayloadTest {
    private val now = 1_800_000_000_000L
    private val ttl = PushPayload.TTL_MS
    private val skew = PushPayload.SKEW_MS

    private fun parse(json: String, at: Long = now) = PushPayload.parse(json.toByteArray(Charsets.UTF_8), DESKTOP_A, at)

    private fun ok(json: String, at: Long = now): PushNotification = (parse(json, at) as ParsedPayload.Ok).notification

    private fun error(json: String, at: Long = now): PayloadError = (parse(json, at) as ParsedPayload.Rejected).error

    @Test
    fun readsTheGatewaysDeclarativePayload() {
        val n = ok(Sender.payload(now + ttl, title = "OmpDeck", body = "Finished", tag = "s-1"))
        assertEquals("OmpDeck", n.title)
        assertEquals("Finished", n.body)
        assertEquals("s-1", n.tag)
        assertFalse(n.silent)
        assertEquals("/#s=abc&d=$DESKTOP_A", n.navigate)
        assertEquals(DESKTOP_A, n.desktop)
    }

    @Test
    fun expiryWindowIsEnforced() {
        assertEquals(PayloadError.EXPIRED, error(Sender.payload(now - skew - 1)))
        assertTrue(parse(Sender.payload(now - skew)) is ParsedPayload.Ok)
        assertTrue(parse(Sender.payload(now + ttl + skew)) is ParsedPayload.Ok)
        assertEquals(PayloadError.TOO_FAR_IN_FUTURE, error(Sender.payload(now + ttl + skew + 1)))
        // A gateway-clock timestamp from the Unix epoch era is expired, not "fine".
        assertEquals(PayloadError.EXPIRED, error(Sender.payload(1)))
    }

    @Test
    fun expiryIsRequiredAndMustBeAnInteger() {
        val noExpiry = """{"web_push":8030,"notification":{"title":"t"}}"""
        assertEquals(PayloadError.MALFORMED, error(noExpiry))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t"},"expires_unix_ms":"${now + 1000}"}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t"},"expires_unix_ms":${now + 1000}.5}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t"},"expires_unix_ms":0}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t"},"expires_unix_ms":-5}"""))
    }

    @Test
    fun rejectsPayloadsThatAreNotTheDeclarativeShape() {
        val e = now + ttl
        assertEquals(PayloadError.MALFORMED, error("not json"))
        assertEquals(PayloadError.MALFORMED, error("""{"notification":{"title":"t"},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":1,"notification":{"title":"t"},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":"8030","notification":{"title":"t"},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":"x","expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":""},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"  \n"},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":5},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t","body":5},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t","silent":"yes"},"expires_unix_ms":$e}"""))
        assertEquals(PayloadError.MALFORMED, error("""{"web_push":8030,"notification":{"title":"t","tag":7},"expires_unix_ms":$e}"""))
        val huge = "x".repeat(PushPayload.MAX_PAYLOAD_BYTES)
        assertEquals(PayloadError.MALFORMED, error(Sender.payload(e, body = huge)))
    }

    @Test
    fun optionalFieldsDefaultAndTextIsBounded() {
        val n = ok("""{"web_push":8030,"notification":{"title":"t"},"expires_unix_ms":${now + ttl}}""")
        assertEquals("", n.body)
        assertNull(n.tag)
        assertFalse(n.silent)
        assertEquals("/#d=$DESKTOP_A", n.navigate)

        val long = ok(Sender.payload(now + ttl, title = "T".repeat(500), body = "b".repeat(3000)))
        assertEquals(PushPayload.MAX_TITLE, long.title.length)
        assertEquals(PushPayload.MAX_BODY, long.body.length)
        val controls = ok("""{"web_push":8030,"notification":{"title":"a\u0007b","body":"x\u0000y\nz"},"expires_unix_ms":${now + ttl}}""")
        assertEquals("ab", controls.title)
        assertEquals("xy\nz", controls.body)
    }

    @Test
    fun aQuestionBringsItsAnswersAsButtons() {
        fun withActions(actions: String) =
            """{"web_push":8030,"notification":{"title":"t","actions":$actions},"expires_unix_ms":${now + ttl}}"""
        val allow = """{"action":"dG9r_ZW4-","title":"Allow","unlock":true}"""
        val deny = """{"action":"YWJj","title":"Deny"}"""
        val read = ok(withActions("[$allow,$deny]")).actions
        assertEquals(listOf("dG9r_ZW4-", "YWJj"), read.map { it.token })
        assertEquals(listOf("Allow", "Deny"), read.map { it.title })
        assertEquals("letting something happen asks for an unlock", listOf(true, false), read.map { it.unlock })
        assertTrue(ok("""{"web_push":8030,"notification":{"title":"t"},"expires_unix_ms":${now + ttl}}""").actions.isEmpty())
        for (bad in listOf(
            """"Deny"""",
            """["Deny"]""",
            "[$allow,$deny,$deny,$deny]",
            """[$deny,{"action":"YWJj"}]""",
            """[$deny,{"action":"","title":"x"}]""",
            """[$deny,{"action":"a b","title":"x"}]""",
            """[$deny,{"action":"${"a".repeat(65)}","title":"x"}]""",
            """[$deny,{"action":"YWJj","title":" "}]""",
            """[$deny,{"action":"YWJj","title":"x","unlock":"no"}]""",
        )) {
            assertEquals(bad, PayloadError.MALFORMED, error(withActions(bad)))
        }
    }

    @Test
    fun navigationKeepsTheHashAndNamesTheRightDesktop() {
        assertEquals("/#d=$DESKTOP_A", PushPayload.navigate("https://relay.example.com/", DESKTOP_A))
        assertEquals("/#s=abc%20d&d=$DESKTOP_A", PushPayload.navigate("https://relay.example.com/#s=abc%20d", DESKTOP_A))
        assertEquals(
            "/#route=conversation&live=k1&d=$DESKTOP_A",
            PushPayload.navigate("https://relay.example.com:8443/#route=conversation&live=k1", DESKTOP_A),
        )
        // A `d` the sender (or an attacker-controlled payload) put in the hash never survives: the phone decides the desktop.
        assertEquals("/#s=1&d=$DESKTOP_A", PushPayload.navigate("https://r.example/#d=$DESKTOP_B&s=1&d=zz", DESKTOP_A))
        // Query and path are dropped: the app is a bundle, only its hash routes.
        assertEquals("/#s=1&d=$DESKTOP_A", PushPayload.navigate("https://r.example/some/path?x=1#s=1", DESKTOP_A))
    }

    @Test
    fun navigationRefusesAnythingButAnHttpsUrl() {
        val fallback = "/#d=$DESKTOP_A"
        for (bad in listOf(
            "http://r.example/#s=1",
            "javascript:alert(1)",
            "intent://x#Intent;scheme=https;end",
            "file:///etc/passwd#s=1",
            "https://user:pw@r.example/#s=1",
            "//r.example/#s=1",
            "/#s=1",
            "https:///#s=1",
            "https://r.example/#s=<script>",
            "https://r.example/#" + "a".repeat(PushPayload.MAX_HASH + 1),
            "",
        )) {
            assertEquals(bad, fallback, PushPayload.navigate(bad, DESKTOP_A))
        }
        assertEquals(fallback, PushPayload.navigate(null, DESKTOP_A))
        assertEquals(fallback, PushPayload.navigate(42, DESKTOP_A))
    }

    private fun ongoing(fields: String, expires: Long = now + PushPayload.WORK_TTL_MS) =
        parse("""{"web_push":8030,"ongoing":$fields,"expires_unix_ms":$expires}""")

    private fun work(fields: String) = (ongoing(fields) as ParsedPayload.Work).work

    @Test
    fun theOngoingStateIsReadAndItsLinksStayInTheApp() {
        val w = work("""{"working":2,"waiting":1,"current":"Fix\u0007 it: Tests","since_unix_ms":17,"navigate":"https://r.example/#s=a","needs":"https://r.example/#s=b"}""")
        assertEquals(listOf(2, 1), listOf(w.working, w.waiting))
        assertEquals("Fix it: Tests", w.current)
        assertEquals(17L, w.sinceMs)
        assertEquals("/#s=a&d=$DESKTOP_A", w.navigate)
        assertEquals("/#s=b&d=$DESKTOP_A", w.needs)
        assertEquals(now + PushPayload.WORK_TTL_MS, w.untilMs)

        val end = work("""{"working":0,"waiting":0}""")
        assertTrue(end.ended && end.sinceMs == null && end.needs == null)
        assertEquals("/#d=$DESKTOP_A", work("""{"working":1,"waiting":0,"navigate":"javascript:alert(1)"}""").navigate)
    }

    @Test
    fun aMalformedOngoingStateIsRefused() {
        for (bad in listOf(
            "null", "7", "{}", """{"working":1}""", """{"working":-1,"waiting":0}""", """{"working":"1","waiting":0}""",
            """{"working":1,"waiting":0,"current":5}""", """{"working":1,"waiting":0,"since_unix_ms":"now"}""", """{"working":1,"waiting":0,"needs":1}""",
        )) {
            assertEquals(bad, PayloadError.MALFORMED, (ongoing(bad) as ParsedPayload.Rejected).error)
        }
        val fine = """{"working":1,"waiting":0}"""
        assertEquals(PayloadError.TOO_FAR_IN_FUTURE, (ongoing(fine, now + PushPayload.WORK_TTL_MS + PushPayload.SKEW_MS + 1) as ParsedPayload.Rejected).error)
        assertEquals(PayloadError.EXPIRED, (ongoing(fine, now - PushPayload.SKEW_MS - 1) as ParsedPayload.Rejected).error)
    }
}
