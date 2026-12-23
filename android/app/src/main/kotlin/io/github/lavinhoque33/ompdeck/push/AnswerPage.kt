package io.github.lavinhoque33.ompdeck.push

import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import io.github.lavinhoque33.ompdeck.web.AppAssets
import io.github.lavinhoque33.ompdeck.web.LockedDown
import io.github.lavinhoque33.ompdeck.web.UrlPolicy
import org.json.JSONException
import org.json.JSONObject

/**
 * The bundled `answer.html` in a WebView without a window. The pairing keys and the encrypted relay connection
 * live in the web app; this hands it one answer at a time and hears what became of each. Main thread only.
 */
class AnswerPage(
    context: Context,
    /** A verdict for the answer sent as `id`. */
    private val onResult: (id: Int, result: AnswerResult) -> Unit,
    /** The page is gone: nothing sent to it will be heard of again. */
    private val onGone: () -> Unit,
) {
    private val assets = AppAssets(context.assets)
    private val main = Handler(Looper.getMainLooper())
    private var proxy: JavaScriptReplyProxy? = null
    private val waiting = mutableListOf<String>()
    private val view: WebView

    init {
        check(WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) { "WebView is too old" }
        view = WebView(context)
        LockedDown.apply(view.settings)
        WebViewCompat.addWebMessageListener(view, BRIDGE_NAME, setOf(UrlPolicy.ORIGIN)) { _, message, _, isMainFrame, reply ->
            if (isMainFrame && message.type == WebMessageCompat.TYPE_STRING) heard(message.data.orEmpty(), reply)
        }
        view.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? =
                assets.intercept(request.url)

            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean = true

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                main.post(onGone)
                return true
            }
        }
        view.loadUrl(Uri.parse(UrlPolicy.ORIGIN).buildUpon().appendPath("answer.html").build().toString())
    }

    fun answer(id: Int, desktop: String, token: String) {
        val job = JSONObject().put("id", id).put("desktop", desktop).put("token", token).toString()
        proxy?.postMessage(job) ?: waiting.add(job)
    }

    fun destroy() = view.destroy()

    private fun heard(text: String, reply: JavaScriptReplyProxy) {
        val message = try {
            JSONObject(text)
        } catch (_: JSONException) {
            return
        }
        if (message.optBoolean("ready")) {
            proxy = reply
            waiting.forEach(reply::postMessage)
            waiting.clear()
        } else {
            onResult(message.optInt("id"), AnswerResult.of(message.optString("result")))
        }
    }

    private companion object {
        const val BRIDGE_NAME = "OmpDeckAnswer"
    }
}
