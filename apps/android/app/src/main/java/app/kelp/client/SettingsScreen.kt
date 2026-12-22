package app.kelp.client

import android.Manifest
import android.app.StatusBarManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import android.os.Build
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

const val SITE = "https://cdn.osmiumvps.com/app/"

/** A function, not a list built once: the AdGuard label follows a language change. */
fun dnsPresets() = listOf(
    "1.1.1.1" to "Cloudflare",
    "8.8.8.8" to "Google",
    "9.9.9.9" to "Quad9",
    "94.140.14.14" to t(R.string.dns_adguard),
)

fun dnsLabel(ip: String) = dnsPresets().firstOrNull { it.first == ip }?.second?.substringBefore(',') ?: ip

@Composable
fun SettingsScreen(s: Settings, onChange: (Settings) -> Unit, onDns: () -> Unit, onApps: () -> Unit, onLog: () -> Unit, version: String, update: String? = null, apk: Pair<String, String>? = null) {
    val ctx = LocalContext.current
    Page(t(R.string.settings)) {
        if (update != null) {
            Group(Modifier.padding(bottom = 24.dp)) { UpdateRow(update, apk) }
        }
        SectionLabel(t(R.string.sec_routing), first = true)
        Group {
            SwitchRow(t(R.string.ru_direct), t(R.string.ru_direct_hint), s.ruDirect) { onChange(s.copy(ruDirect = it)) }
            Divider()
            LinkRow(t(R.string.bypass_apps), if (s.bypassApps.isEmpty()) t(R.string.bypass_none) else "${s.bypassApps.size}", onClick = onApps)
        }
        SectionLabel(t(R.string.sec_network))
        Group {
            LinkRow("DNS", dnsLabel(s.dns), onClick = onDns)
            Divider()
            SwitchRow("IPv6", t(R.string.ipv6_hint), s.ipv6) { onChange(s.copy(ipv6 = it)) }
            Divider()
            SwitchRow(t(R.string.auto_update), t(R.string.auto_update_hint), s.autoUpdate) { onChange(s.copy(autoUpdate = it)) }
        }
        if (!BuildConfig.PLAY) SectionLabel(t(R.string.our_vpn))
        if (!BuildConfig.PLAY) Group {
            LinkRow(t(R.string.buy_sub)) { openUrl(ctx, "https://t.me/bourbonvpnbot") }
            Divider()
            LinkRow(t(R.string.our_channel)) { openUrl(ctx, "https://t.me/bourbonvpn") }
        }
        SectionLabel(t(R.string.sec_look))
        Look(s, onChange)
        SectionLabel(t(R.string.language))
        Group {
            val now = Lang.get(ctx)
            (listOf("" to t(R.string.lang_system)) + Lang.ALL).forEachIndexed { i, (tag, name) ->
                if (i > 0) Divider()
                ChoiceRow(name, null, now == tag, { (ctx as? android.app.Activity)?.let { Lang.set(it, tag) } })
            }
        }
        SectionLabel(t(R.string.sec_help))
        Group {
            if (Build.VERSION.SDK_INT >= 33) {
                LinkRow(t(R.string.tile), hint = t(R.string.tile_hint)) { addTile(ctx) }
                Divider()
            }
            LinkRow(t(R.string.log), hint = t(R.string.log_hint), onClick = onLog)
        }
        Note("Kelp $version")
    }
}

/** Asks the system to put Kelp's button into the quick settings. */
private fun addTile(ctx: Context) {
    if (Build.VERSION.SDK_INT < 33) return
    runCatching {
        ctx.getSystemService(StatusBarManager::class.java).requestAddTileService(
            ComponentName(ctx, KelpTile::class.java), "Kelp", Icon.createWithResource(ctx, R.drawable.ic_notif), {}, {},
        )
    }
}

/** Theme as two small pictures of itself, accent as dots. */
@Composable
internal fun Look(s: Settings, onChange: (Settings) -> Unit) {
    Group {
        Row(Modifier.padding(start = INSET, end = INSET, top = INSET), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            for ((id, name) in listOf("kelp" to R.string.theme_kelp, "rust" to R.string.theme_rust)) {
                val p = THEMES.getValue(id)
                val on = s.theme == id
                val accent = Color(if (on && s.accent != 0L) s.accent else p.accent)
                val shape = RoundedCornerShape(18.dp)
                // a small picture of the home screen in that theme: the round button, the status, the tab bar
                Column(
                    Modifier.weight(1f).clip(shape).background(Color(p.deep)).border(2.dp, if (on) K.Kelp else Color(p.line), shape)
                        .selectable(on, role = Role.RadioButton) { if (!on) onChange(s.copy(theme = id, accent = 0L)) },
                ) {
                    Column(Modifier.fillMaxWidth().padding(top = 18.dp, bottom = 14.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Box(Modifier.size(52.dp).border(3.dp, accent, CircleShape), contentAlignment = Alignment.Center) {
                            Box(Modifier.size(30.dp).clip(CircleShape).background(accent.copy(alpha = 0.18f)), contentAlignment = Alignment.Center) {
                                Box(Modifier.size(10.dp).clip(CircleShape).background(accent))
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        Box(Modifier.size(width = 56.dp, height = 6.dp).clip(CircleShape).background(Color(p.text)))
                        Spacer(Modifier.height(6.dp))
                        Box(Modifier.size(width = 36.dp, height = 5.dp).clip(CircleShape).background(Color(p.muted)))
                    }
                    Row(
                        Modifier.fillMaxWidth().background(Color(p.surface)).padding(start = 14.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        BasicText(t(name), style = Type.Body.copy(color = Color(p.text)), modifier = Modifier.weight(1f))
                        Box(
                            Modifier.size(22.dp).clip(CircleShape).background(if (on) K.Kelp else Color.Transparent).border(2.dp, if (on) K.Kelp else Color(p.line), CircleShape),
                            contentAlignment = Alignment.Center,
                        ) { if (on) Box(Modifier.size(8.dp).clip(CircleShape).background(Color(p.deep))) }
                    }
                }
            }
        }
        Spacer(Modifier.height(16.dp))
        val own = THEMES.getValue(if (s.theme in THEMES) s.theme else "kelp").accent
        val now = if (s.accent == 0L) own else s.accent
        Row(Modifier.fillMaxWidth().padding(start = INSET - 6.dp, end = INSET - 6.dp, bottom = INSET - 6.dp), horizontalArrangement = Arrangement.SpaceBetween) {
            ACCENTS.forEachIndexed { i, c ->
                val on = c == now
                Box(
                    Modifier.size(44.dp).clip(CircleShape).selectable(on, role = Role.RadioButton) { onChange(s.copy(accent = if (c == own) 0L else c)) }
                        .semantics { contentDescription = t(R.string.accent) + " ${i + 1}" },
                    contentAlignment = Alignment.Center,
                ) {
                    if (on) Box(Modifier.size(34.dp).border(2.dp, K.Text, CircleShape))
                    Box(Modifier.size(24.dp).clip(CircleShape).background(Color(c)))
                }
            }
        }
    }
}

@Composable
fun DnsScreen(current: String, onPick: (String) -> Unit, onBack: () -> Unit) {
    val presets = dnsPresets()
    val own = presets.none { it.first == current }
    var custom by remember { mutableStateOf(if (own) current else "") }
    val typed = custom.trim()
    Page("DNS", onBack) {
        BasicText(t(R.string.dns_hint), style = Type.Small, modifier = Modifier.padding(start = INSET, end = INSET, bottom = 16.dp))
        Group {
            presets.forEachIndexed { i, (ip, name) ->
                if (i > 0) Divider()
                ChoiceRow(name, ip, ip == current, { onPick(ip) })
            }
        }
        SectionLabel(t(R.string.dns_custom))
        val good = isIp(typed)
        val use = { if (good) onPick(typed) }
        Field(
            custom, { custom = it }, t(R.string.dns_custom_hint),
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri, autoCorrectEnabled = false, imeAction = ImeAction.Done), onDone = use,
            action = when {
                own && typed == current -> ({ Box(Modifier.padding(end = 12.dp)) { CheckIcon() } })
                good -> ({ FieldAction(t(R.string.dns_use)) { use() } })
                else -> null
            },
        )
        // only when it is clearly finished and clearly wrong
        if (!good && typed.length >= 7) Note(t(R.string.dns_bad), K.Error)
    }
}

/** Literal IPv4 or IPv6 only: a typo must not break the next connection. */
fun isIp(v: String): Boolean =
    v.matches(Regex("\\d{1,3}(\\.\\d{1,3}){3}")) && v.split(".").all { it.toInt() <= 255 } ||
        v.count { it == ':' } in 2..7 && v.all { it in "0123456789abcdefABCDEF:" } && runCatching { java.net.InetAddress.getByName(v) }.isSuccess

private class AppEntry(val pkg: String, val label: String)

/** Lives for the process: reopening the screen is instant. */
private object AppCache {
    @Volatile var list: List<AppEntry>? = null
    val icons = java.util.concurrent.ConcurrentHashMap<String, ImageBitmap>()
}

/**
 * Apps worth listing: launchable, ask for INTERNET, and installed by the user or updated
 * from the store (built-in vendor apps like recorders and flashlights stay out).
 * One getInstalledPackages call instead of a query per app keeps this fast.
 */
private fun loadApps(ctx: Context): List<AppEntry> {
    val pm = ctx.packageManager
    val net = pm.getInstalledPackages(PackageManager.GET_PERMISSIONS)
        .filter { it.requestedPermissions?.contains(Manifest.permission.INTERNET) == true }
        .associateBy { it.packageName }
    return pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
        .asSequence()
        .filter { it.activityInfo.packageName != ctx.packageName }
        .distinctBy { it.activityInfo.packageName }
        .filter { ri ->
            val f = (net[ri.activityInfo.packageName] ?: return@filter false).applicationInfo?.flags ?: 0
            f and ApplicationInfo.FLAG_SYSTEM == 0 || f and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP != 0
        }
        .map { AppEntry(it.activityInfo.packageName, it.loadLabel(pm).toString()) }
        .sortedWith(compareBy(java.text.Collator.getInstance()) { it.label })
        .toList()
}

@Composable
private fun AppIcon(pkg: String) {
    val ctx = LocalContext.current
    val px = with(LocalDensity.current) { 40.dp.roundToPx() }
    var icon by remember(pkg) { mutableStateOf(AppCache.icons[pkg]) }
    LaunchedEffect(pkg) {
        if (icon == null) icon = withContext(Dispatchers.IO) {
            runCatching {
                val d = ctx.packageManager.getApplicationIcon(pkg)
                val b = Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888)
                d.setBounds(0, 0, px, px)
                d.draw(android.graphics.Canvas(b))
                b.asImageBitmap().also { AppCache.icons[pkg] = it }
            }.getOrNull()
        }
    }
    // grey square only while the icon is loading
    Box(Modifier.size(40.dp).clip(RoundedCornerShape(10.dp)).background(if (icon == null) K.Line else Color.Transparent)) {
        icon?.let { Image(it, contentDescription = null, modifier = Modifier.fillMaxSize()) }
    }
}

@Composable
fun AppsScreen(selected: Set<String>, onChange: (Set<String>) -> Unit, onBack: () -> Unit, connected: Boolean = false) {
    val ctx = LocalContext.current
    var apps by remember { mutableStateOf(AppCache.list) }
    var query by remember { mutableStateOf("") }
    // Order fixed when the screen opens: checked apps first, rows don't jump while toggling.
    val pinned = remember { selected }
    LaunchedEffect(Unit) {
        // The last list at once, a fresh one right after: the process lives for days, apps come and go.
        apps = withContext(Dispatchers.IO) { loadApps(ctx).also { AppCache.list = it } }
    }
    Column(Modifier.fillMaxSize()) {
        Header(t(R.string.bypass_apps), onBack)
        Column(Modifier.padding(horizontal = SIDE)) {
            BasicText(t(R.string.apps_hint) + if (connected) " " + t(R.string.apps_apply) else "", style = Type.Small, modifier = Modifier.padding(start = INSET, end = INSET, top = 4.dp, bottom = 14.dp))
            Field(query, { query = it }, t(R.string.search), keyboard = KeyboardOptions(imeAction = ImeAction.Search), action = {
                if (query.isEmpty()) Box(Modifier.padding(end = 12.dp)) { SearchIcon() }
                else IconButton(t(R.string.clear), { query = "" }, size = 40.dp) { CloseIcon() }
            })
            Spacer(Modifier.height(12.dp))
        }
        val list = apps
        if (list == null) return@Column Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) { Spinner() }
        val visible = list
            .filter { query.isBlank() || it.label.contains(query.trim(), true) || it.pkg.contains(query.trim(), true) }
            .sortedBy { it.pkg !in pinned }
        if (visible.isEmpty()) return@Column Box(Modifier.padding(horizontal = SIDE)) { Note(t(R.string.nothing_found)) }
        // one card made of many rows: only its ends are round. The list itself is clipped round at the top,
        // so a search that leaves the list scrolled never shows a square top edge.
        val scroll = rememberLazyListState()
        LaunchedEffect(query) { scroll.scrollToItem(0) }
        LazyColumn(
            Modifier.weight(1f).padding(horizontal = SIDE).clip(RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp)),
            state = scroll, contentPadding = PaddingValues(bottom = 24.dp),
        ) {
            itemsIndexed(visible, key = { _, a -> a.pkg }) { i, a ->
                val on = a.pkg in selected
                val top = if (i == 0) 20.dp else 0.dp
                val bottom = if (i == visible.lastIndex) 20.dp else 0.dp
                Row(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(top, top, bottom, bottom)).background(K.Surface)
                        .toggleable(on, role = Role.Switch) { onChange(if (on) selected - a.pkg else selected + a.pkg) }.padding(horizontal = INSET, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    AppIcon(a.pkg)
                    Spacer(Modifier.width(14.dp))
                    BasicText(a.label, style = Type.Body, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    Spacer(Modifier.width(12.dp))
                    Toggle(on)
                }
            }
        }
    }
}

@Composable
fun LogScreen(verbose: Boolean, onVerbose: (Boolean) -> Unit, onBack: () -> Unit, copy: (String) -> Unit) {
    var log by remember { mutableStateOf(Engine.logs()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(1000)
            log = Engine.logs()
        }
    }
    val scroll = rememberScrollState()
    // New lines are at the bottom: start there and follow, unless the reader scrolled up.
    var follow by remember { mutableStateOf(true) }
    LaunchedEffect(scroll.isScrollInProgress) { if (!scroll.isScrollInProgress) follow = scroll.value >= scroll.maxValue - 40 }
    LaunchedEffect(log, scroll.maxValue) { if (follow) scroll.scrollTo(scroll.maxValue) }
    Column(Modifier.fillMaxSize()) {
        Header(t(R.string.log), onBack)
        Column(Modifier.weight(1f).padding(start = SIDE, end = SIDE, top = 4.dp, bottom = 16.dp)) {
            Group { SwitchRow(t(R.string.verbose), t(R.string.verbose_hint), verbose, onVerbose) }
            Spacer(Modifier.height(12.dp))
            Box(Modifier.weight(1f).fillMaxWidth().clip(Card).background(K.Surface).verticalScroll(scroll).padding(16.dp)) {
                if (log.isEmpty()) BasicText(t(R.string.log_empty), style = Type.Small)
                else SelectionContainer { BasicText(log, style = Type.Mono) }
            }
            Spacer(Modifier.height(12.dp))
            var copied by remember { mutableStateOf(false) }
            LaunchedEffect(copied) {
                if (copied) {
                    delay(1500)
                    copied = false
                }
            }
            PrimaryButton(t(if (copied) R.string.copied else R.string.copy_log), enabled = log.isNotEmpty()) {
                copy(log)
                copied = true
            }
        }
    }
}


/** The new version: one tap downloads it, checks it and opens Android's install window. */
@Composable
private fun UpdateRow(name: String, apk: Pair<String, String>?) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    // null: not started; 0..100: downloading; -1: failed
    var progress by remember { mutableStateOf<Int?>(null) }
    var file by remember { mutableStateOf<java.io.File?>(null) }
    fun go() {
        if (apk == null) return openUrl(ctx, SITE)
        file?.let { f ->
            if (!Updater.allowed(ctx)) Updater.askPermission(ctx) else Updater.install(ctx, f)
            return
        }
        if (progress != null && progress!! >= 0) return
        progress = 0
        scope.launch {
            val r = withContext(Dispatchers.IO) { runCatching { Updater.download(ctx, apk.first, apk.second) { p -> progress = p } } }
            r.onSuccess { f ->
                file = f
                progress = null
                if (!Updater.allowed(ctx)) Updater.askPermission(ctx) else Updater.install(ctx, f)
            }.onFailure { progress = -1 }
        }
    }
    val hint = when {
        apk == null -> t(R.string.update_hint)
        file != null -> if (Updater.allowed(ctx)) t(R.string.update_install) else t(R.string.update_allow)
        progress == -1 -> t(R.string.update_failed)
        progress != null -> t(R.string.update_downloading, progress!!)
        else -> t(R.string.update_tap)
    }
    LinkRow(t(R.string.update_ready, name), hint = hint, color = K.Kelp, onClick = ::go)
}
