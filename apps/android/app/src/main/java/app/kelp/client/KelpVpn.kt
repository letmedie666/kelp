package app.kelp.client

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.util.Log
import android.os.PowerManager
import androidx.compose.ui.graphics.toArgb
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.net.Inet4Address

sealed interface VpnState {
    data object Off : VpnState
    data object Connecting : VpnState
    /** No network at all: connects as soon as there is one. */
    data object Waiting : VpnState
    data class On(val since: Long) : VpnState
    data object Stopping : VpnState
    data class Failed(val reason: String) : VpnState

    /** On or on the way there: the button now means "disconnect". */
    val active: Boolean get() = this is On || this == Connecting || this == Waiting
}

class KelpVpn : VpnService() {
    companion object {
        private const val ACTION_STOP = "app.kelp.client.STOP"
        private const val STATUS = 1
        private const val ALERT = 2
        private val _state = MutableStateFlow<VpnState>(VpnState.Off)
        val state: StateFlow<VpnState> = _state
        private val _ping = MutableStateFlow(-1L)
        /** Round trip through the tunnel: measured here only, so every place shows the same number. */
        val ping: StateFlow<Long> = _ping

        /** Connects to the picked server with the saved settings; a running connection is replaced. */
        fun start(ctx: Context) {
            ctx.startForegroundService(Intent(ctx, KelpVpn::class.java))
        }

        fun stop(ctx: Context) {
            ctx.startService(Intent(ctx, KelpVpn::class.java).setAction(ACTION_STOP))
        }

        /** The user said no to the system VPN dialog. */
        fun denied() {
            _state.value = VpnState.Failed("[permission]")
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private val store by lazy { Store(this) }
    private val cm by lazy { getSystemService(ConnectivityManager::class.java) }
    private val nm by lazy { getSystemService(NotificationManager::class.java) }

    /** The engine's thread. Set and cleared on the main thread only, so starts and stops never overlap. */
    private var worker: Thread? = null
    /** This run must end: the user disconnected, or another server waits. */
    @Volatile private var stopping = false
    /** Connect anew once the engine is down (another server, other settings). */
    @Volatile private var again = false
    /** Counts the launches: what an earlier one still has under way does not count any more. */
    @Volatile private var run = 0
    /** Number of the last start the system told us about. */
    private var lastStart = 0
    /** The VPN was taken from us: not the user's wish, so worth a word. */
    private var revoked = false
    /** Failed starts in a row of an always-on VPN. */
    private var failures = 0
    /** A second hold on the interface: between two servers it stays up, so nothing slips past the VPN. */
    private var held: ParcelFileDescriptor? = null
    private var serverName = ""

    override fun onCreate() {
        super.onCreate()
        nm.createNotificationChannel(NotificationChannel("vpn", t(R.string.notif_channel), NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) })
        nm.createNotificationChannel(NotificationChannel("alert", t(R.string.alert_channel), NotificationManager.IMPORTANCE_DEFAULT))
        runCatching { cm.registerDefaultNetworkCallback(net, main) }
        registerReceiver(screen, IntentFilter(Intent.ACTION_SCREEN_ON).apply { addAction(Intent.ACTION_SCREEN_OFF) })
        main.postDelayed(refresh, Store.UPDATE_EVERY_MS)
        // Paid while connected (or the paid plan ended): go on with the new keys. The old ones stop
        // working at the free limit, in the middle of something.
        Store.onPlanChange = { id -> main.post { if (_state.value is VpnState.On && store.pick?.profile == id) connect() } }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStart = startId
        Log.i("Kelp", "start #$startId ${intent?.action ?: "(by the system)"}, wanted ${store.wanted}")
        if (intent?.action == ACTION_STOP) {
            disconnect()
            return START_NOT_STICKY
        }
        // no intent: the system had to kill the app and brings it back; go on if the VPN was on
        if (intent == null && !store.wanted) {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        connect()
        return START_STICKY
    }

    // ---------- connecting and disconnecting (main thread) ----------

    private fun connect() {
        foreground() // the system wants it within seconds of the start
        store.wanted = true
        nm.cancel(ALERT)
        failures = 0
        if (worker == null) return launch()
        again = true
        _state.value = VpnState.Connecting
        end()
    }

    private fun launch() {
        main.removeCallbacks(retry)
        stopping = false
        again = false
        revoked = false
        val mine = ++run
        val server = store.server() ?: return finish("")
        // also makes us the VPN app again if another one was in between
        if (prepare(this) != null) return finish("[permission]")
        serverName = server.name
        _ping.value = -1L
        if (cm.activeNetwork == null) {
            Log.i("Kelp", "no network yet")
            _state.value = VpnState.Waiting
            nm.notify(STATUS, notification(t(R.string.state_waiting), null))
            // The network may be there and only kept from us for a moment (a battery saver, right
            // after a start in the background): nobody tells when that ends.
            main.postDelayed(retry, 5_000)
            return
        }
        _state.value = VpnState.Connecting
        nm.notify(STATUS, notification(t(R.string.notif_connecting), null))
        val settings = store.settings
        val dns = dnsOf(cm.getLinkProperties(cm.activeNetwork))
        worker = Thread({
            val err = runCatching { work(server, settings, dns, mine) }.getOrElse { it.message ?: it.javaClass.simpleName }
            main.post { ended(err) }
        }, "kelp-core").apply { start() }
        main.removeCallbacks(watch)
        main.post(watch)
    }

    /** The engine's thread: returns "" or why the connection failed. */
    private fun work(server: Server, s: Settings, dns: List<String>, mine: Int): String {
        store.copyRules() // an update may start us (always-on) before the app's screen ever ran
        val room = OlcLink.parse(server.link)
        var socks: Socks? = null
        try {
            if (room != null) {
                // Join the call first; the core then talks to olcRTC's local port.
                socks = Socks.fresh()
                runCatching { Olc.join(room, socks) { fd -> protect(fd) } }.onFailure { return "[rtc] " + it.message.orEmpty() }
                Olc.stay()
            }
            if (stopping) return ""
            Core.tun = { openTun(s, mine) }
            return Core.run(store.config(server.link, s, socks, dns))
        } finally {
            Core.tun = null
            if (room != null) Olc.leave()
        }
    }

    /** The VPN interface for the engine (its thread). The server has answered by now. */
    private fun openTun(s: Settings, mine: Int): Int {
        if (stopping) return -1
        if (Build.VERSION.SDK_INT < 29) Owners.outside = (s.bypassApps + packageName).mapNotNull { runCatching { packageManager.getPackageUid(it, 0) }.getOrNull() }.toSet()
        val b = Builder()
            .setSession("Kelp")
            .setMtu(Store.MTU)
            .addAddress("172.19.0.1", 30)
            .addRoute("0.0.0.0", 0)
            .addDnsServer("172.19.0.2")
            .setConfigureIntent(PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE))
        // Wi-Fi stays Wi-Fi: otherwise every VPN counts as a metered connection, and backups, updates
        // and downloads wait for a "free" network that never comes.
        if (Build.VERSION.SDK_INT >= 29) b.setMetered(false)
        if (s.ipv6) runCatching {
            b.addAddress("fdfe:dcba:9876::1", 126)
            b.addRoute("::", 0)
        }
        // Our own sockets and the user's exclusions go around the tunnel.
        (s.bypassApps + packageName).forEach { runCatching { b.addDisallowedApplication(it) } }
        val pfd = b.establish() ?: return -1
        synchronized(this) {
            // The system can take its time. If the user has disconnected meanwhile, an interface with
            // nobody behind it would cut the phone off.
            if (mine != run || stopping && !again) {
                pfd.close()
                return -1
            }
            held?.let { runCatching { it.close() } }
            held = pfd.dup()
        }
        return pfd.detachFd()
    }

    /** The engine is down: connect anew, try again later, or close. */
    private fun ended(err: String) {
        worker = null
        val cut = stopping
        when {
            again -> launch()
            revoked -> finish("[revoked]")
            cut || err.isEmpty() -> finish("")
            // nobody will come to press the button
            Build.VERSION.SDK_INT >= 29 && isAlwaysOn -> {
                _state.value = VpnState.Connecting
                nm.notify(STATUS, notification(t(R.string.notif_connecting), explain(err)))
                main.postDelayed(retry, minOf(60_000L, 3_000L shl failures.coerceAtMost(5)))
                failures++
            }
            else -> finish(err)
        }
    }

    private val retry = object : Runnable {
        override fun run() {
            if (worker != null) return
            if (_state.value == VpnState.Waiting && cm.activeNetwork == null) main.postDelayed(this, 5_000) else launch()
        }
    }

    private fun disconnect() {
        store.wanted = false
        again = false
        main.removeCallbacks(retry)
        if (worker == null) return finish("")
        _state.value = VpnState.Stopping
        end()
    }

    /** Tells the running engine to stop; [ended] follows. */
    private fun end() {
        stopping = true
        Core.stop()
        Olc.leave()
        main.removeCallbacks(watch)
        main.post(watch)
    }

    /** Waits for the tunnel to come up; repeats a stop the engine was not ready to hear. */
    private val watch = object : Runnable {
        override fun run() {
            if (worker == null) return
            if (stopping) Core.stop()
            else if (Core.isUp()) {
                _state.value = VpnState.On(System.currentTimeMillis())
                failures = 0
                Keeper.start(this@KelpVpn)
                tickLast = 0L
                main.removeCallbacks(tick)
                main.post(tick)
                return
            }
            main.postDelayed(this, 150)
        }
    }

    private fun finish(err: String) {
        Log.i("Kelp", "finished: ${err.ifEmpty { "-" }.take(160)}")
        listOf(retry, watch, tick).forEach(main::removeCallbacks)
        synchronized(this) {
            held?.let { runCatching { it.close() } }
            held = null
        }
        store.wanted = false
        Keeper.stop(this)
        _state.value = if (err.isEmpty()) VpnState.Off else VpnState.Failed(err)
        stopForeground(STOP_FOREGROUND_REMOVE)
        // The phone is without the VPN now and its owner is not looking at Kelp: say so.
        if (err.isNotEmpty() && !MainActivity.visible) nm.notify(ALERT, alert(explain(err)))
        stopSelf(lastStart) // unless "connect" was pressed again in this very moment
    }

    /** Another VPN app took over, or the VPN was switched off in the system settings. Comes on any thread. */
    override fun onRevoke() {
        main.post {
            store.wanted = false
            again = false
            main.removeCallbacks(retry)
            if (worker == null) return@post finish("[revoked]")
            revoked = true
            end()
        }
    }

    override fun onDestroy() {
        Store.onPlanChange = null
        listOf(retry, watch, tick, refresh).forEach(main::removeCallbacks)
        runCatching { cm.unregisterNetworkCallback(net) }
        runCatching { unregisterReceiver(screen) }
        stopping = true
        Core.stop()
        Olc.leave()
        synchronized(this) {
            held?.let { runCatching { it.close() } }
            held = null
        }
        if (_state.value !is VpnState.Failed) _state.value = VpnState.Off
        super.onDestroy()
    }

    // ---------- the network under the VPN ----------

    private var netKey: String? = null

    private val net = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            if (_state.value == VpnState.Waiting && worker == null) launch()
        }

        override fun onBlockedStatusChanged(network: Network, blocked: Boolean) {
            if (!blocked) onAvailable(network)
        }

        // Wi-Fi to mobile data, another Wi-Fi, a new address from the operator: connections made
        // before are dead or about to be, so everything new starts afresh.
        override fun onLinkPropertiesChanged(network: Network, lp: LinkProperties) {
            val key = "$network ${lp.interfaceName} " + lp.linkAddresses.map { it.address }.filterIsInstance<Inet4Address>().joinToString { it.hostAddress.orEmpty() }
            val first = netKey == null
            if (key == netKey) return
            netKey = key
            if (first || worker == null) return
            Core.networkChanged(dnsOf(lp).joinToString(","))
            Olc.moved()
        }
    }

    private fun dnsOf(lp: LinkProperties?): List<String> =
        lp?.dnsServers.orEmpty().filter { !it.isLinkLocalAddress }.mapNotNull { it.hostAddress }

    // ---------- every few seconds, every ten minutes ----------

    private var tickLast = 0L
    private var tickStats = LongArray(4)
    private var ticks = 0

    /** Speed in the notification and the ping: only while somebody can see them. */
    private val tick = object : Runnable {
        override fun run() {
            val on = _state.value as? VpnState.On ?: return
            if (!getSystemService(PowerManager::class.java).isInteractive) {
                tickLast = 0L
                return // the screen being switched on starts it again
            }
            val s = Core.stats()
            val now = System.nanoTime()
            if (tickLast != 0L) {
                val dt = (now - tickLast) / 1e9
                val down = (s[1] - tickStats[1]).coerceAtLeast(0) * 8 / dt
                val up = (s[0] - tickStats[0]).coerceAtLeast(0) * 8 / dt
                val ping = if (_ping.value >= 0) "  •  " + t(R.string.ping_ms, _ping.value) else ""
                nm.notify(STATUS, notification("↓ ${mbit(down)}   ↑ ${mbit(up)}", bytes(s[0] + s[1]) + "  •  " + elapsed(System.currentTimeMillis() - on.since) + ping))
            } else {
                ticks = 0
            }
            if (ticks++ % 10 == 0) Thread {
                val ms = runCatching { Core.tunnelPing() }.getOrDefault(-1L)
                if (ms >= 0 && _state.value == on) _ping.value = ms
            }.start()
            tickStats = s
            tickLast = now
            main.postDelayed(this, 2_000)
        }
    }

    private val screen = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context, intent: Intent) {
            main.removeCallbacks(tick)
            if (intent.action == Intent.ACTION_SCREEN_ON) main.post(tick)
        }
    }

    private val refresh = object : Runnable {
        override fun run() {
            if (store.settings.autoUpdate) Thread { runCatching { store.updateAll() } }.start()
            main.postDelayed(this, Store.UPDATE_EVERY_MS)
        }
    }

    // ---------- notifications ----------

    private fun openApp() = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    private fun notification(text: String, sub: String?): Notification {
        val stop = PendingIntent.getService(this, 1, Intent(this, KelpVpn::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE)
        val b = Notification.Builder(this, "vpn")
            .setSmallIcon(R.drawable.ic_notif)
            .setColor(K.Kelp.toArgb())
            .setContentTitle(serverName.ifEmpty { "Kelp" })
            .setContentText(text)
            .setContentIntent(openApp())
            .addAction(Notification.Action.Builder(null, t(R.string.disconnect), stop).build())
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_SERVICE)
        sub?.let { b.setSubText(it) }
        // no ten seconds of waiting before the system shows it
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return b.build()
    }

    private fun alert(why: String): Notification {
        val start = PendingIntent.getForegroundService(this, 2, Intent(this, KelpVpn::class.java), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, "alert")
            .setSmallIcon(R.drawable.ic_notif)
            .setColor(K.Kelp.toArgb())
            .setContentTitle(t(R.string.alert_title))
            .setContentText(why)
            .setStyle(Notification.BigTextStyle().bigText(why))
            .setContentIntent(openApp())
            .setAutoCancel(true)
            .addAction(Notification.Action.Builder(null, t(R.string.alert_again), start).build())
            .setCategory(Notification.CATEGORY_ERROR)
            .build()
    }

    private fun foreground() {
        val n = notification(t(R.string.notif_connecting), null)
        // brought back by the system in the background it may be refused: the VPN works without it too
        runCatching {
            if (Build.VERSION.SDK_INT >= 34) startForeground(STATUS, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            else startForeground(STATUS, n)
        }.onFailure { Log.i("Kelp", "no foreground: $it") }
    }
}
