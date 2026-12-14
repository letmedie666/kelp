package app.kelp.client

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.platform.LocalInspectionMode
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

// Our own icons, drawn in strokes on a 24-unit grid: one weight, round ends and joins.

private const val WEIGHT = 1.9f

@Composable
private fun Icon(size: Dp, draw: DrawScope.(u: Float, st: Stroke) -> Unit) {
    Canvas(Modifier.size(size)) {
        val u = this.size.width / 24f
        draw(u, Stroke(WEIGHT * u, cap = StrokeCap.Round, join = StrokeJoin.Round))
    }
}

private fun DrawScope.line(color: Color, u: Float, st: Stroke, vararg p: Float) {
    val path = Path().apply {
        moveTo(p[0] * u, p[1] * u)
        for (i in 2 until p.size step 2) lineTo(p[i] * u, p[i + 1] * u)
    }
    drawPath(path, color, style = st)
}

@Composable
fun ChevronIcon(color: Color = K.Muted) = Icon(20.dp) { u, st -> line(color, u, st, 9.5f, 6f, 15.5f, 12f, 9.5f, 18f) }

@Composable
fun DownIcon(color: Color = K.Muted) = Icon(20.dp) { u, st -> line(color, u, st, 6f, 9.5f, 12f, 15.5f, 18f, 9.5f) }

@Composable
fun BackIcon(color: Color = K.Text) = Icon(22.dp) { u, st ->
    line(color, u, st, 11f, 5.5f, 4.5f, 12f, 11f, 18.5f)
    line(color, u, st, 4.5f, 12f, 19.5f, 12f)
}

@Composable
fun PlusIcon(color: Color = K.Text) = Icon(22.dp) { u, st ->
    line(color, u, st, 12f, 5f, 12f, 19f)
    line(color, u, st, 5f, 12f, 19f, 12f)
}

@Composable
fun CheckIcon(color: Color = K.Kelp) = Icon(22.dp) { u, st -> line(color, u, st, 5f, 12.6f, 9.8f, 17.4f, 19f, 7.4f) }

@Composable
fun CloseIcon(color: Color = K.Muted) = Icon(20.dp) { u, st ->
    line(color, u, st, 6.5f, 6.5f, 17.5f, 17.5f)
    line(color, u, st, 17.5f, 6.5f, 6.5f, 17.5f)
}

@Composable
fun PencilIcon(color: Color = K.Text) = Icon(20.dp) { u, st ->
    val body = Path().apply {
        moveTo(4 * u, 20 * u)
        lineTo(4.9f * u, 15.6f * u)
        lineTo(15.7f * u, 4.8f * u)
        quadraticTo(17.1f * u, 3.4f * u, 18.5f * u, 4.8f * u)
        lineTo(19.2f * u, 5.5f * u)
        quadraticTo(20.6f * u, 6.9f * u, 19.2f * u, 8.3f * u)
        lineTo(8.4f * u, 19.1f * u)
        close()
    }
    drawPath(body, color, style = st)
    line(color, u, st, 13.6f, 6.9f, 17.1f, 10.4f)
}

@Composable
fun LockIcon(color: Color = K.Muted) = Icon(20.dp) { u, st ->
    drawRoundRect(color, Offset(5 * u, 10.5f * u), Size(14 * u, 9.5f * u), CornerRadius(2.6f * u), style = st)
    val arc = Path().apply {
        moveTo(8 * u, 10.5f * u)
        lineTo(8 * u, 8 * u)
        cubicTo(8 * u, 2.7f * u, 16 * u, 2.7f * u, 16 * u, 8 * u)
        lineTo(16 * u, 10.5f * u)
    }
    drawPath(arc, color, style = st)
}

@Composable
fun SearchIcon(color: Color = K.Muted) = Icon(20.dp) { u, st ->
    drawCircle(color, 6.2f * u, Offset(10.8f * u, 10.8f * u), style = st)
    line(color, u, st, 15.6f, 15.6f, 19.8f, 19.8f)
}

/** Circular "refresh" arrow; a running arc while busy. */
@Composable
fun RefreshIcon(busy: Boolean, color: Color = K.Text) {
    val turn = if (busy && !LocalInspectionMode.current)
        rememberInfiniteTransition(label = "refresh").animateFloat(0f, 360f, infiniteRepeatable(tween(800, easing = LinearEasing)), label = "turn").value
    else 0f
    Icon(22.dp) { u, st ->
        rotate(turn) {
            val box = Size(14 * u, 14 * u)
            if (busy) drawArc(color, 0f, 270f, false, Offset(5 * u, 5 * u), box, style = st)
            else {
                drawArc(color, 20f, 290f, false, Offset(5 * u, 5 * u), box, style = st)
                line(color, u, st, 17.4f, 3.6f, 17.4f, 7.8f, 13.2f, 7.8f)
            }
        }
    }
}

/** A ring that runs while something loads. */
@Composable
fun Spinner(size: Dp = 32.dp, color: Color = K.Kelp) {
    val turn = if (LocalInspectionMode.current) 0f
    else rememberInfiniteTransition(label = "spin").animateFloat(0f, 360f, infiniteRepeatable(tween(900, easing = LinearEasing)), label = "turn").value
    Canvas(Modifier.size(size)) {
        val w = this.size.width * 0.1f
        val box = Size(this.size.width - w, this.size.height - w)
        drawArc(color.copy(alpha = 0.2f), 0f, 360f, false, Offset(w / 2, w / 2), box, style = Stroke(w))
        drawArc(color, turn, 90f, false, Offset(w / 2, w / 2), box, style = Stroke(w, cap = StrokeCap.Round))
    }
}

enum class TabIcon { Home, Profiles, Settings }

@Composable
fun TabGlyph(icon: TabIcon, color: Color, hole: Color = K.Deep) = Icon(24.dp) { u, st ->
    when (icon) {
        TabIcon.Home -> {
            val house = Path().apply {
                moveTo(4 * u, 11 * u)
                lineTo(12 * u, 4 * u)
                lineTo(20 * u, 11 * u)
                lineTo(20 * u, 18.2f * u)
                quadraticTo(20 * u, 20 * u, 18.2f * u, 20 * u)
                lineTo(5.8f * u, 20 * u)
                quadraticTo(4 * u, 20 * u, 4 * u, 18.2f * u)
                close()
            }
            drawPath(house, color, style = st)
            line(color, u, st, 9.5f, 20f, 9.5f, 14.5f, 14.5f, 14.5f, 14.5f, 20f)
        }
        TabIcon.Profiles -> {
            drawRoundRect(color, Offset(4 * u, 10 * u), Size(16 * u, 10 * u), CornerRadius(2.6f * u), style = st)
            line(color, u, st, 6f, 7f, 18f, 7f)
            line(color, u, st, 8.5f, 4f, 15.5f, 4f)
        }
        TabIcon.Settings -> for ((y, x) in listOf(6f to 15.5f, 12f to 8.5f, 18f to 14f)) {
            line(color, u, st, 4f, y, 20f, y)
            drawCircle(hole, 2.5f * u, Offset(x * u, y * u))
            drawCircle(color, 2.5f * u, Offset(x * u, y * u), style = st)
        }
    }
}
