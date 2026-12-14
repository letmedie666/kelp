package app.kelp.client

import android.app.PendingIntent
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch

/** Kelp's button in the quick settings: on and off without opening the app. */
class KelpTile : TileService() {
    private var scope: CoroutineScope? = null

    override fun onStartListening() {
        scope?.cancel()
        scope = MainScope().apply { launch { KelpVpn.state.collect(::show) } }
    }

    override fun onStopListening() {
        scope?.cancel()
        scope = null
    }

    private fun show(s: VpnState) {
        val tile = qsTile ?: return
        tile.state = if (s.active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        tile.label = "Kelp"
        if (Build.VERSION.SDK_INT >= 29) tile.subtitle = when (s) {
            is VpnState.On -> t(R.string.state_on)
            VpnState.Connecting -> t(R.string.notif_connecting)
            VpnState.Waiting -> t(R.string.state_waiting)
            else -> t(R.string.state_off)
        }
        tile.updateTile()
    }

    override fun onClick() {
        when {
            // anyone can reach the shade of a locked phone: switching the VPN off takes its owner
            KelpVpn.state.value.active -> if (isLocked) unlockAndRun { KelpVpn.stop(this) } else KelpVpn.stop(this)
            // the system's question about the VPN, and adding a server, need the app itself
            VpnService.prepare(this) != null || Store(this).server() == null -> openApp()
            else -> KelpVpn.start(this)
        }
    }

    @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
    private fun openApp() {
        val i = Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (Build.VERSION.SDK_INT >= 34) startActivityAndCollapse(PendingIntent.getActivity(this, 0, i, PendingIntent.FLAG_IMMUTABLE))
        else startActivityAndCollapse(i)
    }
}
