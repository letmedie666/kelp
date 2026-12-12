package app.kelp.client

import android.Manifest
import androidx.compose.animation.core.animateFloat
import androidx.compose.ui.graphics.asImageBitmap
import android.content.Intent
import android.content.pm.PackageManager
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** A function, not a list built once: the AdGuard label follows a language change. */
fun dnsPresets() = listOf(
    "1.1.1.1" to "Cloudflare",
    "8.8.8.8" to "Google",
    "9.9.9.9" to "Quad9",
    "94.140.14.14" to t(R.string.dns_adguard),
)

fun dnsLabel(ip: String) = dnsPresets().firstOrNull { it.first == ip }?.second ?: ip

@Composable
fun SettingsScreen(s: Settings, onChange: (Settings) -> Unit, onDns: () -> Unit, onApps: () -> Unit, onLog: () -> Unit, version: String) {
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp).verticalScroll(rememberScrollState())) {
        Header(t(R.string.settings))
        SectionLabel(t(R.string.sec_routing))
        ToggleRow(t(R.string.ru_direct), t(R.string.ru_direct_settings_hint), s.ruDirect) { onChange(s.copy(ruDirect = it)) }
        Spacer(Modifier.height(8.dp))
        NavRow(t(R.string.bypass_apps), if (s.bypassApps.isEmpty()) t(R.string.bypass_none) else t(R.string.bypass_n, s.bypassApps.size), onApps)
        SectionLabel(t(R.string.sec_network))
        NavRow("DNS", dnsLabel(s.dns), onDns)
        Spacer(Modifier.height(8.dp))
        ToggleRow("IPv6", t(R.string.ipv6_hint), s.ipv6) { onChange(s.copy(ipv6 = it)) }
        SectionLabel(t(R.string.sec_subs))
        ToggleRow(t(R.string.auto_update), t(R.string.auto_update_hint), s.autoUpdate) { onChange(s.copy(autoUpdate = it)) }
        val ctx = androidx.compose.ui.platform.LocalContext.current
        val open = { name: String -> openUrl(ctx, "https://t.me/$name") }
        SectionLabel(t(R.string.our_vpn))
        NavRow("BOURBON VPN", t(R.string.buy_sub)) { open("bourbonvpnbot") }
        Spacer(Modifier.height(8.dp))
        NavRow(t(R.string.our_channel), "@bourbonvpn") { open("bourbonvpn") }
        SectionLabel(t(R.string.sec_look))
        NavRow(t(R.string.theme), if (s.theme == "rust") t(R.string.theme_rust) else t(R.string.theme_kelp)) {
            onChange(s.copy(theme = if (s.theme == "rust") "kelp" else "rust", accent = 0L))
        }
        Spacer(Modifier.height(8.dp))
        Column(Modifier.fillMaxWidth().clip(Card).background(K.Surface).padding(horizontal = 18.dp, vertical = 14.dp)) {
            BasicText(t(R.string.accent), style = Type.Body)
            Spacer(Modifier.height(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                ACCENTS.forEach { c ->
                    val themeDefault = (THEMES[s.theme] ?: THEMES.getValue("kelp")).accent
                    val selected = (if (s.accent == 0L) themeDefault else s.accent) == c
                    Box(
                        Modifier.size(32.dp).clip(androidx.compose.foundation.shape.CircleShape)
                            .background(if (selected) K.Text else K.Surface)
                            .clickable { onChange(s.copy(accent = if (c == themeDefault) 0L else c)) }
                            .padding(3.dp)
                            .clip(androidx.compose.foundation.shape.CircleShape)
                            .background(K.Surface)
                            .padding(2.dp)
                            .clip(androidx.compose.foundation.shape.CircleShape)
                            .background(androidx.compose.ui.graphics.Color(c))
                    )
                }
            }
        }
        SectionLabel(t(R.string.sec_help))
        ToggleRow(t(R.string.verbose), t(R.string.verbose_hint), s.verbose) { onChange(s.copy(verbose = it)) }
        Spacer(Modifier.height(8.dp))
        NavRow(t(R.string.log), t(R.string.log_hint), onLog)
        BasicText("Kelp $version", style = Type.Small, modifier = Modifier.padding(top = 20.dp, bottom = 24.dp, start = 4.dp))
    }
}

@Composable
fun DnsScreen(current: String, onPick: (String) -> Unit, onBack: () -> Unit) {
    val presets = dnsPresets()
    var custom by remember { mutableStateOf(if (presets.any { it.first == current }) "" else current) }
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp).verticalScroll(rememberScrollState())) {
        Header("DNS", onBack)
        BasicText(t(R.string.dns_hint), style = Type.Small, modifier = Modifier.padding(bottom = 12.dp))
        presets.forEach { (ip, name) ->
            Row(
                Modifier.fillMaxWidth().padding(bottom = 8.dp).clip(Card).background(K.Surface).clickable { onPick(ip) }.padding(horizontal = 18.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    BasicText(name, style = Type.Body.copy(color = if (ip == current) K.Kelp else K.Text))
                    BasicText(ip, style = Type.Small)
                }
                Spacer(Modifier.width(16.dp))
                RadioDot(ip == current)
            }
        }
        SectionLabel(t(R.string.dns_custom))
        Field(custom, { custom = it }, t(R.string.dns_custom_hint))
        if (custom.isNotEmpty() && custom == current) {
            BasicText(t(R.string.dns_in_use), style = Type.Small.copy(color = K.Kelp), modifier = Modifier.padding(top = 8.dp, start = 4.dp))
        }
        var bad by remember { mutableStateOf(false) }
        if (bad) BasicText(t(R.string.dns_bad), style = Type.Small.copy(color = K.Error), modifier = Modifier.padding(top = 8.dp, start = 4.dp))
        Spacer(Modifier.height(10.dp))
        PrimaryButton(t(R.string.dns_use_custom)) {
            val v = custom.trim()
            // literal IPv4/IPv6 only: a typo must not break the next connection
            bad = !(v.matches(Regex("^\\d{1,3}(\\.\\d{1,3}){3}$")) && v.split(".").all { it.toInt() <= 255 } || (v.count { it == ':' } in 2..7 && v.all { it in "0123456789abcdefABCDEF:" }))
            if (!bad) onPick(v)
        }
        Spacer(Modifier.height(24.dp))
    }
}

private class AppEntry(val pkg: String, val label: String)

/** Lives for the process: reopening the screen is instant. */
private object AppCache {
    @Volatile var list: List<AppEntry>? = null
    val icons = java.util.concurrent.ConcurrentHashMap<String, androidx.compose.ui.graphics.ImageBitmap>()
}

/**
 * Apps worth listing: launchable, ask for INTERNET, and installed by the user or updated
 * from the store (built-in vendor apps like recorders and flashlights stay out).
 * One getInstalledPackages call instead of a query per app keeps this fast.
 */
private fun loadApps(ctx: android.content.Context): List<AppEntry> {
    val pm = ctx.packageManager
    val net = pm.getInstalledPackages(PackageManager.GET_PERMISSIONS)
        .filter { it.requestedPermissions?.contains(Manifest.permission.INTERNET) == true }
        .associateBy { it.packageName }
    return pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
        .asSequence()
        .filter { it.activityInfo.packageName != ctx.packageName }
        .distinctBy { it.activityInfo.packageName }
        .filter { ri ->
            val pi = net[ri.activityInfo.packageName] ?: return@filter false
            val f = pi.applicationInfo?.flags ?: 0
            f and android.content.pm.ApplicationInfo.FLAG_SYSTEM == 0 || f and android.content.pm.ApplicationInfo.FLAG_UPDATED_SYSTEM_APP != 0
        }
        .map { AppEntry(it.activityInfo.packageName, it.loadLabel(pm).toString()) }
        .sortedBy { it.label.lowercase() }
        .toList()
}

@Composable
private fun AppIcon(pkg: String) {
    val ctx = LocalContext.current
    val px = with(androidx.compose.ui.platform.LocalDensity.current) { 40.dp.roundToPx() }
    var icon by remember(pkg) { mutableStateOf(AppCache.icons[pkg]) }
    LaunchedEffect(pkg) {
        if (icon == null) {
            icon = withContext(Dispatchers.IO) {
                runCatching {
                    val d = ctx.packageManager.getApplicationIcon(pkg)
                    val b = android.graphics.Bitmap.createBitmap(px, px, android.graphics.Bitmap.Config.ARGB_8888)
                    d.setBounds(0, 0, px, px)
                    d.draw(android.graphics.Canvas(b))
                    b.asImageBitmap().also { AppCache.icons[pkg] = it }
                }.getOrNull()
            }
        }
    }
    // grey square only while the icon is loading
    Box(Modifier.size(40.dp).clip(RoundedCornerShape(10.dp)).background(if (icon == null) K.Line else androidx.compose.ui.graphics.Color.Transparent)) {
        icon?.let { androidx.compose.foundation.Image(it, contentDescription = null, modifier = Modifier.fillMaxSize()) }
    }
}

/** Orange ring spinner. */
@Composable
fun Spinner() {
    val rot = if (androidx.compose.ui.platform.LocalInspectionMode.current) 0f else androidx.compose.animation.core.rememberInfiniteTransition(label = "spin").animateFloat(
        0f, 360f,
        androidx.compose.animation.core.infiniteRepeatable(androidx.compose.animation.core.tween(900, easing = androidx.compose.animation.core.LinearEasing)),
        label = "rot",
    ).value
    androidx.compose.foundation.Canvas(Modifier.size(36.dp)) {
        val st = 3.5.dp.toPx()
        val inset = st / 2
        val sz = androidx.compose.ui.geometry.Size(size.width - st, size.height - st)
        drawArc(K.Line, 0f, 360f, false, topLeft = androidx.compose.ui.geometry.Offset(inset, inset), size = sz, style = androidx.compose.ui.graphics.drawscope.Stroke(st))
        drawArc(K.Kelp, rot, 90f, false, topLeft = androidx.compose.ui.geometry.Offset(inset, inset), size = sz,
            style = androidx.compose.ui.graphics.drawscope.Stroke(st, cap = androidx.compose.ui.graphics.StrokeCap.Round))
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
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp)) {
        Header(t(R.string.bypass_apps), onBack)
        BasicText(t(R.string.apps_hint), style = Type.Small, modifier = Modifier.padding(bottom = 10.dp))
        if (connected) {
            BasicText(t(R.string.apps_apply), style = Type.Small.copy(color = K.Kelp), modifier = Modifier.padding(bottom = 10.dp))
        }
        Field(query, { query = it }, t(R.string.search))
        Spacer(Modifier.height(10.dp))
        val list = apps
        LazyColumn(verticalArrangement = Arrangement.spacedBy(6.dp), contentPadding = PaddingValues(bottom = 16.dp)) {
            if (list == null) {
                item {
                    Column(Modifier.fillMaxWidth().padding(top = 56.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Spinner()
                        Spacer(Modifier.height(16.dp))
                        BasicText(t(R.string.loading_list), style = Type.Small)
                    }
                }
            } else {
                val visible = list
                    .filter { query.isBlank() || it.label.contains(query, true) || it.pkg.contains(query, true) }
                    .sortedBy { it.pkg !in pinned }
                if (visible.isEmpty()) item { BasicText(t(R.string.nothing_found), style = Type.Small, modifier = Modifier.padding(top = 12.dp, start = 4.dp)) }
                items(visible, key = { it.pkg }) { a ->
                    val on = a.pkg in selected
                    Row(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(K.Surface)
                            .clickable { onChange(if (on) selected - a.pkg else selected + a.pkg) }.padding(horizontal = 16.dp, vertical = 12.dp),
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
}

@Composable
fun LogScreen(onBack: () -> Unit, copy: (String) -> Unit) {
    var log by remember { mutableStateOf(Engine.logs()) }
    LaunchedEffect(Unit) {
        while (true) {
            log = Engine.logs()
            kotlinx.coroutines.delay(1000)
        }
    }
    val scroll = rememberScrollState()
    // New lines are at the bottom: start there and follow, unless the reader scrolled up.
    var follow by remember { mutableStateOf(true) }
    LaunchedEffect(scroll.isScrollInProgress) { if (!scroll.isScrollInProgress) follow = scroll.value >= scroll.maxValue - 40 }
    LaunchedEffect(log, scroll.maxValue) { if (follow) scroll.scrollTo(scroll.maxValue) }
    Column(Modifier.fillMaxSize().padding(horizontal = 24.dp)) {
        Header(t(R.string.log), onBack)
        Box(Modifier.weight(1f).fillMaxWidth().clip(Card).background(K.Surface).padding(14.dp)) {
            BasicText(log.ifEmpty { t(R.string.log_empty) }, style = Type.Mono, modifier = Modifier.verticalScroll(scroll))
        }
        Spacer(Modifier.height(10.dp))
        var copied by remember { mutableStateOf(false) }
        LaunchedEffect(copied) {
            if (copied) {
                kotlinx.coroutines.delay(1500)
                copied = false
            }
        }
        SecondaryButton(if (copied) t(R.string.copied) else t(R.string.copy_log)) {
            copy(log)
            copied = true
        }
        Spacer(Modifier.height(16.dp))
    }
}
