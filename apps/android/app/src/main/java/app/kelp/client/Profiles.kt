package app.kelp.client

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.text.DateFormat
import kotlinx.coroutines.launch
import java.util.Date

@Composable
fun Profiles(
    profiles: List<Profile>,
    pick: Pick?,
    busy: Set<String>,
    errors: Map<String, String>,
    onPick: (Pick) -> Unit,
    onRefresh: suspend () -> List<Profile>,
    onEdit: (Profile?) -> Unit,
    claiming: Boolean,
    claimError: String?,
    onFree: () -> Unit,
) {
    val ctx = androidx.compose.ui.platform.LocalContext.current
    var open by remember { mutableStateOf(setOfNotNull(pick?.profile)) }
    val scope = rememberCoroutineScope()
    // URL test results for this screen: link -> ms (-1 = failed, -2 = testing)
    var delays by remember { mutableStateOf(mapOf<String, Long>()) }
    var testing by remember { mutableStateOf(false) }
    val vpn by KelpVpn.state.collectAsState()
    fun pingAll(profiles: List<Profile>) {
        val links = profiles.filter { it.id in open }.ifEmpty { profiles }.flatMap { it.servers }.map { it.link }.distinct()
        if (links.isEmpty()) {
            testing = false
            return
        }
        delays = delays + links.associateWith { -2L }
        val sem = kotlinx.coroutines.sync.Semaphore(4)
        links.forEach { l ->
            scope.launch {
                sem.acquire()
                try {
                    val ms = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                        // olcRTC can't be checked without joining the call: only through the live tunnel
                        if (l.startsWith("olcrtc://")) {
                            if (vpn is VpnState.On && pick != null && profiles.resolve(pick)?.second?.link == l) Core.tunnelPing() else -3L
                        } else Core.urlTest(l)
                    }
                    delays = delays + (l to ms)
                } finally {
                    sem.release()
                    if (delays.values.none { it == -2L }) testing = false
                }
            }
        }
    }
    fun testAll() {
        if (testing) return
        testing = true
        // subscriptions first, so the fresh servers are the ones pinged
        scope.launch { pingAll(onRefresh()) }
    }
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp)) {
        Header(t(R.string.profiles)) {
            if (profiles.isNotEmpty()) {
                RoundButton(40.dp, K.Surface, t(R.string.refresh_servers), { testAll() }) { RefreshIcon(testing) }
                Spacer(Modifier.width(8.dp))
            }
            // the empty screen has its own big add button
            if (profiles.isNotEmpty()) Row(
                Modifier.height(40.dp).clip(RoundedCornerShape(20.dp)).background(K.Surface)
                    .clickable(role = androidx.compose.ui.semantics.Role.Button) { onEdit(null) }.padding(start = 12.dp, end = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                PlusIcon()
                Spacer(Modifier.width(6.dp))
                BasicText(t(R.string.add), style = Type.Body.copy(color = K.Kelp, fontSize = Type.Small.fontSize))
            }
        }
        if (profiles.isEmpty()) {
            Column(Modifier.fillMaxWidth().padding(top = 24.dp)) {
                BasicText(t(R.string.no_profiles), style = Type.Body)
                Spacer(Modifier.height(6.dp))
                BasicText(t(R.string.no_profiles_hint), style = Type.Small)
                Spacer(Modifier.height(16.dp))
                PrimaryButton(if (claiming) t(R.string.loading) else t(R.string.free_get)) { if (!claiming) onFree() }
                claimError?.let { BasicText(it, style = Type.Small.copy(color = K.Error), modifier = Modifier.padding(top = 10.dp, start = 4.dp)) }
                Spacer(Modifier.height(10.dp))
                SecondaryButton(t(R.string.add_profile)) { onEdit(null) }
            }
            return@Column
        }
        LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp), contentPadding = PaddingValues(bottom = 16.dp)) {
            items(profiles, key = { it.id }) { p ->
                val expanded = p.id in open
                Column(Modifier.fillMaxWidth().clip(Card).background(K.Surface)) {
                    Row(
                        Modifier.fillMaxWidth().clickable { open = if (expanded) open - p.id else open + p.id }.padding(start = 18.dp, end = 8.dp, top = 14.dp, bottom = 14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(Modifier.weight(1f)) {
                            BasicText(p.name.ifBlank { t(R.string.untitled) }, style = Type.Body, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            val n = p.servers.size
                            val info = when {
                                p.id in busy -> t(R.string.updating)
                                p.url.isBlank() -> t(R.string.n_servers_own, n)
                                p.updated > 0 -> t(R.string.n_servers_updated, n, updatedAt(p.updated))
                                else -> t(R.string.n_servers, n)
                            }
                            BasicText(info, style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            // Only trouble belongs in the list; the plan itself is on the edit screen.
                            (planProblem(p.info) ?: errors[p.id]?.takeIf { p.id !in busy })?.let {
                                BasicText(it, style = Type.Small.copy(color = K.Error), maxLines = 2, overflow = TextOverflow.Ellipsis)
                            }
                        }
                        Spacer(Modifier.width(8.dp))
                        // folds and unfolds the server list (the whole row does the same)
                        val turn by androidx.compose.animation.core.animateFloatAsState(if (expanded) 180f else 0f, androidx.compose.animation.core.tween(200), label = "fold")
                        RoundButton(36.dp, K.Line.copy(alpha = 0.55f)) { Box(Modifier.graphicsLayer { rotationZ = turn }) { ChevronDown() } }
                        Spacer(Modifier.width(8.dp))
                        RoundButton(36.dp, K.Line.copy(alpha = 0.55f), t(R.string.edit_profile), { onEdit(p) }) { PencilIcon(K.Text) }
                    }
                    if (expanded) {
                        Box(Modifier.fillMaxWidth().height(1.dp).background(K.Line))
                        p.servers.forEachIndexed { i, s ->
                            val sel = pick?.profile == p.id && pick.index == i
                            Row(
                                Modifier.fillMaxWidth().clickable { onPick(Pick(p.id, i, s.name)) }.padding(horizontal = 18.dp, vertical = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(Modifier.weight(1f)) {
                                    BasicText(s.name, style = Type.Body.copy(color = if (sel) K.Kelp else K.Text), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    BasicText(s.protocol, style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                                delays[s.link]?.takeIf { it != -3L }?.let { ms ->
                                    Spacer(Modifier.width(10.dp))
                                    BasicText(
                                        when {
                                            ms == -2L -> "…"
                                            ms < 0 -> t(R.string.no_answer)
                                            else -> t(R.string.ping_ms, ms)
                                        },
                                        style = Type.Small.copy(color = if (ms == -2L) K.Muted else delayColor(ms)),
                                    )
                                }
                                Spacer(Modifier.width(16.dp))
                                RadioDot(sel)
                            }
                        }
                        p.info.locked.forEach { l ->
                            Row(
                                Modifier.fillMaxWidth().clickable(onClickLabel = t(R.string.buy_sub)) { openUrl(ctx, p.info.buy) }.padding(horizontal = 18.dp, vertical = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(Modifier.weight(1f)) {
                                    BasicText(l.name, style = Type.Body.copy(color = K.Muted), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    BasicText(t(R.string.locked_hint), style = Type.Small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                                Spacer(Modifier.width(16.dp))
                                LockIcon()
                            }
                        }
                        if (p.info.buy.isNotEmpty()) {
                            Box(Modifier.padding(start = 18.dp, end = 18.dp, top = 4.dp, bottom = 16.dp)) {
                                PrimaryButton(t(R.string.buy_unlimited)) { openUrl(ctx, p.info.buy) }
                            }
                        }
                        if (p.servers.isEmpty()) BasicText(t(R.string.profile_empty), style = Type.Small, modifier = Modifier.padding(18.dp))
                    }
                }
            }
        }
    }
}

/** Time for today, the date too for anything older. */
private fun updatedAt(ms: Long): String =
    if (android.text.format.DateUtils.isToday(ms)) DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(ms))
    else DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(ms))

/** The plan of a subscription: what is left and until when, for any provider that sends it. */
@Composable
private fun PlanCard(i: SubInfo) {
    if (i.total <= 0 && i.expire <= 0) return
    val problem = planProblem(i)
    val soon = !i.renews && i.expire > 0 && i.expire * 1000 - System.currentTimeMillis() < 3 * 86_400_000L
    SectionLabel(t(R.string.plan))
    Column(Modifier.fillMaxWidth().clip(Card).background(K.Surface).padding(horizontal = 18.dp, vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        if (i.total > 0) {
            PlanRow(t(R.string.plan_left), t(R.string.plan_left_of, wholeBytes(i.left), wholeBytes(i.total)), i.outOfTraffic)
            Box(Modifier.fillMaxWidth().height(4.dp).clip(CircleShape).background(K.Line)) {
                Box(Modifier.fillMaxHeight().fillMaxWidth((i.left.toFloat() / i.total).coerceIn(0f, 1f)).clip(CircleShape).background(K.Kelp))
            }
        }
        if (i.expire > 0) PlanRow(
            t(if (i.renews) R.string.plan_renews else if (i.expired) R.string.plan_ended else R.string.plan_until), day(i.expire * 1000), soon || (problem != null && i.expired),
        )
    }
}

@Composable
private fun PlanRow(title: String, value: String, alert: Boolean) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        BasicText(title, style = Type.Small, modifier = Modifier.weight(1f))
        Spacer(Modifier.width(12.dp))
        BasicText(value, style = Type.Body.copy(color = if (alert) K.Error else K.Text))
    }
}

/** Add (profile == null) or edit a profile. */
@Composable
fun ProfileEdit(profile: Profile?, link: String, error: String?, busy: Boolean, onSave: (name: String, source: String) -> Unit, onDelete: () -> Unit, onBack: () -> Unit) {
    var name by remember { mutableStateOf(profile?.name.orEmpty()) }
    var source by remember { mutableStateOf(profile?.let { if (it.url.isNotBlank()) it.url else it.links.joinToString("\n") } ?: link) }
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp).verticalScroll(rememberScrollState())) {
        Header(if (profile == null) t(R.string.new_profile) else t(R.string.profile), onBack)
        profile?.let { PlanCard(it.info) }
        SectionLabel(t(R.string.name))
        Field(name, { name = it }, t(R.string.name_hint))
        SectionLabel(t(R.string.source))
        Field(source, { source = it }, t(R.string.source_hint), maxLines = 8)
        BasicText(t(R.string.source_help), style = Type.Small, modifier = Modifier.padding(top = 8.dp, start = 4.dp))
        error?.let { BasicText(it, style = Type.Small.copy(color = K.Error), modifier = Modifier.padding(top = 12.dp, start = 4.dp)) }
        Spacer(Modifier.height(20.dp))
        PrimaryButton(if (busy) t(R.string.loading) else t(R.string.save)) { if (!busy) onSave(name.trim(), source.trim()) }
        if (profile != null) {
            // Two taps: a stray tap never deletes a profile.
            var armed by remember { mutableStateOf(false) }
            LaunchedEffect(armed) {
                if (armed) {
                    kotlinx.coroutines.delay(4000)
                    armed = false
                }
            }
            // Quieter than Save on purpose: tonal fill, red text, set apart.
            Spacer(Modifier.height(28.dp))
            SecondaryButton(if (armed) t(R.string.delete_confirm) else t(R.string.delete_profile), color = K.Error) { if (armed) onDelete() else armed = true }
        }
        Spacer(Modifier.height(24.dp))
    }
}
