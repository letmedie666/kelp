package app.kelp.client

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.VpnService
import android.os.Build
import androidx.compose.ui.graphics.toArgb
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

sealed interface VpnState {
    data object Off : VpnState
    data object Connecting : VpnState
    data class On(val since: Long) : VpnState
    data class Failed(val reason: String) : VpnState
}

class KelpVpn : VpnService() {
    companion object {
        const val ACTION_STOP = "app.kelp.client.STOP"
        const val EXTRA_CONFIG = "config"
        const val EXTRA_NAME = "name"
        const val EXTRA_BYPASS = "bypass"
        const val EXTRA_IPV6 = "ipv6"
        const val EXTRA_LINK = "link"
        private val _state = MutableStateFlow<VpnState>(VpnState.Off)
        val state: StateFlow<VpnState> = _state
        private val _ping = MutableStateFlow(-1L)
        /** Round trip through the tunnel: measured here only, so every place shows the same number. */
        val ping: StateFlow<Long> = _ping

        /** The user said no to the system VPN dialog. */
        fun denied() {
            _state.value = VpnState.Failed(t(R.string.no_vpn_permission))
        }
    }

    /** The engine thread. Set and cleared on the main thread only, so starts and stops never overlap. */
    @Volatile private var worker: Thread? = null
    private var serverName = ""
    private var since = 0L
    private var lastStats = LongArray(4)
    private var lastT = 0L
    private var pingTick = 0
    private val ui = android.os.Handler(android.os.Looper.getMainLooper())

    /** Live speed in the notification: every second, only while the screen is on. */
    private val statsTick = object : Runnable {
        override fun run() {
            val on = _state.value is VpnState.On
            val pm = getSystemService(android.os.PowerManager::class.java)
            if (on && pm.isInteractive) {
                val s = Core.stats()
                val t = System.nanoTime()
                val dt = (t - lastT) / 1e9
                if (lastT != 0L && dt > 0) {
                    val down = (s[1] - lastStats[1]).coerceAtLeast(0) * 8 / dt
                    val up = (s[0] - lastStats[0]).coerceAtLeast(0) * 8 / dt
                    val secs = ((System.currentTimeMillis() - since) / 1000).coerceAtLeast(0)
                    val time = "%d:%02d:%02d".format(secs / 3600, (secs / 60) % 60, secs % 60)
                    if (pingTick % 15 == 0) Thread { runCatching { Core.tunnelPing() }.getOrNull()?.let { if (it >= 0 && _state.value is VpnState.On) _ping.value = it } }.start()
                    pingTick++
                    val ping = if (_ping.value >= 0) "  •  " + t(R.string.ping_ms, _ping.value) else ""
                    getSystemService(NotificationManager::class.java)
                        .notify(1, notification("↓ ${mbit(down)}   ↑ ${mbit(up)}", "${bytes(s[0] + s[1])}  •  $time$ping"))
                }
                lastStats = s
                lastT = t
            } else {
                lastT = 0L
            }
            if (worker != null) ui.postDelayed(this, 1000)
        }
    }
    private val updater = android.os.Handler(android.os.Looper.getMainLooper())
    private val updateTick = object : Runnable {
        override fun run() {
            val store = Store(this@KelpVpn)
            if (store.settings.autoUpdate) Thread { runCatching { store.updateAll() } }.start()
            updater.postDelayed(this, Store.UPDATE_EVERY_MS)
        }
    }
    /** A start request that arrived while running: applied after the engine stops (server switch). */
    @Volatile private var pending: Intent? = null
    /** "Disconnect" pressed for this run. Core.stop() alone is lost while olcRTC is still joining. */
    @Volatile private var stopAsked = false

    /** This run must end: the user disconnected or another server waits. */
    private val mustEnd get() = stopAsked || pending != null

    override fun onCreate() {
        super.onCreate()
        // Paid while connected (or the paid plan ended): go on with the new keys. The old ones stop
        // working at the free limit, in the middle of something.
        Store.onPlanChange = { id ->
            ui.post {
                if (worker != null && _state.value is VpnState.On && Store(this).pick?.profile == id) fromStore()?.let {
                    pending = it
                    _state.value = VpnState.Connecting
                    Core.stop()
                }
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent == null || intent.action == ACTION_STOP) {
            pending = null
            stopAsked = true
            Core.stop()
            if (worker == null) stopSelf()
            return START_NOT_STICKY
        }
        if (worker != null) {
            // running or still stopping: the new request starts once the engine is down
            pending = intent
            _state.value = VpnState.Connecting
            Core.stop()
            return START_NOT_STICKY
        }
        launch(intent)
        updater.removeCallbacks(updateTick)
        updater.postDelayed(updateTick, Store.UPDATE_EVERY_MS)
        return START_NOT_STICKY
    }

    private fun launch(given: Intent) {
        val intent = if (given.hasExtra(EXTRA_CONFIG)) given else fromStore() ?: return finish("")
        val config = intent.getStringExtra(EXTRA_CONFIG) ?: return finish("")
        Store(this).copyRules() // an update may start us (always-on) before the app screen ever ran
        serverName = intent.getStringExtra(EXTRA_NAME).orEmpty()
        stopAsked = false
        since = 0L
        _ping.value = -1L
        pingTick = 0
        foreground()
        _state.value = VpnState.Connecting

        val b = Builder()
            .setSession("Kelp")
            .setMtu(1500)
            .addAddress("172.19.0.1", 30)
            .addRoute("0.0.0.0", 0)
            .addDnsServer("172.19.0.2")
        if (intent.getBooleanExtra(EXTRA_IPV6, true)) {
            runCatching {
                b.addAddress("fdfe:dcba:9876::1", 126)
                b.addRoute("::", 0)
            }
        }
        // Our own sockets and the user's bypass list go around the tunnel.
        val bypass = (intent.getStringArrayListExtra(EXTRA_BYPASS) ?: arrayListOf()) + packageName
        bypass.forEach { runCatching { b.addDisallowedApplication(it) } }
        val pfd = runCatching { b.establish() }.getOrNull()
        if (pfd == null) return finish(t(R.string.no_vpn_permission))
        val fd = pfd.detachFd() // Core.run owns it from here and closes it on every path
        val olc = intent.getStringExtra(EXTRA_LINK)?.let { OlcLink.parse(it) }
        worker = Thread({
            if (olc != null) {
                // Join the call room first; the core then talks to olcRTC's local SOCKS port.
                val socks = runCatching { org.json.JSONObject(config).getJSONArray("outbounds").getJSONObject(0) }.getOrNull()
                val err = runCatching {
                    Olc.start(olc, socks!!.getInt("port"), socks.getString("username"), socks.getString("password")) { fd -> protect(fd) }
                }.exceptionOrNull()
                if (err != null || mustEnd) {
                    Olc.stop()
                    runCatching { android.os.ParcelFileDescriptor.adoptFd(fd).close() }
                    ui.post { done(if (err == null || mustEnd) "" else "olcRTC: " + (err.message ?: err.javaClass.simpleName)) }
                    return@Thread
                }
            }
            val watcher = Thread {
                runCatching {
                    while (true) {
                        Thread.sleep(150)
                        // a stop that came before the engine could hear it: say it again
                        if (mustEnd) Core.stop()
                        if (!mustEnd && Core.isUp()) {
                            since = System.currentTimeMillis()
                            _state.value = VpnState.On(since)
                            ui.post {
                                lastT = 0L
                                ui.removeCallbacks(statsTick)
                                ui.post(statsTick)
                            }
                            break
                        }
                    }
                }
            }.apply { isDaemon = true; start() }
            val err = Core.run(config, fd)
            watcher.interrupt()
            if (olc != null) Olc.stop()
            ui.post { done(err) }
        }, "kelp-core").also { it.start() }
    }

    /** Main thread, after the engine stopped: start the request that waited (server switch) or close. */
    private fun done(err: String) {
        worker = null
        val next = pending
        pending = null
        if (next != null) launch(next) else finish(err)
    }

    /** Always-on VPN starts us without extras: rebuild the request from saved choices. */
    private fun fromStore(): Intent? {
        val store = Store(this)
        val list = store.profiles()
        val (_, server) = list.resolve(store.pick) ?: list.firstNotNullOfOrNull { p -> p.servers.firstOrNull()?.let { p to it } } ?: return null
        val s = store.settings
        return Intent(this, KelpVpn::class.java)
            .putExtra(EXTRA_CONFIG, store.config(server.link, s))
            .putExtra(EXTRA_NAME, server.name)
            .putExtra(EXTRA_IPV6, s.ipv6)
            .putStringArrayListExtra(EXTRA_BYPASS, ArrayList(s.bypassApps))
            .putExtra(EXTRA_LINK, server.link)
    }

    private fun finish(err: String) {
        ui.removeCallbacks(statsTick)
        _state.value = if (err.isEmpty()) VpnState.Off else VpnState.Failed(err)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onRevoke() {
        pending = null
        Core.stop()
        super.onRevoke()
    }

    override fun onDestroy() {
        Store.onPlanChange = null
        updater.removeCallbacks(updateTick)
        Olc.stop()
        Core.stop()
        super.onDestroy()
    }

    private fun notification(text: String, sub: String?): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, KelpVpn::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE)
        val b = Notification.Builder(this, "vpn")
            .setSmallIcon(R.drawable.ic_notif)
            .setColor(K.Kelp.toArgb())
            .setContentTitle(serverName.ifEmpty { "Kelp" })
            .setContentText(text)
            .setContentIntent(open)
            .addAction(Notification.Action.Builder(null, t(R.string.disconnect), stop).build())
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_SERVICE)
        sub?.let { b.setSubText(it) }
        b.setShowWhen(false)
        return b.build()
    }

    private fun foreground() {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel("vpn", t(R.string.notif_channel), NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) })
        val n = notification(t(R.string.notif_connecting), null)
        if (Build.VERSION.SDK_INT >= 34) startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        else startForeground(1, n)
    }
}
