package app.kelp.client

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.animateFloat
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

val Card = RoundedCornerShape(18.dp)

@Composable
fun Chevron(back: Boolean = false) {
    Canvas(Modifier.size(16.dp)) {
        val w = size.width
        val (a, b) = if (back) 0.65f to 0.35f else 0.35f to 0.65f
        drawLine(K.Muted, Offset(w * a, w * 0.2f), Offset(w * b, w * 0.5f), 2.dp.toPx(), StrokeCap.Round)
        drawLine(K.Muted, Offset(w * b, w * 0.5f), Offset(w * a, w * 0.8f), 2.dp.toPx(), StrokeCap.Round)
    }
}

/** The picked one of a list: filled accent dot, the rest hollow. */
@Composable
fun RadioDot(on: Boolean) {
    Box(Modifier.size(12.dp).clip(CircleShape).background(if (on) K.Kelp else K.Surface).border(1.5.dp, if (on) K.Kelp else K.Line, CircleShape))
}

/** "+" drawn in strokes, for add actions. */
@Composable
fun PlusIcon(color: androidx.compose.ui.graphics.Color = K.Kelp) {
    Canvas(Modifier.size(16.dp)) {
        val w = size.width
        val st = 2.dp.toPx()
        drawLine(color, Offset(w * 0.5f, w * 0.15f), Offset(w * 0.5f, w * 0.85f), st, StrokeCap.Round)
        drawLine(color, Offset(w * 0.15f, w * 0.5f), Offset(w * 0.85f, w * 0.5f), st, StrokeCap.Round)
    }
}

/** Round icon button on a tonal fill, so it reads as a button and not as decoration. */
@Composable
fun RoundButton(size: androidx.compose.ui.unit.Dp, fill: androidx.compose.ui.graphics.Color, label: String? = null, onClick: (() -> Unit)? = null, content: @Composable () -> Unit) {
    Box(
        Modifier.size(size).clip(CircleShape).background(fill)
            .then(if (onClick != null) Modifier.clickable(role = Role.Button, onClickLabel = label, onClick = onClick) else Modifier),
        contentAlignment = Alignment.Center,
    ) { content() }
}

/** Small "v" for folding lists. */
@Composable
fun ChevronDown() {
    Canvas(Modifier.size(16.dp)) {
        val w = size.width
        drawLine(K.Muted, Offset(w * 0.2f, w * 0.38f), Offset(w * 0.5f, w * 0.66f), 2.dp.toPx(), StrokeCap.Round)
        drawLine(K.Muted, Offset(w * 0.5f, w * 0.66f), Offset(w * 0.8f, w * 0.38f), 2.dp.toPx(), StrokeCap.Round)
    }
}

@Composable
fun Header(title: String, onBack: (() -> Unit)? = null, action: (@Composable () -> Unit)? = null) {
    Row(Modifier.fillMaxWidth().padding(top = 16.dp, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        if (onBack != null) {
            RoundButton(40.dp, K.Surface, null, onBack) { Chevron(back = true) }
            Spacer(Modifier.width(12.dp))
        }
        BasicText(title, style = Type.Title, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
        action?.invoke()
    }
}

@Composable
fun Toggle(on: Boolean) {
    val track by animateColorAsState(if (on) K.Kelp else K.Line, tween(200), label = "track")
    val x by animateDpAsState(if (on) 20.dp else 2.dp, tween(200), label = "thumb")
    Box(Modifier.size(width = 44.dp, height = 26.dp).clip(CircleShape).background(track)) {
        Box(Modifier.offset { androidx.compose.ui.unit.IntOffset(x.roundToPx(), 2.dp.roundToPx()) }.size(22.dp).clip(CircleShape).background(if (on) K.Deep else K.Muted))
    }
}

@Composable
fun ToggleRow(title: String, hint: String?, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(Card).background(K.Surface)
            .toggleable(value = on, role = Role.Switch, onValueChange = onChange).padding(horizontal = 18.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            BasicText(title, style = Type.Body)
            hint?.let { BasicText(it, style = Type.Small) }
        }
        Spacer(Modifier.width(12.dp))
        Toggle(on)
    }
}

@Composable
fun NavRow(title: String, value: String?, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(Card).background(K.Surface).clickable(onClick = onClick).padding(horizontal = 18.dp, vertical = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            BasicText(title, style = Type.Body, maxLines = 1, overflow = TextOverflow.Ellipsis)
            value?.let { BasicText(it, style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
        Spacer(Modifier.width(12.dp))
        Chevron()
    }
}

@Composable
fun PrimaryButton(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier.fillMaxWidth().height(52.dp).clip(RoundedCornerShape(16.dp)).background(K.Kelp).clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { BasicText(text, style = Type.Body.copy(color = K.Deep)) }
}

@Composable
fun SecondaryButton(text: String, modifier: Modifier = Modifier, color: androidx.compose.ui.graphics.Color = K.Text, onClick: () -> Unit) {
    Box(
        modifier.fillMaxWidth().height(52.dp).clip(RoundedCornerShape(16.dp)).background(K.Surface)
            .clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { BasicText(text, style = Type.Body.copy(color = color)) }
}

@Composable
fun Field(value: String, onChange: (String) -> Unit, hint: String, maxLines: Int = 1) {
    BasicTextField(
        value = value,
        onValueChange = onChange,
        textStyle = Type.Body.copy(fontSize = Type.Small.fontSize),
        cursorBrush = SolidColor(K.Kelp),
        maxLines = maxLines,
        singleLine = maxLines == 1,
        modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(K.Surface).padding(14.dp),
        decorationBox = { inner ->
            if (value.isEmpty()) BasicText(hint, style = Type.Small)
            inner()
        },
    )
}

@Composable
fun SectionLabel(text: String) {
    BasicText(text, style = Type.Small, modifier = Modifier.padding(top = 18.dp, bottom = 8.dp, start = 4.dp))
}

/** Pencil drawn in strokes (our own glyph). */
@Composable
fun PencilIcon(color: androidx.compose.ui.graphics.Color = K.Muted) {
    Canvas(Modifier.size(20.dp)) {
        val u = size.width / 24f
        val stroke = androidx.compose.ui.graphics.drawscope.Stroke(1.8.dp.toPx(), cap = StrokeCap.Round, join = androidx.compose.ui.graphics.StrokeJoin.Round)
        val body = androidx.compose.ui.graphics.Path().apply {
            moveTo(4 * u, 20 * u)
            lineTo(4.6f * u, 15.6f * u)
            lineTo(15.4f * u, 4.8f * u)
            quadraticTo(17 * u, 3.4f * u, 18.6f * u, 5f * u)
            lineTo(19 * u, 5.4f * u)
            quadraticTo(20.6f * u, 7f * u, 19.2f * u, 8.6f * u)
            lineTo(8.4f * u, 19.4f * u)
            close()
        }
        drawPath(body, color, style = stroke)
        drawLine(color, Offset(13.6f * u, 6.6f * u), Offset(17.4f * u, 10.4f * u), 1.8.dp.toPx(), StrokeCap.Round)
    }
}

enum class TabIcon { Home, Profiles, Settings }

/** Our own line icons for the bottom bar. */
@Composable
fun TabGlyph(icon: TabIcon, color: androidx.compose.ui.graphics.Color) {
    Canvas(Modifier.size(22.dp)) {
        val u = size.width / 24f
        val st = androidx.compose.ui.graphics.drawscope.Stroke(1.8.dp.toPx(), cap = StrokeCap.Round, join = androidx.compose.ui.graphics.StrokeJoin.Round)
        when (icon) {
            TabIcon.Home -> {
                val p = androidx.compose.ui.graphics.Path().apply {
                    moveTo(4 * u, 10.5f * u); lineTo(12 * u, 4 * u); lineTo(20 * u, 10.5f * u)
                    lineTo(20 * u, 19 * u); quadraticTo(20 * u, 20 * u, 19 * u, 20 * u)
                    lineTo(5 * u, 20 * u); quadraticTo(4 * u, 20 * u, 4 * u, 19 * u); close()
                }
                drawPath(p, color, style = st)
                drawLine(color, Offset(10 * u, 20 * u), Offset(10 * u, 15 * u), st.width, StrokeCap.Round)
                drawLine(color, Offset(14 * u, 20 * u), Offset(14 * u, 15 * u), st.width, StrokeCap.Round)
                drawLine(color, Offset(10 * u, 15 * u), Offset(14 * u, 15 * u), st.width, StrokeCap.Round)
            }
            TabIcon.Profiles -> {
                drawRoundRect(color, Offset(4 * u, 9 * u), androidx.compose.ui.geometry.Size(16 * u, 11 * u), androidx.compose.ui.geometry.CornerRadius(2.5f * u), style = st)
                drawLine(color, Offset(6 * u, 6.5f * u), Offset(18 * u, 6.5f * u), st.width, StrokeCap.Round)
                drawLine(color, Offset(8 * u, 4 * u), Offset(16 * u, 4 * u), st.width, StrokeCap.Round)
            }
            TabIcon.Settings -> {
                for ((y, x) in listOf(6f to 15f, 12f to 8f, 18f to 13f)) {
                    drawLine(color, Offset(4 * u, y * u), Offset(20 * u, y * u), st.width, StrokeCap.Round)
                    drawCircle(K.Deep, 2.6f * u, Offset(x * u, y * u))
                    drawCircle(color, 2.6f * u, Offset(x * u, y * u), style = st)
                }
            }
        }
    }
}

/** Small pill button (secondary actions). */
@Composable
fun Chip(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier.clip(RoundedCornerShape(12.dp)).border(1.dp, K.Line, RoundedCornerShape(12.dp)).clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) { BasicText(text, style = Type.Small.copy(color = K.Text)) }
}

/** Delay color: green-ish fast, amber medium, error slow/failed. */
fun delayColor(ms: Long): androidx.compose.ui.graphics.Color = when {
    ms < 0 -> K.Error
    ms < 300 -> androidx.compose.ui.graphics.Color(0xFF7BC67B)
    ms < 800 -> androidx.compose.ui.graphics.Color(0xFFF5B83D)
    else -> K.Error
}

/** Circular "refresh" arrow; spins while [spinning]. */
@Composable
fun RefreshIcon(spinning: Boolean, color: androidx.compose.ui.graphics.Color = K.Text) {
    val rot = if (spinning && !androidx.compose.ui.platform.LocalInspectionMode.current) {
        val tr = androidx.compose.animation.core.rememberInfiniteTransition(label = "refresh")
        tr.animateFloat(0f, 360f, androidx.compose.animation.core.infiniteRepeatable(androidx.compose.animation.core.tween(800, easing = androidx.compose.animation.core.LinearEasing)), label = "r").value
    } else 0f
    Canvas(Modifier.size(20.dp)) {
        val u = size.width / 24f
        val st = 1.9.dp.toPx()
        rotate(rot) {
            // circle open at the top right, arrow at the top pointing clockwise into the gap
            drawArc(color, -30f, 300f, false, topLeft = Offset(5 * u, 5 * u), size = androidx.compose.ui.geometry.Size(14 * u, 14 * u),
                style = androidx.compose.ui.graphics.drawscope.Stroke(st, cap = StrokeCap.Round))
            val p = androidx.compose.ui.graphics.Path().apply {
                moveTo(15.6f * u, 5f * u); lineTo(11f * u, 1.6f * u); lineTo(11f * u, 8.4f * u); close()
            }
            drawPath(p, color)
        }
    }
}

@Composable
fun LockIcon() {
    val c = K.Muted
    Canvas(Modifier.size(16.dp)) {
        val u = size.width / 16f
        val st = androidx.compose.ui.graphics.drawscope.Stroke(1.6f * u)
        drawArc(c, 180f, 180f, false, topLeft = Offset(4.6f * u, 1.6f * u), size = androidx.compose.ui.geometry.Size(6.8f * u, 7.6f * u), style = st)
        drawLine(c, Offset(4.6f * u, 5.4f * u), Offset(4.6f * u, 8f * u), 1.6f * u)
        drawLine(c, Offset(11.4f * u, 5.4f * u), Offset(11.4f * u, 8f * u), 1.6f * u)
        drawRoundRect(c, topLeft = Offset(2.6f * u, 7.2f * u), size = androidx.compose.ui.geometry.Size(10.8f * u, 7.4f * u), cornerRadius = androidx.compose.ui.geometry.CornerRadius(2f * u))
    }
}

fun openUrl(ctx: android.content.Context, url: String) {
    runCatching { ctx.startActivity(android.content.Intent(android.content.Intent.ACTION_VIEW, android.net.Uri.parse(url))) }
}
