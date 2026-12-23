package io.github.lavinhoque33.ompdeck.web

import android.annotation.SuppressLint
import android.webkit.WebSettings

/** The settings of every WebView that runs the bundled page: scripts and storage of the app's own origin, nothing else. */
object LockedDown {
    @SuppressLint("SetJavaScriptEnabled") // The bundled page is the app; only it ever loads there (see UrlPolicy).
    fun apply(settings: WebSettings) {
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        settings.mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        settings.javaScriptCanOpenWindowsAutomatically = false
        settings.setSupportMultipleWindows(true)
        settings.setGeolocationEnabled(false)
        settings.setSupportZoom(false)
        settings.builtInZoomControls = false
        settings.mediaPlaybackRequiresUserGesture = true
    }
}
