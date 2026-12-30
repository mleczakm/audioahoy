package app.soundferry

import android.content.Context
import android.os.Build
import org.json.JSONObject
import java.security.SecureRandom

/** User choices, saved in this app's private storage. */
class Settings(context: Context) {
    private val p = context.applicationContext.getSharedPreferences("settings", Context.MODE_PRIVATE)

    var addr: String by Text("addr", "")
    var addrPin: String by Text("addrPin", "")
    var listen: Boolean by Flag("listen", true)
    var talk: Boolean by Flag("talk", false)
    /** "mic" or "system" (sound from other apps). */
    var talkSource: String by Text("talkSource", "mic")
    var latency: String by Text("latency", "Balanced")
    var quality: Int
        get() = p.getInt("quality", 1)
        set(v) = p.edit().putInt("quality", v).apply()

    var share: Boolean by Flag("share", false)
    var shareSource: String by Text("shareSource", "mic")
    var accept: Boolean by Flag("accept", false)

    /** Ask others for [pin]. Off by default: this is meant for home networks. */
    var codeOn: Boolean by Flag("codeOn", false)

    val pin: String
        get() = p.getString("pin", null) ?: newPin()

    fun newPin(): String {
        val s = "%06d".format(java.util.Locale.ROOT, SecureRandom().nextInt(1_000_000))
        p.edit().putString("pin", s).apply()
        return s
    }

    val hosting get() = share || accept

    fun hostJson(): String = JSONObject()
        .put("name", Build.MODEL)
        .put("pin", if (codeOn) pin else "")
        .put("share", if (share) shareSource else JSONObject.NULL)
        .put("accept", accept)
        .put("latency", latency)
        .toString()

    fun connectJson(): String = JSONObject()
        .put("addr", addr)
        .put("pin", addrPin)
        .put("listen", listen)
        .put("talk", if (talk) talkSource else JSONObject.NULL)
        .put("quality", quality)
        .put("latency", latency)
        .toString()

    private inner class Text(val key: String, val default: String) {
        operator fun getValue(o: Any?, q: kotlin.reflect.KProperty<*>): String = p.getString(key, default) ?: default
        operator fun setValue(o: Any?, q: kotlin.reflect.KProperty<*>, v: String) = p.edit().putString(key, v).apply()
    }

    private inner class Flag(val key: String, val default: Boolean) {
        operator fun getValue(o: Any?, q: kotlin.reflect.KProperty<*>): Boolean = p.getBoolean(key, default)
        operator fun setValue(o: Any?, q: kotlin.reflect.KProperty<*>, v: Boolean) = p.edit().putBoolean(key, v).apply()
    }
}
