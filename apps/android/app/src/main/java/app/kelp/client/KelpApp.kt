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
