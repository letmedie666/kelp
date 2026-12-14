package app.kelp.client

/**
 * olcRTC link: olcrtc://<provider>?<transport>[<k=v&...>]@<room>#<key hex>$<label>
 * (client convention from the olcRTC docs; the engine itself takes the fields one by one).
 */
data class OlcLink(val provider: String, val transport: String, val room: String, val key: String, val label: String) {
    companion object {
        fun parse(link: String): OlcLink? {
            if (!link.startsWith("olcrtc://")) return null
            val rest = link.removePrefix("olcrtc://")
            val q = rest.indexOf('?').takeIf { it > 0 } ?: return null
            val provider = rest.substring(0, q)
            val at = rest.indexOf('@', q).takeIf { it > 0 } ?: return null
            val transport = rest.substring(q + 1, at).substringBefore('<')
            val hash = rest.lastIndexOf('#').takeIf { it > at } ?: return null
            val room = rest.substring(at + 1, hash)
            val dollar = rest.indexOf('$', hash).let { if (it < 0) rest.length else it }
            val key = rest.substring(hash + 1, dollar)
            val label = if (dollar < rest.length) android.net.Uri.decode(rest.substring(dollar + 1)) else ""
            if (provider.isBlank() || room.isBlank() || key.length != 64) return null
            return OlcLink(provider, transport.ifBlank { "datachannel" }, room, key, label)
        }

        private val NAMES = mapOf(
            "salutejazz" to "SaluteJazz", "telemost" to "Telemost", "jitsi" to "Jitsi", "wbstream" to "WB Stream",
            "vkcalls" to "VK Calls", "mtslink" to "MTS Link", "dion" to "Dion", "ktalk" to "Kontur Talk", "max" to "MAX",
        )

        fun providerName(p: String) = NAMES[p] ?: p
    }
}

/** Where olcRTC listens on this phone, for the core only. */
class Socks(val port: Int, val user: String, val pass: String) {
    companion object {
        /**
         * Fresh for every connection: a random port with a random login, so other apps on the phone
         * cannot use it to find or reach the VPN exit.
         */
        fun fresh(): Socks {
            val rnd = java.security.SecureRandom()
            fun token() = ByteArray(12).also { rnd.nextBytes(it) }.joinToString("") { "%02x".format(it) }
            return Socks(20000 + rnd.nextInt(40000), token(), token())
        }
    }
}

/** Runs the olcRTC engine (Go, via gomobile): a call room on one side, a local SOCKS5 port on the other. */
object Olc {
    private class Call(val link: OlcLink, val socks: Socks, val protect: (Int) -> Boolean)

    /** The call we are in, or joining. Null: not wanted any more, whatever is still running ends. */
    @Volatile private var call: Call? = null
    private var rt: app.kelp.olc.mobile.Runtime? = null
    private val lock = Any()

    /** Joins the room; returns when the port works. Throws with the engine's message, also when [leave] interrupts it. */
    fun join(link: OlcLink, socks: Socks, protect: (Int) -> Boolean) {
        val c = Call(link, socks, protect)
        call = c
        runCatching {
            // keep the Go engine small: it collects more often instead of growing
            app.kelp.olc.mobile.Mobile.setMemoryLimit(64L shl 20)
        }
        again = false
        while (true) {
            val err = runCatching { enter(c) }.exceptionOrNull() ?: return
            // cut short because the phone moved to another network: once more on that one
            if (call !== c || !again) throw err
            again = false
        }
    }

    private fun enter(c: Call) {
        val r = app.kelp.olc.mobile.Mobile.new_()
        r.setProvider(c.link.provider)
        r.setTransport(c.link.transport)
        r.setRoom(c.link.room)
        r.setKey(c.link.key)
        r.setSocksListenHost("127.0.0.1")
        r.setSocksPort(c.socks.port.toLong())
        r.setSocksCredentials(c.socks.user, c.socks.pass)
        r.setUDP(true)
        r.setProtector { fd -> c.protect(fd.toInt()) }
        // the old one first (its port is wanted), but not under the lock: leaving must never wait
        synchronized(lock) { rt.also { rt = null } }?.let { runCatching { it.stop(1_000L) } }
        synchronized(lock) {
            if (call !== c) error("stopped")
            rt = r
            r.start()
        }
        r.waitReady(60_000L)
    }

    /**
     * Stays in the call until [leave]: a room that ended, or a network that changed ([moved]), is
     * joined again on the same port, so the VPN above it goes on.
     */
    fun stay(): Thread {
        val c = call
        return Thread({
            var pause = 1L
            while (c != null && call === c) {
                runCatching { Thread.sleep(1_000) }.onFailure { return@Thread }
                val lost = synchronized(lock) { rt?.isRunning != true } || again
                if (!lost) {
                    pause = 1L
                    continue
                }
                again = false
                if (runCatching { enter(c) }.isFailure && call === c) {
                    runCatching { Thread.sleep(pause * 1_000) }.onFailure { return@Thread }
                    pause = (pause * 2).coerceAtMost(15)
                    again = true
                }
            }
        }, "kelp-rtc").apply { isDaemon = true; start() }
    }

    @Volatile private var again = false

    /** The phone is on another network: the call's media path is gone, join anew. */
    fun moved() {
        if (call == null) return
        again = true
        // also cuts short a join that waits on the network that is gone
        synchronized(lock) { rt }?.let { r -> Thread({ runCatching { r.stop(1_000L) } }, "kelp-rtc-move").start() }
    }

    /** Leaves the call, or stops joining it. Returns at once. */
    fun leave() {
        if (call == null) return
        call = null
        again = false
        val r = synchronized(lock) { rt.also { rt = null } } ?: return
        Thread({ runCatching { r.stop(3_000L) } }, "kelp-rtc-stop").start()
    }
}
