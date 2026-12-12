package app.kelp.client

/** Rust engine (libkelpcore.so). */
object Core {
    init {
        System.loadLibrary("kelpcore")
    }

    /** Blocks until the engine stops; returns "" or the error text. */
    @JvmStatic external fun run(configJson: String, tunFd: Int): String

    @JvmStatic external fun stop()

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
