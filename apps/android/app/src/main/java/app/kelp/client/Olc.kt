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

/** Runs the olcRTC engine (Go, via gomobile) and exposes it as a local SOCKS5 port with a login. */
object Olc {
    private var rt: app.kelp.olc.mobile.Runtime? = null

    /** Starts the engine and waits until it has joined the call room. Throws with the engine's message on failure. */
    fun start(link: OlcLink, port: Int, user: String, pass: String, protect: (Int) -> Boolean) {
        stop()
        // keep the Go engine small: it collects more often instead of growing
        runCatching { app.kelp.olc.mobile.Mobile.setMemoryLimit(64L shl 20) }
        val r = app.kelp.olc.mobile.Mobile.new_()
        r.setProvider(link.provider)
        r.setTransport(link.transport)
        r.setRoom(link.room)
        r.setKey(link.key)
        r.setSocksListenHost("127.0.0.1")
        r.setSocksPort(port.toLong())
        r.setSocksCredentials(user, pass)
        r.setUDP(true)
        r.setProtector { fd -> protect(fd.toInt()) }
        rt = r
        r.start()
        r.waitReady(60_000L)
    }

    fun stop() {
        rt?.let { runCatching { it.stop(3_000L) } }
        rt = null
    }
}
