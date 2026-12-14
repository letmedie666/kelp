package app.kelp.client

import android.os.Process
import java.io.File

/** Whose connection it is on Android 8 and 9, where the system cannot be asked: from the kernel's own lists. */
internal object Owners {
    /** Apps the VPN does not apply to; set when it starts. */
    @Volatile var outside: Set<Int> = emptySet()

    fun allowed(tcp: Boolean, src: ByteArray, srcPort: Int, dst: ByteArray, dstPort: Int): Boolean {
        val lists = runCatching {
            (if (tcp) listOf("tcp", "tcp6") else listOf("udp", "udp6")).flatMap { File("/proc/net/$it").readLines() }
        }.getOrElse { return true }
        val found = lists.mapNotNull { owner(it, tcp, src, srcPort, dst, dstPort) }
        // other users of the phone and work profiles are outside too
        return found.isNotEmpty() && found.none { it in outside || it / PER_USER != Process.myUid() / PER_USER }
    }

    private const val PER_USER = 100_000

    /**
     * The app behind a line of /proc/net if its socket can be the source of such a packet:
     * "12: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10123 ..."
     */
    fun owner(line: String, tcp: Boolean, src: ByteArray, srcPort: Int, dst: ByteArray, dstPort: Int): Int? {
        val f = line.trim().split(Regex("\\s+"))
        if (f.size < 8) return null
        val (from, fromPort) = address(f[1]) ?: return null
        val (to, toPort) = address(f[2]) ?: return null
        if (fromPort != srcPort) return null
        val exact = from.contentEquals(src) && to.contentEquals(dst) && toPort == dstPort
        // a UDP socket may send from any of the phone's addresses and to anybody
        val loose = !tcp && (from.isAny() || from.contentEquals(src)) && (toPort == 0 || to.contentEquals(dst) && toPort == dstPort)
        return if (exact || loose) f[7].toIntOrNull() else null
    }

    private fun ByteArray.isAny() = all { it == 0.toByte() }

    /** "0100007F:1F90": words of four bytes, each written as a little-endian number. */
    private fun address(s: String): Pair<ByteArray, Int>? {
        val (hex, port) = s.split(':').takeIf { it.size == 2 } ?: return null
        val ip = hex.chunked(8).flatMap { w -> w.chunked(2).reversed().map { (it.toIntOrNull(16) ?: return null).toByte() } }.toByteArray()
        // an IPv4 connection of an IPv6 socket
        val v4 = ip.size == 16 && (0..9).all { ip[it] == 0.toByte() } && ip[10] == 0xFF.toByte() && ip[11] == 0xFF.toByte()
        return (if (v4) ip.copyOfRange(12, 16) else ip) to (port.toIntOrNull(16) ?: return null)
    }
}
