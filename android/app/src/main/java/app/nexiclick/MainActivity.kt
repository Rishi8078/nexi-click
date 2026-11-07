package app.nexiclick

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.net.http.SslError
import android.os.Bundle
import android.text.InputType
import android.util.Base64
import android.view.WindowInsets
import android.webkit.SslErrorHandler
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import android.widget.FrameLayout
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import java.net.HttpURLConnection
import java.net.URL
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import kotlin.concurrent.thread

/**
 * The phone remote, loaded straight from the PC over HTTPS. The PC's own certificate authority
 * is trusted by this app only (saved when you pair), so the page counts as secure and gets the
 * motion sensors, with no profile or certificate installed on the phone.
 */
class MainActivity : Activity() {
    private lateinit var web: WebView
    private val prefs by lazy { getSharedPreferences("pc", MODE_PRIVATE) }
    private var dialog: AlertDialog? = null

    /** "192.168.0.117:6776" of the paired PC. */
    private val address get() = prefs.getString("address", null)

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        web = WebView(this).apply {
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true // the pairing session lives in localStorage
            setBackgroundColor(NIGHT)
            webViewClient = Client()
        }
        // Edge to edge: keep the page clear of the status bar, navigation bar and keyboard.
        val frame = FrameLayout(this).apply { addView(web) }
        frame.setOnApplyWindowInsetsListener { v, insets ->
            val types = WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime()
            val i = insets.getInsets(types)
            v.setPadding(i.left, i.top, i.right, i.bottom)
            insets
        }
        setContentView(frame)
        address?.let { open(it, null) } ?: scan()
    }

    @Deprecated("Back still goes back inside the page first")
    override fun onBackPressed() {
        if (web.canGoBack()) web.goBack() else super.onBackPressed()
    }

    private fun open(address: String, code: String?) {
        dialog?.dismiss()
        web.loadUrl("https://$address/" + (code?.let { "?pairCode=" + Uri.encode(it) } ?: ""))
    }

    /** Saves the PC's CA (fetched from the PC itself, so the first pairing is trust on first use), then opens it. */
    private fun pair(address: String, code: String?) {
        thread {
            val ca = runCatching {
                val c = URL("http://$address/ca.crt").openConnection() as HttpURLConnection
                c.connectTimeout = 4000
                c.readTimeout = 4000
                c.inputStream.use { parseCert(it.readBytes()) }
            }.getOrNull()
            runOnUiThread {
                if (ca == null) {
                    problem("Can't reach Nexi Click at $address. Check that it's running on your PC and that both are on the same Wi-Fi.")
                } else {
                    prefs.edit().putString("address", address).putString("ca", b64(ca.encoded)).apply()
                    open(address, code)
                }
            }
        }
    }

    private fun scan() {
        GmsBarcodeScanning.getClient(this).startScan()
            .addOnSuccessListener { fromQr(it.rawValue) }
            .addOnCanceledListener { askAddress() }
            .addOnFailureListener { askAddress() }
    }

    /** The QR code on the PC is its pairing link, e.g. http://192.168.0.117:6776/?pairCode=123456. */
    private fun fromQr(text: String?) {
        val uri = text?.let(Uri::parse)
        val host = uri?.authority
        if (host == null || uri.scheme !in setOf("http", "https")) {
            problem("That QR code isn't from Nexi Click. Scan the one on your PC.")
            return
        }
        pair(host, uri.getQueryParameter("pairCode"))
    }

    private fun askAddress() {
        val field = EditText(this).apply {
            hint = "192.168.0.117:6776"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setText(address ?: "")
        }
        val box = FrameLayout(this).apply {
            val pad = (20 * resources.displayMetrics.density).toInt()
            setPadding(pad, 0, pad, 0)
            addView(field)
        }
        show(
            AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                .setTitle("Connect to your PC")
                .setMessage("Type the address shown on your PC, under the QR code.")
                .setView(box)
                .setPositiveButton("Connect") { _, _ ->
                    val typed = field.text.toString().trim().substringAfter("://").trimEnd('/')
                    when {
                        typed.isEmpty() -> askAddress()
                        ':' in typed -> pair(typed, null)
                        else -> pair("$typed:6776", null)
                    }
                }
                .setNeutralButton("Scan QR code") { _, _ -> scan() }
        )
    }

    private fun problem(message: String) {
        show(
            AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                .setMessage(message)
                .setPositiveButton("Try again") { _, _ -> address?.let { open(it, null) } ?: scan() }
                .setNeutralButton("Scan QR code") { _, _ -> scan() }
                .setNegativeButton("Type address") { _, _ -> askAddress() }
        )
    }

    private fun show(builder: AlertDialog.Builder) {
        dialog?.dismiss()
        dialog = builder.setCancelable(false).show()
    }

    private inner class Client : WebViewClient() {
        /** Accepts only the paired PC's certificate: signed by its saved CA, valid, and for this address. */
        override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
            val leaf = error.certificate.x509Certificate
            val ca = prefs.getString("ca", null)?.let { parseCert(Base64.decode(it, Base64.NO_WRAP)) }
            val ours = Uri.parse(error.url).authority == address &&
                !error.hasError(SslError.SSL_IDMISMATCH) &&
                leaf != null && ca != null &&
                runCatching { leaf.verify(ca.publicKey); leaf.checkValidity() }.isSuccess
            if (ours) {
                handler.proceed()
            } else {
                handler.cancel()
                problem("Your PC's security certificate changed, so this app stopped trusting it. If you reinstalled Nexi Click on the PC, scan its QR code again.")
            }
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (request.isForMainFrame) problem("Can't reach your PC (${error.description}). Check that Nexi Click is running and that both are on the same Wi-Fi.")
        }

        /** Links to anywhere but the PC open in the browser. */
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            if (request.url.authority == address) return false
            runCatching { startActivity(Intent(Intent.ACTION_VIEW, request.url)) }
            return true
        }
    }

    private companion object {
        const val NIGHT = 0xFF000000.toInt()
        fun parseCert(bytes: ByteArray) =
            CertificateFactory.getInstance("X.509").generateCertificate(bytes.inputStream()) as X509Certificate
        fun b64(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.NO_WRAP)
    }
}
