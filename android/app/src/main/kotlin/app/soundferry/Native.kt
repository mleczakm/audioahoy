package app.soundferry

/** The Rust core. See `android/native/src/bridge.rs`. */
object Native {
    init {
        System.loadLibrary("soundferry")
    }

    /** Starts the core on first use. Returns an error message, or null. */
    @JvmStatic external fun configure(json: String): String?
    @JvmStatic external fun connect(json: String): String?
    @JvmStatic external fun disconnect()
    @JvmStatic external fun scan()
    @JvmStatic external fun status(): String
    @JvmStatic external fun presets(): String
    @JvmStatic external fun pushSystemAudio(pcm: FloatArray, samples: Int, rate: Int)
}
