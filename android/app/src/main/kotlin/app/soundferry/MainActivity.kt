package app.soundferry

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.media.AudioManager
import android.media.projection.MediaProjectionManager
import android.net.ConnectivityManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.Spinner
import android.widget.Switch
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.net.Inet4Address
import java.util.Locale
import kotlin.math.log10
import kotlin.math.max

private val CARD = BuildConfig.CARD
private val FIELD = BuildConfig.FIELD
private const val TEXT = 0xFFE8EEF1.toInt()
private val DIM = BuildConfig.MUTED
private val LAMP = BuildConfig.ACCENT
private const val BAD = 0xFFFF8A7A.toInt()
private val DARK = BuildConfig.BACKGROUND

private const val ASK_PROJECTION = 1
private const val ASK_PERMISSION = 2

internal fun tr(en: String, pl: String) = if (BuildConfig.POLISH) pl else en

@SuppressLint("SetTextI18n", "UseSwitchCompatOrMaterialCode")
class MainActivity : Activity() {
    private lateinit var settings: Settings
    private val handler = Handler(Looper.getMainLooper())

    private lateinit var peers: LinearLayout
    private lateinit var addr: EditText
    private lateinit var addrPin: EditText
    private lateinit var connect: Button
    private lateinit var status: TextView
    private lateinit var sound: LinearLayout
    private lateinit var pin: TextView
    private lateinit var codeRow: LinearLayout
    private lateinit var address: TextView
    private lateinit var share: Switch
    private lateinit var accept: Switch
    private var shownPeers = ""
    private var ticks = 0
    private var busy = false
    private var localError: String? = null
    /** Continues what the user asked for once permissions are settled. */
    private var afterPermission: ((Boolean) -> Unit)? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        settings = Settings(this)
        volumeControlStream = AudioManager.STREAM_MUSIC
        // Consent to record other apps ends with the process, so sharing them
        // cannot carry over from last time.
        if (settings.share && settings.shareSource == "system" && !RelayService.projecting) settings.share = false
        localError = Native.configure(settings.hostJson())
        setContentView(build())
    }

    override fun onResume() {
        super.onResume()
        if (settings.hosting && allowed(settings)) RelayService.start(this)
        handler.post(refresh)
    }

    override fun onPause() {
        handler.removeCallbacks(refresh)
        super.onPause()
    }

    // ---- Layout ----

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    private fun build(): View {
        val page = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
        }
        page.card(tr("Connect to another device", "Połącz z urządzeniem")) {
            peers = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
            addView(peers)
            val row = LinearLayout(context)
            addr = field(tr("Address", "Adres"), settings.addr, InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
            addrPin = field(tr("Code, if asked", "Kod (opcjonalny)"), settings.addrPin, InputType.TYPE_CLASS_NUMBER)
            row.addView(addr, LinearLayout.LayoutParams(0, dp(48), 3f).apply { rightMargin = dp(8) })
            row.addView(addrPin, LinearLayout.LayoutParams(0, dp(48), 2f))
            addView(row, spaced())
            toggle(tr("Listen to it on this phone", "Słuchaj na telefonie"), settings.listen) { on, _ -> settings.listen = on }
            toggle(tr("Send it this phone's sound", "Wysyłaj dźwięk telefonu"), settings.talk) { on, _ -> settings.talk = on }
            choice(SOURCES.map { it.second }, SOURCES.indexOfFirst { it.first == settings.talkSource }) { settings.talkSource = SOURCES[it].first }
            toggle(tr("If it goes away, switch to another one I’ve used", "Po utracie połączenia wybierz inne znane urządzenie"), settings.autoSwitch) { on, _ -> settings.autoSwitch = on }
            label(tr("Quality", "Jakość"), DIM)
            choice(Native.presets().split("\n"), settings.quality) { settings.quality = it }
            label(tr("Delay", "Opóźnienie"), DIM)
            choice(DELAYS.map { it.second }, DELAYS.indexOfFirst { it.first == settings.latency }) {
                if (settings.latency != DELAYS[it].first) {
                    settings.latency = DELAYS[it].first
                    apply()
                }
            }
            connect = Button(context).apply {
                isAllCaps = false
                textSize = 16f
                setTypeface(typeface, Typeface.BOLD)
                background = round(LAMP, 12)
                setTextColor(DARK)
                stateListAnimator = null
                setOnClickListener { if (busy) Native.disconnect() else connectNow() }
            }
            addView(connect, LinearLayout.LayoutParams(MATCH_PARENT, dp(52)).apply { topMargin = dp(12) })
            status = label("", DIM)
        }
        page.card(tr("Sound", "Dźwięk")) { sound = this }
        page.card(tr("This phone", "Ten telefon")) {
            label(Build.MODEL, LAMP).apply { textSize = 24f; setTypeface(typeface, Typeface.BOLD) }
            address = label("", TEXT).apply { setTextIsSelectable(true) }
            share = toggle(tr("Others can listen to", "Udostępniaj dźwięk"), settings.share) { on, v -> setSharing(on, v) }
            choice(SOURCES.map { it.second }, SOURCES.indexOfFirst { it.first == settings.shareSource }) {
                if (settings.shareSource != SOURCES[it].first) {
                    settings.shareSource = SOURCES[it].first
                    if (settings.share) setSharing(true, share)
                }
            }
            accept = toggle(tr("Others can send sound here", "Odbieraj dźwięk"), settings.accept) { on, _ ->
                settings.accept = on
                apply()
                if (on) withPermissions(false) { RelayService.start(this@MainActivity) }
            }
            toggle(tr("Ask for a code", "Wymagaj kodu"), settings.codeOn) { on, _ ->
                settings.codeOn = on
                apply()
                codeRow.visibility = if (on) View.VISIBLE else View.GONE
            }
            codeRow = LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                visibility = if (settings.codeOn) View.VISIBLE else View.GONE
            }
            addView(codeRow)
            pin = codeRow.label("", LAMP).apply {
                textSize = 32f
                typeface = Typeface.MONOSPACE
                setTextIsSelectable(true)
            }
            codeRow.addView(Button(context).apply {
                text = tr("New code", "Nowy kod")
                isAllCaps = false
                setTextColor(TEXT)
                background = round(FIELD, 12)
                stateListAnimator = null
                setOnClickListener { settings.newPin(); apply() }
            }, LinearLayout.LayoutParams(WRAP_CONTENT, dp(48)).apply { topMargin = dp(8) })
        }
        return ScrollView(this).apply {
            clipToPadding = false
            isFillViewport = true
            addView(page)
            setOnApplyWindowInsetsListener { v, insets ->
                if (Build.VERSION.SDK_INT >= 30) {
                    val i = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime() or WindowInsets.Type.displayCutout())
                    v.setPadding(i.left, i.top, i.right, i.bottom)
                } else {
                    @Suppress("DEPRECATION")
                    v.setPadding(insets.systemWindowInsetLeft, insets.systemWindowInsetTop, insets.systemWindowInsetRight, insets.systemWindowInsetBottom)
                }
                insets
            }
        }
    }

    private fun round(color: Int, radius: Int) = GradientDrawable().apply { setColor(color); cornerRadius = dp(radius).toFloat() }

    private fun spaced() = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = dp(8) }

    private fun LinearLayout.card(title: String, fill: LinearLayout.() -> Unit) {
        val c = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            background = round(CARD, 18)
            setPadding(dp(18), dp(16), dp(18), dp(18))
        }
        c.label(title, TEXT).apply {
            textSize = 19f
            setTypeface(typeface, Typeface.BOLD)
            if (Build.VERSION.SDK_INT >= 28) isAccessibilityHeading = true
        }
        val body = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
        body.fill()
        c.addView(body)
        addView(c, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { bottomMargin = dp(12) })
    }

    private fun LinearLayout.label(s: String, color: Int) = TextView(context).also {
        it.text = s
        it.textSize = 15f
        it.setTextColor(color)
        addView(it, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = dp(6) })
    }

    private fun field(hint: String, value: String, type: Int) = EditText(this).apply {
        this.hint = hint
        inputType = type
        setText(value)
        setTextColor(TEXT)
        setHintTextColor(DIM)
        setSingleLine()
        background = round(FIELD, 10)
        setPadding(dp(14), 0, dp(14), 0)
    }

    private fun LinearLayout.toggle(text: String, on: Boolean, change: (Boolean, Switch) -> Unit) = Switch(context).also { s ->
        s.text = text
        s.textSize = 16f
        s.setTextColor(TEXT)
        s.isChecked = on
        s.minHeight = dp(48)
        // Only taps count, not changes made by the code itself.
        s.setOnClickListener { change(s.isChecked, s) }
        addView(s, spaced())
    }

    private fun LinearLayout.choice(items: List<String>, selected: Int, pick: (Int) -> Unit) {
        val s = Spinner(context)
        s.adapter = ArrayAdapter(context, android.R.layout.simple_spinner_item, items)
            .apply { setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item) }
        s.setSelection(selected.coerceIn(0, items.size - 1))
        s.backgroundTintList = ColorStateList.valueOf(DIM)
        s.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(p: AdapterView<*>?, v: View?, i: Int, id: Long) = pick(i)
            override fun onNothingSelected(p: AdapterView<*>?) = Unit
        }
        addView(s, LinearLayout.LayoutParams(MATCH_PARENT, dp(48)))
    }

    // ---- Actions ----

    private fun apply() {
        localError = Native.configure(settings.hostJson())
    }

    private fun connectNow() {
        settings.addr = addr.text.toString().trim()
        settings.addrPin = addrPin.text.toString().trim()
        localError = when {
            settings.addr.isEmpty() -> tr("Pick a device or type its address", "Wybierz urządzenie lub wpisz jego adres")
            !settings.listen && !settings.talk -> tr("Turn on listening, sending, or both", "Włącz odbiór lub wysyłanie dźwięku")
            else -> null
        }
        if (localError != null) return
        val go = {
            localError = Native.connect(settings.connectJson())
            if (localError == null) RelayService.start(this)
        }
        if (settings.talk) withSource(settings.talkSource) { ok -> if (ok) go() } else withPermissions(false) { go() }
    }

    private fun setSharing(on: Boolean, v: Switch) {
        if (!on) {
            settings.share = false
            apply()
            return
        }
        withSource(settings.shareSource) { ok ->
            settings.share = ok
            v.isChecked = ok
            apply()
            if (ok) RelayService.start(this)
        }
    }

    /** Gets whatever Android requires to record this source, then calls [then]. */
    private fun withSource(source: String, then: (Boolean) -> Unit) {
        if (source == "system" && Build.VERSION.SDK_INT < 29) {
            localError = tr("Sending sound from other apps needs Android 10 or newer", "Do wysyłania dźwięku z innych aplikacji potrzebujesz Androida 10 lub nowszego")
            then(false)
            return
        }
        withPermissions(true) { ok ->
            if (!ok) {
                localError = tr("Allow microphone access in Android settings. Android also requires it to record other apps", "Zezwól na dostęp do mikrofonu w ustawieniach Androida. To pozwolenie jest też wymagane przy nagrywaniu innych aplikacji.")
                then(false)
            } else if (source == "system" && !RelayService.projecting) {
                afterPermission = then
                @Suppress("DEPRECATION")
                startActivityForResult(getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent(), ASK_PROJECTION)
            } else {
                then(true)
            }
        }
    }

    private fun granted(p: String) = checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    private fun allowed(s: Settings) = !RelayService.usesMicrophone(s) || granted(Manifest.permission.RECORD_AUDIO)

    /** Notifications are asked for but optional; [record] is not. */
    private fun withPermissions(record: Boolean, then: (Boolean) -> Unit) {
        val need = buildList {
            if (record && !granted(Manifest.permission.RECORD_AUDIO)) add(Manifest.permission.RECORD_AUDIO)
            if (Build.VERSION.SDK_INT >= 33 && !granted(Manifest.permission.POST_NOTIFICATIONS)) add(Manifest.permission.POST_NOTIFICATIONS)
        }
        val done = { _: Boolean -> then(!record || granted(Manifest.permission.RECORD_AUDIO)) }
        if (need.isEmpty()) {
            done(true)
        } else {
            afterPermission = done
            requestPermissions(need.toTypedArray(), ASK_PERMISSION)
        }
    }

    override fun onRequestPermissionsResult(code: Int, names: Array<out String>, results: IntArray) {
        if (code == ASK_PERMISSION) afterPermission.also { afterPermission = null }?.invoke(true)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        if (code != ASK_PROJECTION) return
        val ok = result == RESULT_OK && data != null
        if (ok) RelayService.start(this, data) else localError = tr("Android needs your permission to share sound from other apps", "Zezwól na udostępnianie dźwięku z innych aplikacji")
        afterPermission.also { afterPermission = null }?.invoke(ok)
    }

    // ---- Live status ----

    private val refresh = object : Runnable {
        override fun run() {
            if (ticks++ % 12 == 0) {
                Native.scan()
                val port = JSONObject(Native.status()).optInt("port")
                address.text = tr("Address  ", "Adres  ") + (localIp() ?: tr("no network", "brak sieci")) + if (port == 48800) "" else ":$port"
            }
            show(JSONObject(Native.status()))
            handler.postDelayed(this, 250)
        }
    }

    private fun localIp(): String? {
        val cm = getSystemService(ConnectivityManager::class.java)
        return cm.getLinkProperties(cm.activeNetwork)?.linkAddresses?.map { it.address }?.firstOrNull { it is Inet4Address }?.hostAddress
    }

    private fun show(s: JSONObject) {
        val link = s.optString("link", "Idle")
        busy = link == "Connecting" || link == "Connected" || link == "Reconnecting"
        connect.text = if (busy) tr("Disconnect", "Rozłącz") else tr("Connect", "Połącz")
        val problem = RelayService.lastError ?: localError ?: if (s.isNull("message")) null else s.optString("message")
        status.setTextColor(if (problem != null) BAD else DIM)
        status.text = problem ?: when (link) {
            "Connecting" -> tr("Connecting...", "Łączenie…")
            "Connected" -> tr("Connected", "Połączono")
            "Reconnecting" -> tr("Connection lost. Trying again...", "Utracono połączenie. Ponawiam próbę…")
            else -> ""
        }
        if (busy) localError = null
        pin.text = settings.pin.chunked(3).joinToString(" ")
        // The notification's Stop button can turn these off.
        if (share.isChecked != settings.share && afterPermission == null) share.isChecked = settings.share
        if (accept.isChecked != settings.accept) accept.isChecked = settings.accept
        showPeers(s.optJSONArray("peers") ?: JSONArray())
        showSessions(s.optJSONArray("sessions") ?: JSONArray())
    }

    private fun showPeers(list: JSONArray) {
        if (list.toString() == shownPeers) return
        shownPeers = list.toString()
        peers.removeAllViews()
        if (list.length() == 0) peers.label(tr("Looking for devices on this network...", "Wyszukiwanie urządzeń w sieci…"), DIM)
        for (i in 0 until list.length()) {
            val p = list.getJSONObject(i)
            peers.addView(Button(this).apply {
                text = "${p.getString("name")}   ${p.getString("addr").removeSuffix(":48800")}" + if (p.optBoolean("needs_code")) tr("   (code)", "   (kod)") else ""
                isAllCaps = false
                setTextColor(TEXT)
                background = round(FIELD, 10)
                stateListAnimator = null
                setOnClickListener {
                    addr.setText(p.getString("addr"))
                    if (p.optBoolean("needs_code")) addrPin.requestFocus() else addrPin.setText("")
                }
            }, LinearLayout.LayoutParams(MATCH_PARENT, dp(48)).apply { topMargin = dp(8) })
        }
    }

    private fun showSessions(list: JSONArray) {
        sound.removeAllViews()
        if (list.length() == 0) sound.label(tr("Nothing is connected yet.", "Brak połączonych urządzeń."), DIM)
        for (i in 0 until list.length()) {
            val s = list.getJSONObject(i)
            sound.label(s.optString("peer").ifEmpty { s.optString("address") }, TEXT)
            val player = s.optJSONObject("player")
            s.optJSONObject("receiving")?.let { c ->
                if (player == null) return@let
                val delay = player.optDouble("buffer_ms") + s.optDouble("rtt_ms") / 2
                val lost = player.optLong("lost")
                sound.label(tr("Receiving ${describe(c)}, ${delay.toInt()} ms delay", "Odbiór ${describe(c)}, opóźnienie ${delay.toInt()} ms") + if (lost > 0) tr(", $lost packets lost", ", utracone pakiety: $lost") else "", DIM)
                val pk = player.optJSONArray("peak")
                sound.meter(max(pk?.optDouble(0) ?: 0.0, pk?.optDouble(1) ?: 0.0))
            }
            s.optJSONObject("sending")?.let { c ->
                sound.label(tr("Sending ", "Wysyłanie ") + describe(c), DIM)
                sound.meter(s.optDouble("send_peak"))
            }
            if (!s.isNull("error")) sound.label(s.optString("error"), BAD)
        }
    }

    private fun LinearLayout.meter(peak: Double) {
        val bar = ProgressBar(context, null, android.R.attr.progressBarStyleHorizontal)
        bar.max = 60
        bar.progress = (20 * log10(max(peak, 1e-6)) + 60).toInt().coerceIn(0, 60)
        bar.progressTintList = ColorStateList.valueOf(LAMP)
        bar.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        addView(bar, LinearLayout.LayoutParams(MATCH_PARENT, dp(14)))
    }

    private fun describe(c: JSONObject): String {
        val khz = String.format(Locale.ROOT, "%.1f", c.optInt("rate") / 1000.0).removeSuffix(".0")
        return when (c.optString("codec")) {
            "Opus" -> "Opus ${c.optInt("bitrate") / 1000} kbps"
            "Pcm16" -> "16-bit $khz kHz"
            "Pcm24" -> "24-bit $khz kHz"
            else -> "32-bit $khz kHz"
        }
    }

    private companion object {
        val SOURCES = listOf("mic" to tr("Microphone", "Mikrofon"), "system" to tr("Sound from other apps", "Dźwięk z innych aplikacji"))
        val DELAYS = listOf("Low" to tr("Low: video, games, calls", "Niskie – filmy, gry i rozmowy"), "Balanced" to tr("Balanced: everyday listening", "Średnie – codzienne słuchanie"), "Stable" to tr("Stable: music on weak Wi-Fi", "Stabilne – muzyka przy słabym Wi-Fi"),
            "Roaming" to tr("Roaming: moving around, 3 s behind", "Roaming – w ruchu, opóźnienie 3 s"))
    }
}
