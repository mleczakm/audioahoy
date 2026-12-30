package app.soundferry

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/** Activity and foreground service both run their UI callbacks on the main thread. */
internal object Languages {
    private lateinit var entries: List<JSONObject>
    private lateinit var english: JSONObject
    private lateinit var originals: Map<String, String>
    var index = 0
        private set
    val names get() = entries.map { it.getString("name") }

    fun load(context: Context, preference: String) {
        if (!::entries.isInitialized) {
            val catalog = JSONArray(context.assets.open("catalog.json").bufferedReader().use { it.readText() })
            entries = List(catalog.length()) { catalog.getJSONObject(it) }
            english = entries.first().getJSONObject("strings")
            originals = english.keys().asSequence().associateBy { english.getString(it) }
        }
        val wanted = entries.indexOfFirst { it.getString("code") == preference }
        val fallback = entries.indexOfFirst { it.getString("code") == BuildConfig.DEFAULT_LANGUAGE }
        select(if (wanted >= 0) wanted else fallback.coerceAtLeast(0))
    }

    fun select(i: Int): String {
        index = i
        return entries[i].getString("code")
    }

    fun text(key: String) = entries[index].getJSONObject("strings").optString(key, english.optString(key, key))

    fun translate(message: String) = originals[message]?.let { text(it) } ?: message
}

internal fun tr(key: String) = Languages.text(key)
