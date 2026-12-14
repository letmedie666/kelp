package app.kelp.client

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalInspectionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.kelp.client.Type.numbers
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.sin

/** Live numbers from the engine, polled only while this screen is seen. */
data class Live(val stage: Int = 0, val up: Long = 0, val down: Long = 0, val upBps: Double = 0.0, val downBps: Double = 0.0)

@Composable
fun rememberLive(state: VpnState): Live {
    var live by remember { mutableStateOf(Live()) }
    val on = state is VpnState.On
    val polled = on || state == VpnState.Connecting
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(polled, on) {
        if (!polled) {
            live = Live()
            return@LaunchedEffect
        }
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            var last = Engine.stats()
            var lastT = System.nanoTime()
            // totals and stage at once (speeds need a second sample)
            live = Live(stage = last[2].toInt(), up = last[0], down = last[1])
            while (true) {
                delay(if (on) 1000 else 120)
                val s = Engine.stats()
                val t = System.nanoTime()
                val dt = (t - lastT) / 1e9
                live = Live(
                    stage = s[2].toInt(), up = s[0], down = s[1],
                    upBps = if (dt > 0) (s[0] - last[0]).coerceAtLeast(0) * 8 / dt else 0.0,
                    downBps = if (dt > 0) (s[1] - last[1]).coerceAtLeast(0) * 8 / dt else 0.0,
                )
                last = s
                lastT = t
            }
        }
    }
    return live
}

@Composable
fun Home(
    state: VpnState, server: Server?, profile: Profile?, claiming: Boolean, ruDirect: Boolean,
    onRuDirect: (Boolean) -> Unit, onConnect: () -> Unit, onServers: () -> Unit, claimError: String? = null, liveOverride: Live? = null,
) {
    val live = liveOverride ?: rememberLive(state)
    // the plan's own trouble first: it explains a failure too
    val problem = when {
        state.active || claiming -> null
        server == null && claimError != null -> claimError
        else -> profile?.info?.let { planProblem(it) } ?: (state as? VpnState.Failed)?.let { explain(it.reason) }
    }
    Column(Modifier.fillMaxSize().padding(horizontal = SIDE)) {
        // The dial shrinks on small screens, so the text never slides under the cards.
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
            val h = maxHeight
            val tight = h < 400.dp
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Dial(state, live.stage, minOf(228.dp, h - 190.dp).coerceAtLeast(120.dp), onConnect)
                Spacer(Modifier.height(if (tight) 14.dp else 26.dp))
                Status(state, live, server, claiming)
                Spacer(Modifier.height(if (tight) 10.dp else 20.dp))
                Below(state is VpnState.On, live, problem)
            }
        }
        Group {
            when {
                server != null -> LinkRow(server.name, hint = profile?.name?.ifBlank { null } ?: server.protocol, onClick = onServers)
                claiming -> LinkRow(t(R.string.free_loading), hint = t(R.string.free_hint), onClick = onServers)
                else -> LinkRow(t(R.string.add_server), hint = t(R.string.add_server_hint), onClick = onServers)
            }
            Divider()
            SwitchRow(t(R.string.ru_direct), t(R.string.ru_direct_hint), ruDirect, onRuDirect)
        }
        Spacer(Modifier.height(16.dp))
    }
}

/**
 * The connect button: a disc in a ring. While connecting an arc runs round the ring and the disc
 * fills up with the real stages of the connection; connected, it is full.
 */
@Composable
private fun Dial(state: VpnState, stage: Int, size: Dp, onClick: () -> Unit) {
    val connecting = state == VpnState.Connecting
    val still = LocalInspectionMode.current // screenshots: an endless animation never lets them settle
    val target = when {
        state is VpnState.On -> 1f
        connecting -> (stage / 100f).coerceIn(0.1f, 0.9f)
        else -> 0f
    }
    val fill = remember { Animatable(if (still) target else if (state is VpnState.On) 1f else 0f) }
    LaunchedEffect(target) { fill.animateTo(target, tween(if (target < fill.value) 380 else 620, easing = FastOutSlowInEasing)) }
    val wave by animateFloatAsState(if (connecting) 1f else 0f, tween(500), label = "wave")
    val track by animateColorAsState(if (state is VpnState.On) K.Kelp.copy(alpha = 0.38f) else K.Line, tween(400), label = "track")
    val icon by animateColorAsState(if (state == VpnState.Waiting) K.Muted else K.Text, tween(250), label = "icon")
    val clock = if (!connecting && wave == 0f || still) 0f
    else rememberInfiniteTransition(label = "dial").animateFloat(0f, 1f, infiniteRepeatable(tween(2400, easing = LinearEasing)), label = "clock").value

    val touch = remember { MutableInteractionSource() }
    val pressed by touch.collectIsPressedAsState()
    val scale by animateFloatAsState(if (pressed) 0.965f else 1f, spring(dampingRatio = 0.6f, stiffness = 500f), label = "press")
    val label = t(if (state.active) R.string.a11y_disconnect else R.string.a11y_connect)
    Canvas(
        Modifier.size(size).graphicsLayer { scaleX = scale; scaleY = scale }
            .clickable(touch, indication = null, role = Role.Button, onClick = onClick).semantics { contentDescription = label }
    ) {
        val w = this.size.width
        val ring = w * 0.0155f
        val r = w / 2 - ring - w * 0.042f
        drawCircle(track, w / 2 - ring / 2, style = Stroke(ring))
        if (connecting) drawArc(
            K.Kelp, clock * 720f - 90f, 76f, false, Offset(ring / 2, ring / 2), Size(w - ring, w - ring), style = Stroke(ring, cap = StrokeCap.Round),
        )
        drawCircle(K.Surface, r)
        power(icon)
        if (fill.value > 0f) {
            val disc = Path().apply { addOval(Rect(center, r)) }
            clipPath(disc) {
                val level = center.y + r - 2 * r * fill.value
                val swell = w * 0.016f * wave
                val water = Path().apply {
                    moveTo(center.x - r, center.y + r)
                    var x = center.x - r
                    while (x <= center.x + r + 8f) {
                        val a = (x - center.x + r) / (2 * r)
                        lineTo(x, level + swell * sin(2 * PI * (a * 1.3 + clock * 2)).toFloat() + swell * 0.5f * sin(2 * PI * (a * 2.1 - clock)).toFloat())
                        x += 8f
                    }
                    lineTo(center.x + r, center.y + r)
                    close()
                }
                drawPath(water, K.Kelp)
                // the sign changes color exactly where the water covers it
                clipPath(water) { power(K.Deep) }
            }
        }
    }
}

private fun DrawScope.power(color: Color) {
    val w = size.width
    val r = w * 0.112f
    val st = Stroke(w * 0.024f, cap = StrokeCap.Round)
    val c = Offset(center.x, center.y + w * 0.008f)
    drawArc(color, -90f + 38f, 360f - 76f, false, Offset(c.x - r, c.y - r), Size(2 * r, 2 * r), style = st)
    drawLine(color, Offset(c.x, c.y - r * 1.22f), Offset(c.x, c.y - r * 0.12f), st.width, StrokeCap.Round)
}

private fun stageText(stage: Int, server: Server?): String = t(
    when {
        stage >= 85 -> R.string.stage_tunnel
        stage >= 60 -> R.string.stage_check
        stage >= 35 -> R.string.stage_encrypt
        stage < 10 && server?.link?.startsWith("olcrtc://") == true -> R.string.stage_call
        else -> R.string.stage_reach
    }
)

@Composable
private fun Status(state: VpnState, live: Live, server: Server?, claiming: Boolean) {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    val ping by KelpVpn.ping.collectAsState()
    val owner = LocalLifecycleOwner.current
    if (state is VpnState.On) LaunchedEffect(state) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                now = System.currentTimeMillis()
                delay(1000 - (now - state.since).mod(1000L)) // on the full second, so none is skipped
            }
        }
    }
    val (title, sub) = when (state) {
        is VpnState.On -> t(R.string.state_on) to elapsed(now - state.since) + if (ping >= 0) "  ·  " + t(R.string.ping_ms, ping) else ""
        VpnState.Connecting -> (if (claiming) t(R.string.notif_connecting) else stageText(live.stage, server)) to t(R.string.state_cancel)
        VpnState.Waiting -> t(R.string.state_waiting) to t(R.string.state_waiting_hint)
        VpnState.Stopping -> t(R.string.state_stopping) to ""
        else -> t(R.string.state_off) to t(R.string.state_tap)
    }
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        BasicText(title, style = Type.State.copy(textAlign = TextAlign.Center), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Spacer(Modifier.height(4.dp))
        BasicText(sub, style = Type.Small.numbers().copy(textAlign = TextAlign.Center), maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** Under the status: the traffic while connected, or what went wrong. Keeps its height, so the dial stays put. */
@Composable
private fun Below(on: Boolean, live: Live, problem: String?) {
    val shown by animateFloatAsState(if (on) 1f else 0f, tween(300), label = "traffic")
    // room for three lines of error text, so a long error never pushes the dial up
    val room = with(LocalDensity.current) { (Type.Small.lineHeight * 3).toDp() }
    Box(Modifier.fillMaxWidth().heightIn(min = room), contentAlignment = Alignment.TopCenter) {
        if (shown > 0f) Row(
            Modifier.fillMaxWidth().widthIn(max = 420.dp).graphicsLayer { alpha = shown }.then(if (on) Modifier else Modifier.clearAndSetSemantics {}),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Flow(true, live.downBps, live.down, Modifier.weight(1f))
            Box(Modifier.width(1.dp).height(34.dp).background(K.Line))
            Flow(false, live.upBps, live.up, Modifier.weight(1f))
        }
        if (!on && problem != null) {
            BasicText(problem, style = Type.Small.copy(color = K.Error, textAlign = TextAlign.Center), maxLines = 3, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(horizontal = 8.dp))
        }
    }
}

@Composable
private fun Flow(down: Boolean, bps: Double, total: Long, modifier: Modifier) {
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Canvas(Modifier.size(14.dp)) {
                val w = 1.9.dp.toPx()
                val x = size.width / 2
                val (from, to) = if (down) size.height * 0.08f to size.height * 0.92f else size.height * 0.92f to size.height * 0.08f
                val back = (from - to) * 0.42f
                drawLine(K.Kelp, Offset(x, from), Offset(x, to), w, StrokeCap.Round)
                drawLine(K.Kelp, Offset(x, to), Offset(x - size.width * 0.36f, to + back), w, StrokeCap.Round)
                drawLine(K.Kelp, Offset(x, to), Offset(x + size.width * 0.36f, to + back), w, StrokeCap.Round)
            }
            Spacer(Modifier.width(8.dp))
            BasicText(mbit(bps), style = Type.Body.numbers(), maxLines = 1)
        }
        Spacer(Modifier.height(2.dp))
        BasicText(t(if (down) R.string.downloaded else R.string.uploaded, bytes(total)), style = Type.Small.numbers(), maxLines = 1)
    }
}
