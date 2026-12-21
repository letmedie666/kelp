package app.kelp.client

import android.content.ClipboardManager
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.kelp.client.Type.numbers
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext

private const val TESTING = -2L
private const val UNKNOWN = -3L

@Composable
fun Profiles(
    profiles: List<Profile>, pick: Pick?, busy: Set<String>, errors: Map<String, String>,
    onPick: (Pick) -> Unit, onRefresh: suspend () -> List<Profile>, onEdit: (Profile?) -> Unit,
    claiming: Boolean, claimError: String?, onFree: () -> Unit,
) {
    var open by remember { mutableStateOf(setOfNotNull(pick?.profile ?: profiles.firstOrNull()?.id)) }
    val scope = rememberCoroutineScope()
    // server test results of this visit: link -> ms (-1 = no answer)
    val delays = remember { mutableStateMapOf<String, Long>() }
    var testing by remember { mutableStateOf(false) }
    val vpn by KelpVpn.state.collectAsState()
    fun test() {
        if (testing) return
        testing = true
        scope.launch {
            // subscriptions first, so the fresh servers are the ones pinged
            val list = onRefresh()
            val links = list.filter { it.id in open }.ifEmpty { list }.flatMap { it.servers }.map { it.link }.distinct()
            val live = if (vpn is VpnState.On) list.resolve(pick)?.second?.link else null
            // a call room cannot be tried without joining it: no spinner for what will never answer
            links.forEach { delays[it] = if (it.startsWith("olcrtc://") && it != live) UNKNOWN else TESTING }
            val turns = Semaphore(4)
            links.map { l ->
                launch {
                    delays[l] = turns.withPermit {
                        withContext(Dispatchers.IO) {
                            when {
                                // The one in use through its live tunnel: a second connection with the same
                                // keys would push the first one out (WireGuard).
                                l == live -> Core.tunnelPing()
                                l.startsWith("olcrtc://") -> UNKNOWN
                                else -> Core.urlTest(l)
                            }
                        }
                    }
                }
            }.forEach { it.join() }
            testing = false
        }
    }
    Column(Modifier.fillMaxSize()) {
        Header(t(R.string.profiles)) {
            if (profiles.isNotEmpty()) {
                IconButton(t(R.string.refresh_servers), ::test, fill = K.Surface) { RefreshIcon(testing) }
                Spacer(Modifier.width(8.dp))
                IconButton(t(R.string.add_profile), { onEdit(null) }, fill = K.Kelp) { PlusIcon(K.Deep) }
            }
        }
        if (profiles.isEmpty()) return@Column Empty(claiming, claimError, onFree) { onEdit(null) }
        LazyColumn(verticalArrangement = Arrangement.spacedBy(12.dp), contentPadding = PaddingValues(start = SIDE, end = SIDE, top = 4.dp, bottom = 24.dp)) {
            items(profiles, key = { it.id }) { p ->
                ProfileCard(
                    p, p.id in open, p.id in busy, errors[p.id], pick, delays,
                    onFold = { open = if (p.id in open) open - p.id else open + p.id }, onEdit = { onEdit(p) }, onPick = onPick,
                )
            }
        }
    }
}

@Composable
private fun ColumnScope.Empty(claiming: Boolean, error: String?, onFree: () -> Unit, onAdd: () -> Unit) {
    Column(Modifier.fillMaxWidth().weight(1f).padding(horizontal = SIDE), verticalArrangement = Arrangement.Center) {
        BasicText(t(R.string.no_profiles), style = Type.State)
        Spacer(Modifier.height(8.dp))
        BasicText(t(R.string.no_profiles_hint), style = Type.Small)
        Spacer(Modifier.height(24.dp))
        PrimaryButton(t(R.string.free_get), busy = claiming, onClick = onFree)
        Spacer(Modifier.height(10.dp))
        SecondaryButton(t(R.string.add_profile), onClick = onAdd)
        // under the buttons and with room kept: they do not move when it appears
        Box(Modifier.heightIn(min = 60.dp)) { error?.let { Note(it, K.Error) } }
    }
}

@Composable
private fun ProfileCard(
    p: Profile, open: Boolean, busy: Boolean, error: String?, pick: Pick?, delays: Map<String, Long>,
    onFold: () -> Unit, onEdit: () -> Unit, onPick: (Pick) -> Unit,
) {
    val ctx = LocalContext.current
    Group {
        Row(
            Modifier.fillMaxWidth().clickable(onClick = onFold).padding(start = INSET, end = 10.dp, top = 13.dp, bottom = 13.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                BasicText(p.name.ifBlank { t(R.string.untitled) }, style = Type.Button, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Spacer(Modifier.height(1.dp))
                val n = tn(R.plurals.servers, p.servers.size)
                BasicText(
                    when {
                        busy -> t(R.string.updating)
                        p.url.isBlank() -> "$n · " + t(R.string.own_links)
                        p.updated > 0 -> "$n · " + t(R.string.updated, shortMoment(p.updated))
                        else -> n
                    },
                    style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                // Only trouble belongs in the list; the plan itself is on the edit screen.
                (planProblem(p.info) ?: error?.takeIf { !busy }?.let { t(R.string.err_update, it) })?.let {
                    BasicText(it, style = Type.Small.copy(color = K.Error), maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
            Spacer(Modifier.width(8.dp))
            IconButton(t(R.string.edit_profile), onEdit, size = 40.dp, fill = K.Line.copy(alpha = 0.6f)) { PencilIcon() }
            Spacer(Modifier.width(8.dp))
            val turn by animateFloatAsState(if (open) 180f else 0f, tween(220), label = "fold")
            Box(Modifier.size(28.dp).graphicsLayer { rotationZ = turn }, contentAlignment = Alignment.Center) { DownIcon() }
        }
        AnimatedVisibility(open, enter = expandVertically(tween(220)) + fadeIn(tween(220)), exit = shrinkVertically(tween(220)) + fadeOut(tween(160))) {
            Column {
                Divider()
                p.servers.forEachIndexed { i, s ->
                    ChoiceRow(s.name, s.protocol, pick?.profile == p.id && pick.index == i, { onPick(Pick(p.id, i, s.name)) }) {
                        delays[s.link]?.takeIf { it != UNKNOWN }?.let { ms ->
                            if (ms == TESTING) Spinner(16.dp, K.Muted)
                            else BasicText(if (ms < 0) t(R.string.no_answer) else t(R.string.ping_ms, ms), style = Type.Small.numbers().copy(color = delayColor(ms)), maxLines = 1)
                        }
                    }
                }
                p.info.locked.forEach { l ->
                    Row(
                        Modifier.fillMaxWidth().clickable(enabled = p.info.buy.isNotEmpty(), onClickLabel = t(R.string.buy_sub)) { openUrl(ctx, p.info.buy) }.heightIn(min = 60.dp).padding(horizontal = INSET, vertical = 13.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(Modifier.weight(1f)) {
                            BasicText(l.name, style = Type.Body.copy(color = K.Muted), maxLines = 1, overflow = TextOverflow.Ellipsis)
                            BasicText(t(R.string.locked_hint), style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                        Spacer(Modifier.width(12.dp))
                        LockIcon()
                    }
                }
                if (p.servers.isEmpty()) BasicText(t(R.string.profile_empty), style = Type.Small, modifier = Modifier.padding(INSET))
                if (p.info.buy.isNotEmpty()) Box(Modifier.padding(start = INSET, end = INSET, top = 6.dp, bottom = INSET)) {
                    PrimaryButton(t(R.string.buy_unlimited)) { openUrl(ctx, p.info.buy) }
                }
            }
        }
    }
}

/** The plan of a subscription: what is left and until when, for any provider that sends it. */
@Composable
private fun PlanCard(i: SubInfo) {
    if (i.total <= 0 && i.expire <= 0) return
    val soon = !i.renews && i.expire > 0 && i.expire * 1000 - System.currentTimeMillis() < 3 * 86_400_000L
    Group {
        Column(Modifier.padding(INSET), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (i.total > 0) {
                PlanRow(t(R.string.plan_left), t(R.string.plan_left_of, wholeBytes(i.left), wholeBytes(i.total)), i.outOfTraffic)
                Box(Modifier.fillMaxWidth().height(6.dp).clip(CircleShape).background(K.Line)) {
                    Box(Modifier.fillMaxHeight().fillMaxWidth((i.left.toFloat() / i.total).coerceIn(0f, 1f)).clip(CircleShape).background(K.Kelp))
                }
            }
            if (i.expire > 0) PlanRow(t(if (i.renews) R.string.plan_renews else if (i.expired) R.string.plan_ended else R.string.plan_until), day(i.expire * 1000), soon || i.expired)
        }
    }
    Spacer(Modifier.height(24.dp))
}

@Composable
private fun PlanRow(title: String, value: String, alert: Boolean) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        BasicText(title, style = Type.Small, modifier = Modifier.weight(1f))
        Spacer(Modifier.width(12.dp))
        BasicText(value, style = Type.Body.numbers().copy(color = if (alert) K.Error else K.Text))
    }
}

/** Add (profile == null) or edit a profile. */
@Composable
fun ProfileEdit(profile: Profile?, link: String, error: String?, busy: Boolean, onSave: (name: String, source: String) -> Unit, onDelete: () -> Unit, onBack: () -> Unit) {
    val ctx = LocalContext.current
    var name by remember { mutableStateOf(profile?.name.orEmpty()) }
    var source by remember { mutableStateOf(profile?.let { if (it.url.isNotBlank()) it.url else it.links.joinToString("\n") } ?: link) }
    val save = { onSave(name.trim(), source.trim()) }
    Page(
        t(if (profile == null) R.string.new_profile else R.string.profile), onBack,
        bottom = { PrimaryButton(t(R.string.save), busy = busy, enabled = source.isNotBlank(), onClick = save) },
    ) {
        profile?.let { PlanCard(it.info) }
        SectionLabel(t(R.string.source), first = true)
        Field(
            source, { source = it }, t(R.string.source_hint), maxLines = 8,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, capitalization = KeyboardCapitalization.None),
            action = if (source.isEmpty()) ({
                FieldAction(t(R.string.paste)) {
                    val clip = ctx.getSystemService(ClipboardManager::class.java).primaryClip
                    source = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString()?.trim().orEmpty()
                }
            }) else null,
        )
        if (error != null) Note(error, K.Error) else Note(t(R.string.source_help))
        SectionLabel(t(R.string.name))
        Field(name, { name = it }, t(R.string.name_hint), keyboard = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences))
        if (profile != null) {
            // Two taps: a stray tap never deletes a profile.
            var armed by remember { mutableStateOf(false) }
            LaunchedEffect(armed) {
                if (armed) {
                    delay(4000)
                    armed = false
                }
            }
            Spacer(Modifier.height(32.dp))
            SecondaryButton(t(if (armed) R.string.delete_confirm else R.string.delete_profile), color = K.Error) { if (armed) onDelete() else armed = true }
        }
    }
}
