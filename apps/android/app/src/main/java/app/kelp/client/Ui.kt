package app.kelp.client

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.IndicationNodeFactory
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.foundation.interaction.PressInteraction
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.node.DelegatableNode
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

/** Distance from the screen's edge to the content; text inside cards starts another [INSET] in. */
val SIDE = 20.dp
val INSET = 18.dp
val Card = RoundedCornerShape(20.dp)
private val Round = RoundedCornerShape(16.dp)

/** A light veil under the finger (the default one is black, which a dark screen swallows). */
object Press : IndicationNodeFactory {
    override fun create(interactionSource: InteractionSource): DelegatableNode = Node(interactionSource)
    override fun equals(other: Any?) = other === this
    override fun hashCode() = 1

    private class Node(private val source: InteractionSource) : Modifier.Node(), DrawModifierNode {
        private val shade = Animatable(0f)
        override fun onAttach() {
            coroutineScope.launch {
                source.interactions.collect {
                    when (it) {
                        is PressInteraction.Press -> launch { shade.animateTo(0.07f, tween(60)) }
                        is PressInteraction.Release, is PressInteraction.Cancel -> launch { shade.animateTo(0f, tween(220)) }
                    }
                }
            }
        }
        override fun ContentDrawScope.draw() {
            drawContent()
            if (shade.value > 0f) drawRect(K.Text, alpha = shade.value)
        }
    }
}

// ---------- page ----------

/** A title with room for buttons; the same height on every screen, so titles do not jump. */
@Composable
fun Header(title: String, onBack: (() -> Unit)? = null, actions: (@Composable RowScope.() -> Unit)? = null) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 64.dp).padding(start = if (onBack != null) SIDE - 8.dp else SIDE, end = SIDE, top = 8.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (onBack != null) {
            IconButton(t(R.string.a11y_back), onBack) { BackIcon() }
            Spacer(Modifier.width(4.dp))
        }
        BasicText(title, style = Type.Title, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f).semantics { heading() })
        actions?.invoke(this)
    }
}

/** A scrolling page under a header that stays. */
@Composable
fun Page(title: String, onBack: (() -> Unit)? = null, bottom: (@Composable () -> Unit)? = null, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize()) {
        Header(title, onBack)
        Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(start = SIDE, end = SIDE, top = 4.dp, bottom = 24.dp), content = content)
        bottom?.let { Box(Modifier.padding(start = SIDE, end = SIDE, top = 8.dp, bottom = 16.dp)) { it() } }
    }
}

@Composable
fun SectionLabel(text: String, first: Boolean = false) {
    BasicText(text, style = Type.Label, modifier = Modifier.padding(start = INSET, end = INSET, top = if (first) 0.dp else 24.dp, bottom = 8.dp).semantics { heading() })
}

/** A note under a group or a field. */
@Composable
fun Note(text: String, color: Color = K.Muted) {
    BasicText(text, style = Type.Small.copy(color = color), modifier = Modifier.padding(start = INSET, end = INSET, top = 8.dp))
}

// ---------- groups of rows ----------

@Composable
fun Group(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    Column(modifier.fillMaxWidth().clip(Card).background(K.Surface), content = content)
}

/** Between the rows of a group. */
@Composable
fun Divider() {
    Box(Modifier.fillMaxWidth().padding(horizontal = INSET).height(1.dp).background(K.Line.copy(alpha = 0.7f)))
}

@Composable
private fun RowScope.Texts(title: String, hint: String?, color: Color = K.Text) {
    Column(Modifier.weight(1f)) {
        BasicText(title, style = Type.Body.copy(color = color), maxLines = 2, overflow = TextOverflow.Ellipsis)
        hint?.let {
            Spacer(Modifier.height(1.dp))
            BasicText(it, style = Type.Small, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
    }
}

private val RowPadding = PaddingValues(horizontal = INSET, vertical = 13.dp)

@Composable
fun SwitchRow(title: String, hint: String?, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().toggleable(value = on, role = Role.Switch, onValueChange = onChange).heightIn(min = 58.dp).padding(RowPadding),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Texts(title, hint)
        Spacer(Modifier.width(16.dp))
        Toggle(on)
    }
}

/** Leads somewhere; [value] is what is chosen there now. */
@Composable
fun LinkRow(title: String, value: String? = null, hint: String? = null, color: Color = K.Text, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = onClick).heightIn(min = 58.dp).padding(start = INSET, end = 12.dp, top = 13.dp, bottom = 13.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Texts(title, hint, color)
        value?.let {
            Spacer(Modifier.width(12.dp))
            BasicText(it, style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 150.dp))
        }
        Spacer(Modifier.width(4.dp))
        ChevronIcon()
    }
}

/** One of several: the picked one is tinted and has a check. */
@Composable
fun ChoiceRow(title: String, hint: String?, picked: Boolean, onClick: () -> Unit, trailing: (@Composable () -> Unit)? = null) {
    val fill by animateColorAsState(if (picked) K.Tint else Color.Transparent, tween(180), label = "picked")
    Row(
        Modifier.fillMaxWidth().background(fill).selectable(picked, role = Role.RadioButton, onClick = onClick).heightIn(min = 60.dp).padding(RowPadding),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Texts(title, hint, if (picked) K.Kelp else K.Text)
        trailing?.let {
            Spacer(Modifier.width(12.dp))
            it()
        }
        if (picked) {
            Spacer(Modifier.width(12.dp))
            CheckIcon()
        }
    }
}

// ---------- controls ----------

@Composable
fun Toggle(on: Boolean) {
    val track by animateColorAsState(if (on) K.Kelp else K.Line, tween(180), label = "track")
    val thumb by animateColorAsState(if (on) Color.White else K.Muted, tween(180), label = "thumb")
    val x by animateDpAsState(if (on) 23.dp else 3.dp, tween(180), label = "x")
    Box(Modifier.size(width = 48.dp, height = 28.dp).clip(CircleShape).background(track)) {
        Box(Modifier.offset { IntOffset(x.roundToPx(), 3.dp.roundToPx()) }.size(22.dp).clip(CircleShape).background(thumb))
    }
}

/** Round button with an icon. Without a [fill] for navigation, with one for actions. */
@Composable
fun IconButton(label: String, onClick: () -> Unit, size: Dp = 44.dp, fill: Color = Color.Transparent, content: @Composable () -> Unit) {
    Box(
        Modifier.size(size).clip(CircleShape).background(fill).clickable(role = Role.Button, onClick = onClick).semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { content() }
}

@Composable
private fun WideButton(text: String, fill: Color, color: Color, busy: Boolean, enabled: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.fillMaxWidth().heightIn(min = 54.dp).clip(Round).background(fill).clickable(enabled = enabled && !busy, role = Role.Button, onClick = onClick).padding(horizontal = 16.dp, vertical = 14.dp),
        contentAlignment = Alignment.Center,
    ) {
        if (busy) Spinner(22.dp, color) else BasicText(text, style = Type.Button.copy(color = color, textAlign = TextAlign.Center))
    }
}

@Composable
fun PrimaryButton(text: String, busy: Boolean = false, enabled: Boolean = true, onClick: () -> Unit) =
    WideButton(text, if (enabled) K.Kelp else K.Surface, if (enabled) K.Deep else K.Muted, busy, enabled, onClick)

@Composable
fun SecondaryButton(text: String, color: Color = K.Text, onClick: () -> Unit) = WideButton(text, K.Surface, color, busy = false, enabled = true, onClick = onClick)

/** A text field. [action]: a button inside, at the end. */
@Composable
fun Field(
    value: String, onChange: (String) -> Unit, hint: String, maxLines: Int = 1, fill: Color = K.Surface,
    keyboard: KeyboardOptions = KeyboardOptions.Default, onDone: (() -> Unit)? = null, action: (@Composable () -> Unit)? = null,
) {
    BasicTextField(
        value = value,
        onValueChange = onChange,
        textStyle = Type.Body.copy(fontSize = Type.Small.fontSize, lineHeight = Type.Small.lineHeight),
        cursorBrush = SolidColor(K.Kelp),
        maxLines = maxLines,
        singleLine = maxLines == 1,
        keyboardOptions = keyboard,
        keyboardActions = KeyboardActions(onDone = { onDone?.invoke() ?: defaultKeyboardAction(androidx.compose.ui.text.input.ImeAction.Done) }),
        modifier = Modifier.fillMaxWidth(),
        decorationBox = { inner ->
            Row(Modifier.fillMaxWidth().clip(Round).background(fill).heightIn(min = 54.dp).padding(start = INSET, end = if (action != null) 6.dp else INSET), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f).padding(vertical = 14.dp)) {
                    if (value.isEmpty()) BasicText(hint, style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    inner()
                }
                action?.invoke()
            }
        },
    )
}

/** A small text button inside a field. */
@Composable
fun FieldAction(text: String, onClick: () -> Unit) {
    Box(
        Modifier.clip(RoundedCornerShape(12.dp)).background(K.Tint).clickable(role = Role.Button, onClick = onClick).padding(horizontal = 14.dp, vertical = 11.dp),
        contentAlignment = Alignment.Center,
    ) { BasicText(text, style = Type.Label.copy(color = K.Kelp)) }
}

/** Delay color: fast, so-so, slow or failed. */
fun delayColor(ms: Long): Color = when {
    ms < 0 -> K.Error
    ms < 300 -> Color(0xFF7BC67B)
    ms < 800 -> Color(0xFFF5B83D)
    else -> K.Error
}

fun openUrl(ctx: android.content.Context, url: String) {
    runCatching { ctx.startActivity(android.content.Intent(android.content.Intent.ACTION_VIEW, android.net.Uri.parse(url)).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK)) }
}
