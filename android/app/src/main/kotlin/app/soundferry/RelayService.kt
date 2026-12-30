package app.soundferry

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import org.json.JSONObject
import java.io.IOException
import kotlin.concurrent.thread

/**
 * Keeps sound flowing while the app is in the background. The audio itself is
 * handled in Rust; this holds the notification, the Wi-Fi and CPU locks, and
 * the recording of other apps' sound.
 */
class RelayService : Service() {
    private lateinit var settings: Settings
    private val handler = Handler(Looper.getMainLooper())
    private var wake: PowerManager.WakeLock? = null
    private var wifi = emptyList<WifiManager.WifiLock>()
    private var multicast: WifiManager.MulticastLock? = null
    private var projection: MediaProjection? = null
    @Volatile private var recording = false
    private var shownText = ""
    private var lostAt: Long? = null

    private val screenOn = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = Native.networkChanged()
    }
    /** Set once the socket has been tied to Wi-Fi; see [tieToWifi]. */
    private var tied = false

    private val wifiWatch = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            // A tied socket must be moved to each new Wi-Fi connection.
            handler.postDelayed({ tieToWifi(network) }, if (tied) 0 else 3000)
        }
        // Also called when the phone moves between mesh points and gets a new address.
        override fun onLinkPropertiesChanged(network: Network, link: LinkProperties) = Native.networkChanged()
    }

    /**
     * When Wi-Fi has no internet, Android sends everything over mobile data,
     * where devices at home can't be reached. Tying the socket to Wi-Fi fixes
     * that. It is only done when needed, because a tied socket can't use USB
     * tethering.
     */
    private fun tieToWifi(network: Network) {
        val cm = getSystemService(ConnectivityManager::class.java)
        val onMobile = cm.getNetworkCapabilities(cm.activeNetwork)?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true
        val fd = Native.socketFd()
        if (fd < 0 || !(tied || onMobile)) return
        try {
            ParcelFileDescriptor.fromFd(fd).use { network.bindSocket(it.fileDescriptor) }
            tied = true
            Native.networkChanged()
        } catch (e: IOException) {
            Log.w(getString(R.string.app_name), "Wi-Fi went away again", e)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    @Suppress("DEPRECATION")
    override fun onCreate() {
        super.onCreate()
        settings = Settings(this)
        getSystemService(NotificationManager::class.java)
            .createNotificationChannel(NotificationChannel(CHANNEL, tr("Connection", "Połączenie"), NotificationManager.IMPORTANCE_LOW))
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        // Low-latency mode only counts while the screen is on; the older mode
        // keeps Wi-Fi awake with the screen off.
        val modes = mutableListOf(WifiManager.WIFI_MODE_FULL_HIGH_PERF)
        if (Build.VERSION.SDK_INT >= 29) modes += WifiManager.WIFI_MODE_FULL_LOW_LATENCY
        wifi = modes.map { m -> wm.createWifiLock(m, "$packageName$m").apply { acquire() } }
        // Without this, phones ignore the broadcasts other devices use to find them.
        multicast = wm.createMulticastLock(packageName).apply { acquire() }
        @SuppressLint("WakelockTimeout")
        wake = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "$packageName:relay").apply { setReferenceCounted(false); acquire() }
        registerReceiver(screenOn, IntentFilter(Intent.ACTION_SCREEN_ON))
        getSystemService(ConnectivityManager::class.java)
            .registerNetworkCallback(NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build(), wifiWatch, handler)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) {
            settings.share = false
            settings.accept = false
            Native.disconnect()
            Native.configure(settings.hostJson())
            stopSelf()
            return START_NOT_STICKY
        }
        val consent = if (Build.VERSION.SDK_INT >= 33) {
            intent?.getParcelableExtra(CONSENT, Intent::class.java)
        } else {
            @Suppress("DEPRECATION") intent?.getParcelableExtra(CONSENT)
        }
        try {
            goForeground(consent != null || projection != null)
            if (consent != null && Build.VERSION.SDK_INT >= 29) recordOtherApps(consent)
        } catch (e: RuntimeException) {
            // Android refuses when a permission was withdrawn in the meantime.
            lastError = e.message
            stopSelf()
            return START_NOT_STICKY
        }
        handler.removeCallbacks(watch)
        handler.postDelayed(watch, 2000)
        return START_NOT_STICKY
    }

    private fun goForeground(projecting: Boolean) {
        val n = notification(tr("Ready", "Gotowe"))
        if (Build.VERSION.SDK_INT < 29) {
            startForeground(ID, n)
            return
        }
        var type = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
        if (Build.VERSION.SDK_INT >= 30 && usesMicrophone(settings)) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        if (projecting) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        startForeground(ID, n, type)
    }

    /** Stops the service once nothing is connected and nothing is offered. */
    private val watch = object : Runnable {
        override fun run() {
            val s = JSONObject(Native.status())
            val link = s.optString("link", "Idle")
            s.optJSONArray("known")?.let { if (it.length() > 0) settings.known = it.toString() }
            val sessions = s.optJSONArray("sessions")
            val n = sessions?.length() ?: 0
            if (n == 0 && !settings.hosting && (link == "Idle" || link == "Failed")) {
                stopSelf()
                return
            }
            // Nothing to play for half an hour: let the phone sleep. Joining Wi-Fi
            // or turning the screen on starts the search again.
            if (link != "Reconnecting") lostAt = null else if (lostAt == null) lostAt = SystemClock.elapsedRealtime()
            val asleep = lostAt?.let { SystemClock.elapsedRealtime() - it > 30 * 60_000 } == true
            @SuppressLint("WakelockTimeout")
            if (asleep && !settings.hosting) wake?.release() else wake?.acquire()
            val text = when {
                link == "Reconnecting" -> tr("Connection lost. Trying again...", "Utracono połączenie. Ponawiam próbę…")
                n == 1 -> tr("Connected to ", "Połączono z ") + sessions!!.getJSONObject(0).optString("peer")
                n > 1 -> tr("Connected to $n devices", "Połączone urządzenia: $n")
                else -> tr("Ready for other devices to connect", "Gotowy do połączenia z innymi urządzeniami")
            }
            if (text != shownText) {
                shownText = text
                getSystemService(NotificationManager::class.java).notify(ID, notification(text))
            }
            handler.postDelayed(this, 1000)
        }
    }

    private fun notification(text: String): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, RelayService::class.java).setAction(STOP), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .addAction(Notification.Action.Builder(null, tr("Stop", "Zatrzymaj"), stop).build())
            .build()
    }

    @SuppressLint("MissingPermission")
    @android.annotation.TargetApi(29)
    private fun recordOtherApps(consent: Intent) {
        stopRecording()
        val mp = getSystemService(MediaProjectionManager::class.java)
            .getMediaProjection(android.app.Activity.RESULT_OK, consent) ?: return
        projection = mp
        mp.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() {
                recording = false
                if (projection === mp) projection = null
                projecting = false
                // Stopped from Android's status bar: stop offering it too.
                if (settings.share && settings.shareSource == "system") {
                    settings.share = false
                    Native.configure(settings.hostJson())
                }
            }
        }, handler)
        val config = AudioPlaybackCaptureConfiguration.Builder(mp)
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
            .addMatchingUsage(AudioAttributes.USAGE_GAME)
            .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
            .excludeUid(android.os.Process.myUid()) // never send back what we are playing
            .build()
        val rate = 48000
        val format = AudioFormat.Builder().setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
            .setSampleRate(rate).setChannelMask(AudioFormat.CHANNEL_IN_STEREO).build()
        val min = AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_STEREO, AudioFormat.ENCODING_PCM_FLOAT)
        val rec = AudioRecord.Builder().setAudioFormat(format)
            .setBufferSizeInBytes(maxOf(min * 2, 32768))
            .setAudioPlaybackCaptureConfig(config).build()
        recording = true
        projecting = true
        thread(name = "sf-projection") {
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_AUDIO)
            val buf = FloatArray(480) // 5 ms
            rec.startRecording()
            while (recording && projection === mp) {
                val n = rec.read(buf, 0, buf.size, AudioRecord.READ_BLOCKING)
                if (n < 0) break
                Native.pushSystemAudio(buf, n, rate)
            }
            rec.stop()
            rec.release()
        }
    }

    private fun stopRecording() {
        recording = false
        projecting = false
        projection?.stop()
        projection = null
    }

    override fun onDestroy() {
        unregisterReceiver(screenOn)
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(wifiWatch)
        handler.removeCallbacksAndMessages(null)
        stopRecording()
        wifi.forEach { it.release() }
        multicast?.release()
        wake?.release()
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL = "relay"
        private const val ID = 1
        private val STOP = BuildConfig.APPLICATION_ID + ".STOP"
        private const val CONSENT = "consent"

        /** True while Android lets us record other apps. */
        @Volatile var projecting = false
            private set
        @Volatile var lastError: String? = null

        fun usesMicrophone(s: Settings) =
            (s.share && s.shareSource == "mic") || (s.talk && s.talkSource == "mic")

        /** Call only while the app is on screen; Android requires it. */
        fun start(context: Context, consent: Intent? = null) {
            lastError = null
            context.startForegroundService(Intent(context, RelayService::class.java).putExtra(CONSENT, consent))
        }
    }
}
