package app.kelp.client

import org.junit.Assert.assertEquals
import org.junit.Test
import java.net.InetAddress

/** Lines of /proc/net as Android 8 and 9 show them. */
class OwnersTest {
    private fun ip(s: String) = InetAddress.getByName(s).address
    private val tun = ip("172.19.0.1")
    private val far = ip("93.184.215.14")

    private fun owner(line: String, tcp: Boolean, srcPort: Int = 40001, dst: ByteArray = far, dstPort: Int = 443, src: ByteArray = tun) =
        Owners.owner(line, tcp, src, srcPort, dst, dstPort)

    @Test fun tcp() {
        val v4 = "   3: 010013AC:9C41 0ED7B85D:01BB 01 00000000:00000000 02:00000A5C 00000000 10123        0 51234 2 0000000000000000 22 4 30 10 -1"
        val v6 = "   7: 0000000000000000FFFF0000010013AC:9C41 0000000000000000FFFF00000ED7B85D:01BB 02 00000000:00000000 00:00000000 00000000 10124        0 51235 1 0000000000000000"
        assertEquals(10123, owner(v4, true))
        assertEquals("an IPv6 socket with an IPv4 connection", 10124, owner(v6, true))
        assertEquals("another port", null, owner(v4, true, srcPort = 40002))
        assertEquals("another destination", null, owner(v4, true, dstPort = 80))
        val listener = "   1: 00000000:9C41 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10125        0 51236 1 0000000000000000"
        assertEquals("a listener on the same port", null, owner(listener, true))
    }

    @Test fun udp() {
        val any = " 1223: 00000000000000000000000000000000:9C41 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000 10130        0 61234 2 0000000000000000 0"
        val connected = " 1224: 010013AC:9C41 0ED7B85D:01BB 01 00000000:00000000 00:00000000 00000000 10131        0 61235 2 0000000000000000 0"
        assertEquals("not connected, may send anywhere", 10130, owner(any, false))
        assertEquals(10131, owner(connected, false))
        assertEquals("connected to somebody else", null, owner(connected, false, dstPort = 80))
    }

    @Test fun ipv6() {
        val line = "   9: BADCFEFD000076980000000001000000:9C41 60480120000060480000000088880000:0035 01 00000000:00000000 00:00000000 00000000 10140        0 71234 2 0000000000000000"
        assertEquals(null, owner(line, true))
        assertEquals(10140, owner(line, true, src = ip("fdfe:dcba:9876::1"), dst = ip("2001:4860:4860::8888"), dstPort = 53))
    }

    @Test fun nonsense() {
        assertEquals(null, owner("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode", true))
        assertEquals(null, owner("", false))
    }
}
