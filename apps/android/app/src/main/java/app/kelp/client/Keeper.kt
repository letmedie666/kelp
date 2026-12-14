package app.kelp.client

import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.IBinder

/**
 * Brings the VPN back when the system, or a zealous battery saver, has killed the app's process.
 *
 * The VPN service cannot do it by itself, sticky or not: the interface disappears with the process,
 * Android lets go of the service because of that a moment before it notices the process is dead, and
 * then has nothing to restart. This one nobody is bound to, so it is started again as promised.
 */
class Keeper : Service() {
    companion object {
        fun start(ctx: Context) {
            runCatching { ctx.startService(Intent(ctx, Keeper::class.java)) }
        }

        fun stop(ctx: Context) {
            runCatching { ctx.stopService(Intent(ctx, Keeper::class.java)) }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent != null) return START_STICKY
        // without an intent: this is a new process, and the VPN is gone
        if (Store(this).wanted && !KelpVpn.state.value.active) runCatching { KelpVpn.start(this) }
        stopSelf() // the VPN, once it is up, starts a new one
        return START_NOT_STICKY
    }
}

/** A new version of Kelp was installed over a running one, or the phone was restarted: the VPN that was on goes on. */
class Comeback : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val ours = intent.action == Intent.ACTION_MY_PACKAGE_REPLACED || intent.action == Intent.ACTION_BOOT_COMPLETED
        // (after a restart an always-on VPN may have been started by the system already)
        if (ours && Store(ctx).wanted && !KelpVpn.state.value.active) runCatching { KelpVpn.start(ctx) }
    }
}
