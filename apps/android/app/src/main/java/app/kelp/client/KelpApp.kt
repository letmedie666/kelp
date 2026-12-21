package app.kelp.client

import android.app.Application
import android.content.Context
import android.os.Handler
import android.os.Looper

class KelpApp : Application() {
    override fun onCreate() {
        super.onCreate()
        ctx = Lang.wrap(applicationContext)
        revive()
    }

    /**
     * The VPN was on when the process was killed: whatever starts a new one, the VPN goes on. [Keeper]
     * is there for that, but some versions of Android (9, 12) stop it the moment they bring it back,
     * because the app is in the background; the process it was brought back with stays, though.
     * Not twice in a minute: if it is the VPN that kills the process, the user must get a chance to
     * open the app and pick another server.
     */
    private fun revive() {
        val store = Store(this)
        val now = System.currentTimeMillis()
        if (!store.wanted || now - store.revived in 0..60_000) return
        store.revived = now
        Handler(Looper.getMainLooper()).postDelayed({
            if (store.wanted && !KelpVpn.state.value.active) runCatching { KelpVpn.start(this) }.onFailure { android.util.Log.i("Kelp", "not now: $it") }
        }, 1_000)
    }

    companion object {
        lateinit var ctx: Context
    }
}

/**
 * The language picked in Settings: "" = the phone's, or a tag such as "en", "ru". Every context the
 * app takes strings from is wrapped, so it works the same on every Android version.
 */
object Lang {
    val ALL = listOf("en" to "English", "ru" to "Русский")

    fun get(c: Context): String = c.getSharedPreferences("lang", Context.MODE_PRIVATE).getString("lang", "") ?: ""

    fun wrap(c: Context): Context {
        val tag = get(c).ifEmpty { return c }
        val cfg = android.content.res.Configuration(c.resources.configuration)
        cfg.setLocale(java.util.Locale.forLanguageTag(tag))
        return c.createConfigurationContext(cfg)
    }

    fun set(a: android.app.Activity, tag: String) {
        if (tag == get(a)) return
        a.getSharedPreferences("lang", Context.MODE_PRIVATE).edit().putString("lang", tag).commit()
        KelpApp.ctx = wrap(a.applicationContext)
        a.recreate()
    }
}

/** Localized string (values/ = English, values-ru/ = Russian). */
fun t(id: Int, vararg args: Any): String = KelpApp.ctx.getString(id, *args)

/** "1 server", "2 servers": the form that fits the number. */
fun tn(id: Int, n: Int): String = KelpApp.ctx.resources.getQuantityString(id, n, n)
