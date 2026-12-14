package app.kelp.client

import android.app.Application
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper

class KelpApp : Application() {
    override fun onCreate() {
        super.onCreate()
        ctx = applicationContext
        if (Build.VERSION.SDK_INT < 29) revive()
    }

    /**
     * The VPN was on when the process was killed: it goes on. [Keeper] is there for that, but Android 9
     * stops it the moment it brings it back (an app in the background may not have such a service).
     * The process it was brought back with stays, though. Not twice in a minute: if it is the VPN
     * that kills the process, the user must get a chance to open the app and pick another server.
     */
    private fun revive() {
        val store = Store(this)
        val now = System.currentTimeMillis()
        if (!store.wanted || now - store.revived in 0..60_000) return
        store.revived = now
        Handler(Looper.getMainLooper()).postDelayed({
            if (store.wanted && !KelpVpn.state.value.active) runCatching { KelpVpn.start(this) }
        }, 1_000)
    }

    companion object {
        lateinit var ctx: Context
    }
}

/** Localized string (values/ = English, values-ru/ = Russian). */
fun t(id: Int, vararg args: Any): String = KelpApp.ctx.getString(id, *args)

/** "1 server", "2 servers": the form that fits the number. */
fun tn(id: Int, n: Int): String = KelpApp.ctx.resources.getQuantityString(id, n, n)
