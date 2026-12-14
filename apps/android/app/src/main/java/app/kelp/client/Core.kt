package app.kelp.client

import android.net.ConnectivityManager
import android.os.Build
import android.os.Process
import android.system.OsConstants
import java.net.InetAddress
import java.net.InetSocketAddress

/** Rust engine (libkelpcore.so). */
object Core {
    init {
        System.loadLibrary("kelpcore")
    }

    /**
     * Blocks until the engine stops; returns "" or the error text. The engine checks the server first
     * and asks for the VPN interface ([openTun]) only when it has answered.
     */
    @JvmStatic external fun run(configJson: String): String

    @JvmStatic external fun stop()

    /** The phone moved to another network; [dns] are its servers, comma separated. */
    @JvmStatic external fun networkChanged(dns: String)

    @JvmStatic external fun logs(): String

    /** [uploaded bytes, downloaded bytes, stage 0..100, ping ms] */
    @JvmStatic external fun stats(): LongArray

    /** Delay of a real request through a server (no connection needed), ms or -1. */
    @JvmStatic external fun urlTest(link: String): Long

    /** Delay through the running tunnel, ms or -1. */
    @JvmStatic external fun tunnelPing(): Long

    /** True once the tunnel is serving. */
    @JvmStatic external fun isUp(): Boolean

    /** Display name of a share link, or "error: ...". */
    @JvmStatic external fun linkName(link: String): String

    /** Opens the VPN interface for the engine and gives its descriptor away; set by the service. */
    @Volatile var tun: (() -> Int)? = null

    /** Called by the engine. */
    @JvmStatic fun openTun(): Int = runCatching { tun?.invoke() }.getOrNull() ?: -1

    /**
     * Called by the engine for every new connection: may the app behind it use the VPN?
     *
     * An app the user excluded (or one in a work profile) can still bind a socket to the VPN interface
     * by name; nothing in its packets gives it away, and it would learn the server's address. The
     * system names the owner of a connection only if the VPN applies to that app, so "nobody" means no.
     * Android 8 and 9 have no such question to ask, see [Owners].
     */
    @JvmStatic fun allowed(tcp: Boolean, src: ByteArray, srcPort: Int, dst: ByteArray, dstPort: Int): Boolean {
        if (Build.VERSION.SDK_INT < 29) return Owners.allowed(tcp, src, srcPort, dst, dstPort)
        return runCatching {
            val uid = KelpApp.ctx.getSystemService(ConnectivityManager::class.java).getConnectionOwnerUid(
                if (tcp) OsConstants.IPPROTO_TCP else OsConstants.IPPROTO_UDP,
                InetSocketAddress(InetAddress.getByAddress(src), srcPort),
                InetSocketAddress(InetAddress.getByAddress(dst), dstPort),
            )
            uid != Process.INVALID_UID
        }.getOrDefault(true)
    }
}

/**
 * What the screens read from the engine. Screenshot tests run without the native library and
 * swap these for fixed values; the app always uses the defaults.
 */
object Engine {
    var stats: () -> LongArray = { Core.stats() }
    var logs: () -> String = { Core.logs() }
    var linkName: (String) -> String = { Core.linkName(it) }
}
