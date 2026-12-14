package app.kelp.client

import android.app.Application
import android.content.Context

class KelpApp : Application() {
    override fun onCreate() {
        super.onCreate()
        ctx = applicationContext
    }

    companion object {
        lateinit var ctx: Context
    }
}

/** Localized string (values/ = English, values-ru/ = Russian). */
fun t(id: Int, vararg args: Any): String = KelpApp.ctx.getString(id, *args)

/** "1 server", "2 servers": the form that fits the number. */
fun tn(id: Int, n: Int): String = KelpApp.ctx.resources.getQuantityString(id, n, n)
