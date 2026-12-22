package app.kelp.client

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal enum class Tab(val title: Int, val icon: TabIcon) {
    Home(R.string.tab_home, TabIcon.Home), Profiles(R.string.tab_profiles, TabIcon.Profiles), Settings(R.string.tab_settings, TabIcon.Settings)
}

/** A screen over the tabs. */
private sealed interface Sub {
    data class Edit(val profile: Profile?, val link: String = "") : Sub
    data object Dns : Sub
    data object Apps : Sub
    data object Log : Sub
}

private data class Place(val tab: Tab, val sub: Sub?)

class MainActivity : ComponentActivity() {
    companion object {
        /** The app is on the screen: what happens to the VPN is seen there. */
        @Volatile var visible = false
            private set
    }

    private lateinit var store: Store
    private val consent = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        if (it.resultCode == RESULT_OK) KelpVpn.start(this) else KelpVpn.denied()
    }
    // whatever the answer, the connection goes on
    private val notifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) { start() }
    private val deepLink = mutableStateOf<String?>(null)
    /** Grows every time the app comes to the front. */
    private val resumed = mutableIntStateOf(0)

    override fun attachBaseContext(base: android.content.Context) = super.attachBaseContext(Lang.wrap(base))

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        store = Store(this)
        store.settings.let { K.apply(it.theme, it.accent) }
        // Edge to edge on every Android version (15+ forces it anyway): the screen paints behind
        // transparent bars with light icons, so both themes look the same everywhere.
        enableEdgeToEdge(SystemBarStyle.dark(android.graphics.Color.TRANSPARENT), SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
        if (savedInstanceState == null) handle(intent) // a recreated screen must not add the link again
        setContent {
            CompositionLocalProvider(LocalIndication provides Press) {
                App(store, deepLink, resumed, ::connect, { KelpVpn.stop(this) }, ::copy)
            }
        }
    }

    override fun onStart() {
        super.onStart()
        visible = true
    }

    override fun onStop() {
        visible = false
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        resumed.intValue++
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    /** kelp://add/<subscription url>, or a server's own link. */
    private fun handle(i: Intent?) {
        val s = i?.data?.toString() ?: return
        if (!s.startsWith("kelp:", ignoreCase = true)) deepLink.value = s
        else s.indexOf("add/").takeIf { it >= 0 }?.let { deepLink.value = Uri.decode(s.substring(it + 4)) }
    }

    /** Connects to the picked server; the first time the system asks about notifications and the VPN. */
    private fun connect() {
        val ask = Build.VERSION.SDK_INT >= 33 && !store.askedNotifications &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        if (!ask) return start()
        store.askedNotifications = true
        notifications.launch(Manifest.permission.POST_NOTIFICATIONS)
    }

    private fun start() {
        val ask = VpnService.prepare(this) ?: return KelpVpn.start(this)
        runCatching { consent.launch(ask) }.onFailure { KelpVpn.denied() }
    }

    private fun copy(text: String) {
        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Kelp", text))
    }
}

@Composable
private fun App(store: Store, deepLink: MutableState<String?>, resumed: IntState, connect: () -> Unit, disconnect: () -> Unit, copy: (String) -> Unit) {
    var place by remember { mutableStateOf(Place(Tab.Home, null)) }
    fun go(tab: Tab) { place = Place(tab, null) }
    fun open(sub: Sub) { place = place.copy(sub = sub) }
    fun back() { place = if (place.sub != null) place.copy(sub = null) else Place(Tab.Home, null) }

    var profiles by remember { mutableStateOf(store.profiles()) }
    var pick by remember { mutableStateOf(store.pick) }
    var settings by remember { mutableStateOf(store.settings) }
    var bypassBefore by remember { mutableStateOf(settings.bypassApps) }
    var busy by remember { mutableStateOf(setOf<String>()) }
    /** Why the last refresh of a subscription failed (the old servers stay). */
    var updateErrors by remember { mutableStateOf(mapOf<String, String>()) }
    var editError by remember { mutableStateOf<String?>(null) }
    var saving by remember { mutableStateOf(false) }
    var update by remember { mutableStateOf(store.update()) }
    val state by KelpVpn.state.collectAsState()
    val scope = rememberCoroutineScope()
    val context = LocalContext.current

    val changed by Store.version.collectAsState()
    LaunchedEffect(changed) { if (changed > 0) profiles = store.profiles() }
    val current: Pair<Profile, Server>? = profiles.resolve(pick)
        ?: profiles.firstNotNullOfOrNull { p -> p.servers.firstOrNull()?.let { p to it } }

    fun editProfiles(f: (List<Profile>) -> List<Profile>) {
        profiles = store.edit(f)
    }

    /** With [reconnect] a running connection is made anew if it has to know about the change. */
    fun applySettings(s: Settings, reconnect: Boolean = true) {
        val quiet = s.copy(theme = settings.theme, accent = settings.accent, autoUpdate = settings.autoUpdate) == settings
        K.apply(s.theme, s.accent)
        settings = s
        store.settings = s
        if (!quiet && reconnect && state.active) connect()
    }

    fun choose(p: Pick) {
        val same = profiles.resolve(p)?.second?.link == current?.second?.link
        pick = p
        store.pick = p
        if (state.active && !same) connect()
    }

    suspend fun load(source: String): Result<Fetched> = withContext(Dispatchers.IO) {
        runCatching { if (source.startsWith("http", ignoreCase = true)) Store.fetch(source) else Fetched(Store.parse(source)) }
    }

    /** Refreshes every subscription now (the refresh button); returns when all are done. */
    suspend fun refreshAll(): List<Profile> {
        val ids = profiles.filter { it.url.isNotBlank() }.map { it.id }.toSet()
        if (ids.isEmpty() || busy.isNotEmpty()) return profiles
        busy = ids
        updateErrors = updateErrors - ids
        updateErrors = updateErrors + withContext(Dispatchers.IO) { store.updateAll(olderThanMs = 0, only = ids) }
        profiles = store.profiles()
        busy = emptySet()
        return profiles
    }

    fun save(old: Profile?, name: String, source: String) {
        if (saving) return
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
                    return@onSuccess
                }
                val isUrl = source.startsWith("http", ignoreCase = true)
                // The same subscription added again refreshes the one that is there.
                val known = old ?: if (isUrl) profiles.firstOrNull { it.url == source } else null
                val p = Profile(
                    id = known?.id ?: Store.newId(),
                    name = name.ifBlank { if (old == null) known?.name.orEmpty() else "" }
                        .ifBlank { title?.ifBlank { null } ?: if (isUrl) Uri.parse(source).host.orEmpty() else t(R.string.my_links) },
                    url = if (isUrl) source else "",
                    links = links,
                    updated = System.currentTimeMillis(),
                    info = info,
                )
                val before = current
                editProfiles { l -> if (known == null) l + p else l.map { if (it.id == p.id) p else it } }
                updateErrors = updateErrors - p.id
                if (pick == null) choose(Pick(p.id, 0, p.servers.firstOrNull()?.name.orEmpty()))
                // The server in use got another address or key: go on with the new one.
                val after = profiles.resolve(pick)?.second
                if (state.active && before?.first?.id == p.id && after != null && after.link != before.second.link) connect()
                if (place.sub is Sub.Edit) go(Tab.Profiles)
            }.onFailure { editError = t(R.string.err_load, Store.reason(it)) }
            saving = false
        }
    }

    // Subscriptions refresh every 10 minutes while the app is open (the VPN service does the same in background).
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(settings.autoUpdate) {
        if (settings.autoUpdate) owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                withContext(Dispatchers.IO) { store.updateAll() }
                delay(60_000)
            }
        }
    }
    var claiming by remember { mutableStateOf(false) }
    var claimError by remember { mutableStateOf<String?>(null) }
    /** The big button was pressed before there was anything to connect to: connect as soon as there is. */
    var eager by remember { mutableStateOf(false) }
    fun claimFree() {
        if (claiming) return
        claiming = true
        claimError = null
        scope.launch {
            withContext(Dispatchers.IO) { runCatching { Store.claimFree(store.context).let { it to Store.fetch(it) } } }
                .onSuccess { (url, got) ->
                    if (got.links.isEmpty()) {
                        claimError = t(R.string.err_no_servers)
                        return@onSuccess
                    }
                    store.freeTaken = true
                    if (profiles.none { it.url == url }) {
                        val p = Profile(Store.newId(), got.title ?: "BOURBON VPN", url, got.links, System.currentTimeMillis(), got.info)
                        editProfiles { l -> l + p }
                        if (pick == null) choose(Pick(p.id, 0, p.servers.firstOrNull()?.name.orEmpty()))
                        // not from the background: the system would show no question about the VPN there
                        if (eager && owner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) connect()
                    }
                }
                .onFailure { claimError = t(R.string.err_free, Store.reason(it)) }
            claiming = false
            eager = false
        }
    }
    // Back from the payment in Telegram: what was bought shows up at once, not in ten minutes.
    // The same when the connection fails: the traffic may have just run out, and that is what to say.
    LaunchedEffect(resumed.intValue, state is VpnState.Failed) {
        // Nothing added yet: the free plan comes by itself (again after a start without internet).
        if (profiles.isEmpty() && !store.freeTaken && deepLink.value == null) claimFree()
        else if (profiles.any { it.url.isNotBlank() && (it.info.buy.isNotEmpty() || state is VpnState.Failed) }) {
            withContext(Dispatchers.IO) { store.updateAll(olderThanMs = 15_000) }
        }
        if (!BuildConfig.PLAY) withContext(Dispatchers.IO) { store.checkUpdate() }
        update = if (BuildConfig.PLAY) null else store.update()
    }
    LaunchedEffect(deepLink.value) {
        deepLink.value?.let { link ->
            deepLink.value = null
            // On the screen, so it is seen what is being added and why it failed, if it did.
            open(Sub.Edit(null, link))
            save(null, "", link)
        }
    }

    /** Back, by the button or the gesture. Leaving the app list applies it: the VPN interface is made anew. */
    fun leave() {
        if (place.sub == Sub.Apps && state.active && settings.bypassApps != bypassBefore) connect()
        back()
    }
    BackHandler(enabled = place != Place(Tab.Home, null), onBack = ::leave)

    // the window behind the screen follows the theme (seen for a moment when the app opens)
    val activity = context as? Activity
    LaunchedEffect(K.Deep) { activity?.window?.setBackgroundDrawable(ColorDrawable(K.Deep.toArgb())) }
    Column(Modifier.fillMaxSize().background(K.Deep).windowInsetsPadding(WindowInsets.safeDrawing), horizontalAlignment = Alignment.CenterHorizontally) {
        AnimatedContent(
            place, Modifier.weight(1f).widthIn(max = 600.dp), label = "place",
            transitionSpec = {
                when {
                    initialState.sub == null && targetState.sub != null -> (slideInHorizontally(tween(240)) { it / 8 } + fadeIn(tween(200))) togetherWith fadeOut(tween(100))
                    initialState.sub != null && targetState.sub == null -> fadeIn(tween(200)) togetherWith (slideOutHorizontally(tween(200)) { it / 8 } + fadeOut(tween(120)))
                    else -> fadeIn(tween(160)) togetherWith fadeOut(tween(80))
                }
            },
        ) { at ->
            when (val s = at.sub) {
                is Sub.Edit -> ProfileEdit(
                    profile = s.profile, link = s.link, error = editError, busy = saving,
                    onSave = { name, source -> save(s.profile, name, source) },
                    onDelete = {
                        if (state.active && current?.first?.id == s.profile?.id) disconnect()
                        s.profile?.let { del -> editProfiles { l -> l.filter { it.id != del.id } } }
                        if (pick?.profile == s.profile?.id) {
                            pick = null
                            store.pick = null
                        }
                        back()
                    },
                    onBack = ::back,
                )
                Sub.Dns -> DnsScreen(settings.dns, { applySettings(settings.copy(dns = it)); back() }, ::back)
                Sub.Apps -> AppsScreen(settings.bypassApps, { applySettings(settings.copy(bypassApps = it), reconnect = false) }, ::leave, state.active)
                Sub.Log -> LogScreen(settings.verbose, { applySettings(settings.copy(verbose = it)) }, ::back, copy)
                null -> when (at.tab) {
                    Tab.Home -> Home(
                        state = if (claiming && eager) VpnState.Connecting else state,
                        server = current?.second, profile = current?.first, claiming = claiming,
                        ruDirect = settings.ruDirect, onRuDirect = { applySettings(settings.copy(ruDirect = it)) },
                        onConnect = {
                            when {
                                state.active -> disconnect()
                                current != null -> connect()
                                claiming && eager -> eager = false
                                profiles.isEmpty() && !store.freeTaken -> {
                                    eager = true
                                    claimFree() // on its way already, or the last try failed
                                }
                                else -> go(Tab.Profiles)
                            }
                        },
                        onServers = { go(Tab.Profiles) }, claimError = claimError,
                    )
                    Tab.Profiles -> Profiles(
                        profiles = profiles,
                        pick = current?.let { (p, srv) -> Pick(p.id, p.servers.indexOf(srv), srv.name) },
                        busy = busy, errors = updateErrors,
                        onPick = { choose(it); go(Tab.Home) }, onRefresh = ::refreshAll,
                        onEdit = { editError = null; open(Sub.Edit(it)) },
                        claiming = claiming, claimError = claimError, onFree = ::claimFree,
                    )
                    Tab.Settings -> SettingsScreen(
                        settings, { applySettings(it) },
                        onDns = { open(Sub.Dns) }, onApps = { bypassBefore = settings.bypassApps; open(Sub.Apps) }, onLog = { open(Sub.Log) },
                        version = Store.appVersion(context).first, update = update, apk = if (update != null) store.updateApk() else null,
                    )
                }
            }
        }
        if (place.sub == null) BottomBar(place.tab, news = update != null, onTab = ::go)
    }
}

@Composable
internal fun BottomBar(tab: Tab, news: Boolean = false, onTab: (Tab) -> Unit) {
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.fillMaxWidth().height(1.dp).background(K.Line.copy(alpha = 0.6f)))
        Row(Modifier.widthIn(max = 600.dp).fillMaxWidth().padding(horizontal = 12.dp, vertical = 5.dp)) {
            Tab.entries.forEach { one ->
                val on = one == tab
                Column(
                    Modifier.weight(1f).clip(RoundedCornerShape(16.dp)).selectable(on, role = Role.Tab) { onTab(one) }.padding(vertical = 7.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Box {
                        TabGlyph(one.icon, if (on) K.Kelp else K.Muted)
                        if (news && one == Tab.Settings) Box(Modifier.align(Alignment.TopEnd).offset(x = 4.dp).size(8.dp).clip(CircleShape).background(K.Kelp))
                    }
                    Spacer(Modifier.height(3.dp))
                    BasicText(t(one.title), style = Type.Tab.copy(color = if (on) K.Text else K.Muted), maxLines = 1)
                }
            }
        }
    }
}
