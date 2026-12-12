package app.kelp.client

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import androidx.compose.foundation.layout.Row

/** Live numbers from the engine, polled only while this screen shows them. */
data class Live(val stage: Int = 0, val ping: Long = 0, val up: Long = 0, val down: Long = 0, val upBps: Double = 0.0, val downBps: Double = 0.0)

@Composable
fun rememberLive(state: VpnState): Live {
    var live by remember { mutableStateOf(Live()) }
    val on = state is VpnState.On
    val active = on || state == VpnState.Connecting
    LaunchedEffect(active, on) {
        if (!active) {
            live = Live()
            return@LaunchedEffect
        }
        var last = Engine.stats()
        var lastT = System.nanoTime()
        // totals and stage at once (speeds need a second sample)
        live = Live(stage = last[2].toInt(), ping = last[3], up = last[0], down = last[1])
        while (true) {
            delay(if (on) 1000 else 120)
            val s = Engine.stats()
            val t = System.nanoTime()
            val dt = (t - lastT) / 1e9
            live = Live(
                stage = s[2].toInt(), ping = s[3], up = s[0], down = s[1],
                upBps = if (dt > 0) (s[0] - last[0]).coerceAtLeast(0) * 8 / dt else 0.0,
                downBps = if (dt > 0) (s[1] - last[1]).coerceAtLeast(0) * 8 / dt else 0.0,
            )
            last = s
            lastT = t
        }
    }
    return live
}

private fun stageText(stage: Int): String = when {
    stage >= 100 -> t(R.string.state_on)
    stage >= 85 -> t(R.string.stage_tunnel)
    stage >= 60 -> t(R.string.stage_check)
    stage >= 35 -> t(R.string.stage_encrypt)
    else -> t(R.string.stage_reach)
}

fun explain(reason: String): String = when {
    reason.contains("server check failed") || reason.contains("no connection") ->
        t(R.string.err_server)
    reason == t(R.string.no_vpn_permission) -> t(R.string.err_permission)
    else -> t(R.string.err_generic, reason)
}

@Composable
fun Home(state: VpnState, server: Server?, profile: Profile?, claiming: Boolean, ruDirect: Boolean, onRuDirect: (Boolean) -> Unit, onConnect: () -> Unit, onServers: () -> Unit, liveOverride: Live? = null) {
    val live = liveOverride ?: rememberLive(state)
    val problem = profile?.info?.let { planProblem(it) } ?: (state as? VpnState.Failed)?.let { explain(it.reason) }
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp)) {
        // The button shrinks on small screens so the status text never slides under the cards.
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
            val h = maxHeight
            val diameter = minOf(208.dp, h - 176.dp).coerceAtLeast(112.dp)
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                ConnectButton(state, live, onConnect, diameter)
                Spacer(Modifier.height(if (h < 360.dp) 12.dp else 20.dp))
                Status(state, live)
                Spacer(Modifier.height(if (h < 360.dp) 10.dp else 18.dp))
                Below(state is VpnState.On, live, problem)
            }
        }
        when {
            server != null -> NavRow(server.name, listOfNotNull(server.protocol, profile?.name).joinToString(", "), onServers)
            claiming -> NavRow(t(R.string.free_loading), t(R.string.free_hint), onServers)
            else -> NavRow(t(R.string.add_server), t(R.string.add_server_hint), onServers)
        }
        Spacer(Modifier.height(10.dp))
        ToggleRow(t(R.string.ru_direct), t(R.string.ru_direct_hint), ruDirect, onRuDirect)
        Spacer(Modifier.height(16.dp))
    }
}

/** Round connect button; the orange fill follows the real connection stages. */
@Composable
private fun ConnectButton(state: VpnState, live: Live, onClick: () -> Unit, diameter: androidx.compose.ui.unit.Dp) {
    val fill = remember { Animatable(if (state is VpnState.On) 1f else 0f) }
    LaunchedEffect(state::class) {
        when (state) {
            // Switching servers starts from a full circle: empty it first, so the new connection is seen.
            VpnState.Connecting -> {
                if (fill.value > 0f) fill.animateTo(0f, tween(220))
                fill.animateTo(1f, tween(450))
            }
            is VpnState.On -> fill.animateTo(1f, tween(300))
            else -> fill.animateTo(0f, tween(300))
        }
    }
    val iconColor by animateColorAsState(if (fill.value > 0.55f) K.Deep else K.Text, tween(250), label = "icon")
    // a full circle has no dark rim
    val rim by animateColorAsState(if (fill.value > 0.98f) K.Kelp else K.Line, tween(250), label = "rim")
    Box(contentAlignment = Alignment.Center) {
    if (state == VpnState.Connecting) ConnectingRing(diameter + 18.dp) else Spacer(Modifier.size(diameter + 18.dp))
    Box(
        Modifier.size(diameter).clip(CircleShape).background(K.Surface).border(1.dp, rim, CircleShape)
            .clickable(role = Role.Button, onClickLabel = if (state is VpnState.Off || state is VpnState.Failed) t(R.string.a11y_connect) else t(R.string.a11y_disconnect), onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().fillMaxHeight(fill.value).background(K.Kelp))
        Canvas(Modifier.size(diameter * 0.27f)) {
            val w = size.width
            val stroke = 5.dp.toPx()
            drawArc(
                iconColor, startAngle = -60f, sweepAngle = 300f, useCenter = false,
                topLeft = Offset(stroke, stroke + w * 0.06f), size = Size(w - 2 * stroke, w - 2 * stroke),
                style = Stroke(stroke, cap = StrokeCap.Round),
            )
            drawLine(iconColor, Offset(w / 2, stroke / 2), Offset(w / 2, w * 0.45f), stroke, StrokeCap.Round)
        }
    }
    }
}

/** Runs around the button for as long as the connection is being made. */
@Composable
private fun ConnectingRing(size: androidx.compose.ui.unit.Dp) {
    // still in screenshot tests (an endless animation never lets them settle)
    val turn = if (androidx.compose.ui.platform.LocalInspectionMode.current) 300f
    else rememberInfiniteTransition(label = "ring").animateFloat(0f, 360f, infiniteRepeatable(tween(1100, easing = LinearEasing)), label = "turn").value
    Canvas(Modifier.size(size)) {
        val w = 3.dp.toPx()
        drawArc(K.Kelp, turn, 80f, false, topLeft = Offset(w / 2, w / 2), size = Size(this.size.width - w, this.size.height - w), style = Stroke(w, cap = StrokeCap.Round))
    }
}

@Composable
private fun Status(state: VpnState, live: Live) {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    val ping by KelpVpn.ping.collectAsState()
    if (state is VpnState.On) {
        LaunchedEffect(state) {
            while (true) {
                now = System.currentTimeMillis()
                delay(1000)
            }
        }
    }
    Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.fillMaxWidth()) {
        BasicText(
            when (state) {
                is VpnState.On -> t(R.string.state_on)
                VpnState.Connecting -> stageText(live.stage)
                else -> t(R.string.state_off)
            },
            style = Type.State,
        )
        Spacer(Modifier.height(4.dp))
        BasicText(
            when (state) {
                is VpnState.On -> elapsed(now - state.since) + if (ping >= 0) "  •  " + t(R.string.ping_ms, ping) else ""
                VpnState.Connecting -> ""
                else -> t(R.string.state_tap)
            },
            style = Type.Small,
        )
    }
}

private fun elapsed(ms: Long): String {
    val s = (ms / 1000).coerceAtLeast(0)
    return "%d:%02d:%02d".format(s / 3600, (s / 60) % 60, s % 60)
}

/** Under the status: the traffic while connected, or what went wrong. Keeps its height, so the button stays put. */
@Composable
private fun Below(on: Boolean, live: Live, problem: String?) {
    val shown by animateFloatAsState(if (on) 1f else 0f, tween(300), label = "traffic")
    // room for three lines of error text, so a long error never pushes the button up
    val room = with(androidx.compose.ui.platform.LocalDensity.current) { (Type.Small.lineHeight * 3).toDp() }
    Box(Modifier.fillMaxWidth().heightIn(min = room), contentAlignment = Alignment.TopCenter) {
        Row(
            Modifier.fillMaxWidth().graphicsLayer { alpha = shown }.then(if (on) Modifier else Modifier.clearAndSetSemantics {}),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Flow(true, live.downBps, live.down, Modifier.weight(1f))
            Box(Modifier.width(1.dp).height(32.dp).background(K.Line))
            Flow(false, live.upBps, live.up, Modifier.weight(1f))
        }
        if (!on && problem != null) {
            BasicText(problem, style = Type.Small.copy(color = K.Error, textAlign = androidx.compose.ui.text.style.TextAlign.Center), maxLines = 3, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun Flow(down: Boolean, bps: Double, total: Long, modifier: Modifier) {
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Canvas(Modifier.size(14.dp)) {
                val w = 2.dp.toPx()
                val x = size.width / 2
                val (from, to) = if (down) size.height * 0.1f to size.height * 0.9f else size.height * 0.9f to size.height * 0.1f
                val back = (from - to) * 0.42f
                drawLine(K.Kelp, Offset(x, from), Offset(x, to), w, StrokeCap.Round)
                drawLine(K.Kelp, Offset(x, to), Offset(x - size.width * 0.34f, to + back), w, StrokeCap.Round)
                drawLine(K.Kelp, Offset(x, to), Offset(x + size.width * 0.34f, to + back), w, StrokeCap.Round)
            }
            Spacer(Modifier.width(8.dp))
            BasicText(mbit(bps), style = Type.Body, maxLines = 1)
        }
        Spacer(Modifier.height(2.dp))
        BasicText(t(if (down) R.string.downloaded else R.string.uploaded, bytes(total)), style = Type.Small, maxLines = 1)
    }
}
