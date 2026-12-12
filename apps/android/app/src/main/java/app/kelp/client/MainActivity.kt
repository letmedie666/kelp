package app.kelp.client

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.enableEdgeToEdge
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal enum class Tab(val title: Int, val icon: TabIcon) {
    Home(R.string.tab_home, TabIcon.Home), Profiles(R.string.tab_profiles, TabIcon.Profiles), Settings(R.string.tab_settings, TabIcon.Settings)
}

private sealed interface Sub {
    data class Edit(val profile: Profile?, val link: String = "") : Sub
    data object Dns : Sub
    data object Apps : Sub
    data object Log : Sub
}

class MainActivity : ComponentActivity() {
    private lateinit var store: Store
    private var pendingStart: (() -> Unit)? = null
    private val vpnPermission = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        if (it.resultCode == RESULT_OK) pendingStart?.invoke() else KelpVpn.denied()
        pendingStart = null
    }
    private val deepLink = mutableStateOf<String?>(null)
    /** Grows every time the app comes to the front. */
    private val resumed = mutableIntStateOf(0)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        store = Store(this)
        store.copyRules()
        store.settings.let { K.apply(it.theme, it.accent) }
        // Edge to edge on every Android version (15+ forces it anyway): the screen paints behind
        // transparent bars with light icons, so both themes look the same everywhere.
        enableEdgeToEdge(SystemBarStyle.dark(android.graphics.Color.TRANSPARENT), SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
        window.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(K.Deep.toArgb()))
        if (Build.VERSION.SDK_INT >= 33) requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        if (savedInstanceState == null) handle(intent) // a recreated screen must not add the link again
        val version = packageManager.getPackageInfo(packageName, 0).versionName.orEmpty()
        setContent { App(store, deepLink, resumed, ::connect, ::disconnect, ::copy, version) }
    }

    override fun onResume() {
        super.onResume()
        resumed.intValue++
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    /** kelp://add/<subscription url> */
    private fun handle(i: Intent?) {
        val s = i?.data?.toString() ?: return
        val p = s.indexOf("add/")
        if (p >= 0) deepLink.value = android.net.Uri.decode(s.substring(p + 4))
    }

    private fun connect(server: Server, s: Settings) {
        val start = {
            startForegroundService(
                Intent(this, KelpVpn::class.java)
                    .putExtra(KelpVpn.EXTRA_CONFIG, store.config(server.link, s))
                    .putExtra(KelpVpn.EXTRA_NAME, server.name)
                    .putExtra(KelpVpn.EXTRA_IPV6, s.ipv6)
                    .putStringArrayListExtra(KelpVpn.EXTRA_BYPASS, ArrayList(s.bypassApps))
                    .putExtra(KelpVpn.EXTRA_LINK, server.link)
            )
        }
        val ask = VpnService.prepare(this)
        if (ask == null) start() else {
            pendingStart = { start() }
            vpnPermission.launch(ask)
        }
    }

    private fun disconnect() {
        startService(Intent(this, KelpVpn::class.java).setAction(KelpVpn.ACTION_STOP))
    }

    private fun copy(text: String) {
        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Kelp", text))
    }
}

@Composable
private fun App(
    store: Store,
    deepLink: MutableState<String?>,
    resumed: IntState,
    connect: (Server, Settings) -> Unit,
    disconnect: () -> Unit,
    copy: (String) -> Unit,
    version: String,
) {
    var tab by remember { mutableStateOf(Tab.Home) }
    var sub by remember { mutableStateOf<Sub?>(null) }
    var appsAtOpen by remember { mutableStateOf<Set<String>>(emptySet()) }
    var profiles by remember { mutableStateOf(store.profiles()) }
    var pick by remember { mutableStateOf(store.pick) }
    var settings by remember { mutableStateOf(store.settings) }
    var busy by remember { mutableStateOf(setOf<String>()) }
    /** Why the last refresh of a subscription failed (the old servers stay). */
    var updateErrors by remember { mutableStateOf(mapOf<String, String>()) }
    var editError by remember { mutableStateOf<String?>(null) }
    var saving by remember { mutableStateOf(false) }
    val state by KelpVpn.state.collectAsState()
    val scope = rememberCoroutineScope()

    val bg by Store.version.collectAsState()
    LaunchedEffect(bg) { if (bg > 0) profiles = store.profiles() }
    val current: Pair<Profile, Server>? = profiles.resolve(pick)
        ?: profiles.firstNotNullOfOrNull { p -> p.servers.firstOrNull()?.let { p to it } }

    val connected = state is VpnState.On || state == VpnState.Connecting

    fun editProfiles(f: (List<Profile>) -> List<Profile>) {
        profiles = store.edit(f)
    }

    fun applySettings(s: Settings) {
        // theme/accent only repaint; anything else rebuilds the tunnel config
        val lookOnly = s.copy(theme = settings.theme, accent = settings.accent) == settings
        K.apply(s.theme, s.accent)
        settings = s
        store.settings = s
        if (!lookOnly && connected) current?.let { connect(it.second, s) }
    }

    fun choose(p: Pick) {
        val same = profiles.resolve(p)?.second?.link == current?.second?.link
        pick = p
        store.pick = p
        if (connected && !same) profiles.resolve(p)?.let { connect(it.second, settings) }
    }

    suspend fun load(source: String): Result<Fetched> = withContext(Dispatchers.IO) {
        runCatching { if (source.startsWith("http")) Store.fetch(source) else Fetched(Store.parse(source)) }
    }

    /** Refreshes every subscription now (the refresh button); returns when all are done. */
    suspend fun refreshAll(): List<Profile> {
        val list = profiles.filter { it.url.isNotBlank() && it.id !in busy }
        if (list.isEmpty()) return profiles
        busy = busy + list.map { it.id }
        val results = coroutineScope { list.map { p -> async { p.id to load(p.url) } }.awaitAll() }
        val now = System.currentTimeMillis()
        val got = results.mapNotNull { (id, r) -> r.getOrNull()?.takeIf { it.links.isNotEmpty() }?.let { id to it } }.toMap()
        if (got.isNotEmpty()) editProfiles { l -> l.map { p -> got[p.id]?.let { f -> p.copy(links = f.links, updated = now, info = f.info) } ?: p } }
        updateErrors = updateErrors - list.map { it.id }.toSet() + results.mapNotNull { (id, r) ->
            when {
                r.isFailure -> id to t(R.string.err_update, r.exceptionOrNull()?.message.orEmpty())
                r.getOrNull()?.links.isNullOrEmpty() -> id to t(R.string.err_update, t(R.string.err_no_servers))
                else -> null
            }
        }
        busy = busy - list.map { it.id }.toSet()
        return profiles
    }

    fun save(old: Profile?, name: String, source: String) {
        if (source.isBlank()) {
            editError = t(R.string.err_empty_source)
            return
        }
        saving = true
        editError = null
        scope.launch {
            load(source).onSuccess { (links, title, info) ->
                if (links.isEmpty()) {
                    editError = t(R.string.err_no_servers)
                } else {
                    val isUrl = source.startsWith("http")
                    // The same subscription added again refreshes the one that is there.
                    val known = old ?: if (isUrl) profiles.firstOrNull { it.url == source } else null
                    val p = Profile(
                        id = known?.id ?: Store.newId(),
                        name = name.ifBlank { if (old == null) known?.name.orEmpty() else "" }.ifBlank { title ?: if (isUrl) android.net.Uri.parse(source).host.orEmpty() else t(R.string.my_links) },
                        url = if (isUrl) source else "",
                        links = links,
                        updated = System.currentTimeMillis(),
                        info = info,
                    )
                    val before = current
                    editProfiles { l -> if (known == null) l + p else l.map { if (it.id == p.id) p else it } }
                    if (pick == null) choose(Pick(p.id, 0, p.servers.firstOrNull()?.name.orEmpty()))
                    // The server in use got another address or key: go on with the new one.
                    val after = (profiles.resolve(pick))?.second
                    if (connected && before?.first?.id == p.id && after != null && after.link != before.second.link) connect(after, settings)
                    if (sub is Sub.Edit) {
                        sub = null
                        tab = Tab.Profiles
                    }
                }
            }.onFailure { editError = t(R.string.err_load, it.message.orEmpty()) }
            saving = false
        }
    }

    // Subscriptions refresh every 10 minutes while the app is open (the VPN service does the same in background).
    LaunchedEffect(settings.autoUpdate) {
        while (settings.autoUpdate) {
            val changed = withContext(Dispatchers.IO) { store.updateAll() }
            if (changed) profiles = store.profiles()
            kotlinx.coroutines.delay(60_000)
        }
    }
    var claiming by remember { mutableStateOf(false) }
    var claimError by remember { mutableStateOf<String?>(null) }
    fun claimFree() {
        if (claiming) return
        claiming = true
        claimError = null
        scope.launch {
            withContext(Dispatchers.IO) { runCatching { Store.claimFree(store.context).let { it to Store.fetch(it) } } }
                .onSuccess { (url, got) ->
                    if (got.links.isEmpty()) claimError = t(R.string.err_no_servers) else store.freeTaken = true
                    if (got.links.isNotEmpty() && profiles.none { it.url == url }) {
                        val p = Profile(Store.newId(), got.title ?: "BOURBON VPN", url, got.links, System.currentTimeMillis(), got.info)
                        editProfiles { l -> l + p }
                        if (pick == null) choose(Pick(p.id, 0, p.servers.firstOrNull()?.name.orEmpty()))
                    }
                }
                .onFailure { claimError = t(R.string.err_load, it.message.orEmpty()) }
            claiming = false
        }
    }
    // Back from the payment in Telegram: what was bought shows up at once, not in ten minutes.
    // The same when the connection fails: the traffic may have just run out, and that is what to say.
    LaunchedEffect(resumed.intValue, state is VpnState.Failed) {
        // Nothing added yet: the free plan comes by itself (again after a start without internet).
        if (profiles.isEmpty() && !store.freeTaken && deepLink.value == null) claimFree()
        else if (profiles.any { it.url.isNotBlank() && (it.info.buy.isNotEmpty() || state is VpnState.Failed) }) {
            withContext(Dispatchers.IO) { store.updateAll(olderThanMs = 15_000) }
            profiles = store.profiles()
        }
    }
    LaunchedEffect(deepLink.value) {
        deepLink.value?.let { url ->
            deepLink.value = null
            // On the screen, so it is seen what is being added and why it failed, if it did.
            sub = Sub.Edit(null, url)
            save(null, "", url)
        }
    }
    BackHandler(enabled = sub != null || tab != Tab.Home) {
        // the system back gesture applies the app list the same way the header button does
        if (sub == Sub.Apps && connected && settings.bypassApps != appsAtOpen) current?.let { connect(it.second, settings) }
        if (sub != null) sub = null else tab = Tab.Home
    }

    val activity = androidx.compose.ui.platform.LocalContext.current as? android.app.Activity
    // the window behind the screen follows the theme (seen for a moment when the app opens)
    LaunchedEffect(K.Deep) { activity?.window?.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(K.Deep.toArgb())) }
    Column(Modifier.fillMaxSize().background(K.Deep).windowInsetsPadding(WindowInsets.safeDrawing)) {
        Box(Modifier.weight(1f)) {
            when (val s = sub) {
                is Sub.Edit -> key(s) { ProfileEdit(
                    profile = s.profile, link = s.link, error = editError, busy = saving,
                    onSave = { name, source -> save(s.profile, name, source) },
                    onDelete = {
                        if (connected && current?.first?.id == s.profile?.id) disconnect()
                        s.profile?.let { del -> editProfiles { l -> l.filter { it.id != del.id } } }
                        if (pick?.profile == s.profile?.id) {
                            pick = null
                            store.pick = null
                        }
                        sub = null
                    },
                    onBack = { sub = null },
                ) }
                Sub.Dns -> DnsScreen(settings.dns, { applySettings(settings.copy(dns = it)); sub = null }, { sub = null })
                Sub.Apps -> AppsScreen(settings.bypassApps, { settings = settings.copy(bypassApps = it); store.settings = settings }, {
                    sub = null
                    if (connected && settings.bypassApps != appsAtOpen) current?.let { connect(it.second, settings) }
                }, connected)
                Sub.Log -> LogScreen({ sub = null }, copy)
                null -> when (tab) {
                    Tab.Home -> Home(
                        state = state,
                        server = current?.second,
                        profile = current?.first,
                        claiming = claiming,
                        ruDirect = settings.ruDirect,
                        onRuDirect = { applySettings(settings.copy(ruDirect = it)) },
                        onConnect = {
                            if (connected) disconnect()
                            else current?.let { connect(it.second, settings) } ?: run { tab = Tab.Profiles }
                        },
                        onServers = { tab = Tab.Profiles },
                    )
                    Tab.Profiles -> Profiles(
                        profiles = profiles,
                        pick = current?.let { (p, srv) -> Pick(p.id, p.servers.indexOf(srv), srv.name) },
                        busy = busy,
                        onPick = { choose(it); tab = Tab.Home },
                        errors = updateErrors,
                        onRefresh = ::refreshAll,
                        onEdit = { editError = null; sub = Sub.Edit(it) },
                        claiming = claiming, claimError = claimError, onFree = ::claimFree,
                    )
                    Tab.Settings -> SettingsScreen(
                        settings, ::applySettings,
                        onDns = { sub = Sub.Dns }, onApps = { appsAtOpen = settings.bypassApps; sub = Sub.Apps }, onLog = { sub = Sub.Log }, version = version,
                    )
                }
            }
        }
        if (sub == null) BottomBar(tab) { tab = it }
    }
}

@Composable
internal fun BottomBar(tab: Tab, onTab: (Tab) -> Unit) {
    Column {
        Box(Modifier.fillMaxWidth().height(1.dp).background(K.Line))
        Row(Modifier.fillMaxWidth().background(K.Deep).padding(horizontal = 12.dp, vertical = 6.dp)) {
            Tab.entries.forEach { t ->
                val on = t == tab
                Column(
                    Modifier.weight(1f).clip(androidx.compose.foundation.shape.RoundedCornerShape(14.dp)).clickable { onTab(t) }.padding(vertical = 8.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    TabGlyph(t.icon, if (on) K.Kelp else K.Muted)
                    Spacer(Modifier.height(4.dp))
                    BasicText(t(t.title), style = Type.Small.copy(color = if (on) K.Text else K.Muted, fontSize = androidx.compose.ui.unit.TextUnit(12f, androidx.compose.ui.unit.TextUnitType.Sp)))
                }
            }
        }
    }
}
