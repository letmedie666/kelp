package app.kelp.client

import android.content.Context
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.UUID

data class Server(val link: String, val name: String, val protocol: String)

/** A server the plan does not include: shown locked, a tap leads to the purchase. */
data class Locked(val name: String, val protocol: String)

/**
 * What the subscription server says about the plan. used/total/expire come from the common
 * subscription-userinfo header (zeros = it does not say); locked and buy only from BOURBON's free plan.
 */
data class SubInfo(val used: Long = 0, val total: Long = 0, val expire: Long = 0, val locked: List<Locked> = emptyList(), val buy: String = "") {
    val left: Long get() = (total - used).coerceAtLeast(0)
    /** The free plan renews on this date instead of ending. */
    val renews: Boolean get() = buy.isNotEmpty()
    val outOfTraffic: Boolean get() = total > 0 && used >= total
    val expired: Boolean get() = !renews && expire > 0 && expire * 1000 < System.currentTimeMillis()

    fun json(): JSONObject = JSONObject().put("used", used).put("total", total).put("expire", expire).put("buy", buy)
        .put("locked", JSONArray().apply { locked.forEach { put(JSONObject().put("n", it.name).put("p", it.protocol)) } })

    companion object {
        fun from(o: JSONObject?): SubInfo = if (o == null) SubInfo() else SubInfo(o.optLong("used"), o.optLong("total"), o.optLong("expire"), locked(o.optJSONArray("locked")), o.optString("buy"))

        private fun locked(a: JSONArray?): List<Locked> =
            a?.let { List(it.length()) { i -> it.getJSONObject(i).let { o -> Locked(o.optString("n"), o.optString("p")) } } }.orEmpty()

        fun parse(userinfo: String?, lockedHeader: String?, buyHeader: String?): SubInfo {
            val m = userinfo.orEmpty().split(";").associate { it.substringBefore("=").trim().lowercase() to (it.substringAfter("=", "").trim().toDoubleOrNull()?.toLong() ?: 0L) }
            val locked = runCatching { locked(JSONArray(String(Base64.decode(lockedHeader.orEmpty(), Base64.DEFAULT)))) }.getOrDefault(emptyList())
            // Only a Telegram link is ever opened from a subscription's answer.
            val buy = buyHeader.orEmpty().takeIf { !BuildConfig.PLAY && it.startsWith("https://t.me/") }.orEmpty()
            return SubInfo((m["upload"] ?: 0) + (m["download"] ?: 0), m["total"] ?: 0, m["expire"] ?: 0, locked, buy)
        }
    }
}

/** A downloaded subscription. */
data class Fetched(val links: List<String>, val title: String? = null, val info: SubInfo = SubInfo())

/** A subscription (url set) or a hand-made list of links (url empty). */
data class Profile(
    val id: String, val name: String, val url: String, val links: List<String>, val updated: Long,
    val info: SubInfo = SubInfo(),
) {
    val servers: List<Server> by lazy {
        links.mapNotNull { l ->
            OlcLink.parse(l)?.let { o ->
                return@mapNotNull Server(l, o.label.ifBlank { "olcRTC " + OlcLink.providerName(o.provider) }, t(R.string.olc_desc))
            }
            val n = Engine.linkName(l)
            if (n.startsWith("error")) null else Server(l, n, Store.protocolOf(l))
        }
    }

    fun json(): JSONObject = JSONObject().put("id", id).put("name", name).put("url", url)
        .put("links", JSONArray(links)).put("updated", updated)
        .put("info", info.json())

    companion object {
        fun from(o: JSONObject) = Profile(
            o.getString("id"), o.optString("name"), o.optString("url"),
            o.optJSONArray("links")?.let { a -> List(a.length()) { a.getString(it) } } ?: emptyList(),
            o.optLong("updated"),
            SubInfo.from(o.optJSONObject("info")),
        )
    }
}

data class Settings(
    val ruDirect: Boolean = true,
    val dns: String = "1.1.1.1",
    val ipv6: Boolean = true,
    val autoUpdate: Boolean = true,
    val bypassApps: Set<String> = emptySet(),
    val theme: String = "kelp",
    val accent: Long = 0L,
    val verbose: Boolean = false,
)

/** Selected server: profile id + server name (index as a fallback when names repeat or change). */
data class Pick(val profile: String, val index: Int, val name: String = "")

/** Finds the picked server in the (possibly refreshed) profile list. */
fun List<Profile>.resolve(pk: Pick?): Pair<Profile, Server>? {
    if (pk == null) return null
    val p = firstOrNull { it.id == pk.profile } ?: return null
    val byName = if (pk.name.isNotEmpty()) p.servers.firstOrNull { it.name == pk.name } else null
    val s = byName ?: p.servers.getOrNull(pk.index) ?: return null
    return p to s
}

class Store(private val ctx: Context) {
    val context: Context get() = ctx
    private val p = ctx.getSharedPreferences("kelp", Context.MODE_PRIVATE)

    fun profiles(): List<Profile> {
        migrate()
        return loadProfiles()
    }

    /** 0.1 builds kept one subscription in "sub" + "links". */
    private fun migrate() {
        if (p.contains("profiles") || !p.contains("links")) return
        val links = p.getString("links", "").orEmpty().lines().filter { it.isNotBlank() }
        val url = p.getString("sub", "").orEmpty().takeIf { it.startsWith("http") }.orEmpty()
        val list = if (links.isEmpty()) emptyList() else listOf(
            Profile(newId(), if (url.isNotEmpty()) android.net.Uri.parse(url).host.orEmpty() else t(R.string.my_links), url, links, System.currentTimeMillis())
        )
        saveProfiles(list)
        p.edit().remove("links").remove("sub").apply()
    }

    private fun loadProfiles(): List<Profile> = runCatching {
        val a = JSONArray(p.getString("profiles", "[]"))
        List(a.length()) { Profile.from(a.getJSONObject(it)) }
    }.getOrDefault(emptyList())

    fun saveProfiles(list: List<Profile>) = synchronized(LOCK) {
        p.edit().putString("profiles", JSONArray().apply { list.forEach { put(it.json()) } }.toString()).commit()
    }

    /** Read-modify-write under one lock, so UI edits and background updates never overwrite each other. */
    fun edit(f: (List<Profile>) -> List<Profile>): List<Profile> = synchronized(LOCK) {
        val next = f(profiles())
        saveProfiles(next)
        next
    }

    var pick: Pick?
        get() = p.getString("pick_profile", null)?.let { Pick(it, p.getInt("pick_index", 0), p.getString("pick_name", "").orEmpty()) }
        set(v) {
            p.edit().putString("pick_profile", v?.profile).putInt("pick_index", v?.index ?: 0).putString("pick_name", v?.name.orEmpty()).apply()
        }

    /**
     * Refreshes the subscriptions that are due (or just [only] those). A failed or empty download
     * keeps the old servers, so a flaky subscription server never wipes the list. Returns why each
     * failed one failed.
     */
    fun updateAll(olderThanMs: Long = UPDATE_EVERY_MS - 30_000, only: Set<String>? = null): Map<String, String> {
        val now = System.currentTimeMillis()
        val due = profiles().filter { it.url.isNotBlank() && (only == null || it.id in only) && now - it.updated >= olderThanMs }
        if (due.isEmpty()) return emptyMap()
        // Downloads outside the lock, all at once; applied per profile id, so edits made meanwhile survive.
        val pool = java.util.concurrent.Executors.newFixedThreadPool(due.size.coerceAtMost(4))
        val got = try {
            due.map { pr -> pr.id to pool.submit(java.util.concurrent.Callable { runCatching { fetch(pr.url) } }) }.associate { (id, f) -> id to f.get() }
        } finally {
            pool.shutdown()
        }
        var changed = false
        val flipped = mutableListOf<String>()
        edit { list ->
            list.map { pr ->
                val f = got[pr.id]?.getOrNull()?.takeIf { it.links.isNotEmpty() } ?: return@map pr
                // The plan changed (free <-> paid): the profile follows, unless the person named it themselves.
                val name = f.title?.takeIf { pr.name in PLAN_NAMES && it in PLAN_NAMES } ?: pr.name
                if (f.links != pr.links || f.info != pr.info || name != pr.name) changed = true
                if (f.info.renews != pr.info.renews) flipped += pr.id
                pr.copy(name = name, links = f.links, updated = now, info = f.info)
            }
        }
        if (changed || only != null) version.value++
        flipped.forEach { onPlanChange?.invoke(it) }
        return got.mapNotNull { (id, r) ->
            when {
                r.isFailure -> id to reason(r.exceptionOrNull())
                r.getOrNull()?.links.isNullOrEmpty() -> id to t(R.string.err_no_servers)
                else -> null
            }
        }.toMap()
    }

    /** The VPN is meant to be on: after the system killed the app, the service goes on by itself. */
    var wanted: Boolean
        get() = p.getBoolean("wanted", false)
        set(v) = p.edit().putBoolean("wanted", v).apply()

    /** When a new process took up the VPN of a killed one (see [KelpApp]). */
    var revived: Long
        get() = p.getLong("revived", 0L)
        set(v) = p.edit().putLong("revived", v).apply()

    var askedNotifications: Boolean
        get() = p.getBoolean("asked_notifications", false)
        set(v) = p.edit().putBoolean("asked_notifications", v).apply()

    /**
     * Looks once a day whether the site has a newer Kelp (it does not come from a store that would
     * say so). Asks for a small file, sends nothing but the app's version.
     */
    fun checkUpdate() {
        val now = System.currentTimeMillis()
        if (now - p.getLong("update_checked", 0L) < 20 * 3600_000L) return
        runCatching {
            val c = dial(SITE + "version.json")
            try {
                val o = JSONObject(c.inputStream.bufferedReader().readText()).getJSONObject("android")
                val apk = Updater.pick(o.optJSONObject("apk"))
                p.edit().putLong("update_checked", now).putLong("update_code", o.getLong("code")).putString("update_name", o.getString("name"))
                    .putString("update_url", apk?.first).putString("update_sha", apk?.second).apply()
            } finally {
                c.disconnect()
            }
        }
    }

    /** The version waiting on the site, if it is newer than this one. */
    fun update(): String? = p.getString("update_name", null)?.takeIf { p.getLong("update_code", 0L) > appVersion(ctx).second }

    /** The new version's APK for this phone: (url, sha256), when the site gave one. */
    fun updateApk(): Pair<String, String>? {
        val url = p.getString("update_url", null) ?: return null
        val sha = p.getString("update_sha", null) ?: return null
        return url to sha
    }

    /** The server to connect to: the picked one, or the first there is. */
    fun server(): Server? = profiles().let { l -> l.resolve(pick)?.second ?: l.firstNotNullOfOrNull { it.servers.firstOrNull() } }

    /** The free plan is fetched by itself once; after that only by the button. */
    var freeTaken: Boolean
        get() = p.getBoolean("free_taken", false)
        set(v) = p.edit().putBoolean("free_taken", v).apply()

    var settings: Settings
        get() = Settings(
            ruDirect = p.getBoolean("ru_direct", true),
            dns = p.getString("dns", "1.1.1.1").orEmpty(),
            ipv6 = p.getBoolean("ipv6", true),
            autoUpdate = p.getBoolean("auto_update", true),
            bypassApps = p.getStringSet("bypass_apps", emptySet()).orEmpty(),
            theme = p.getString("theme", "kelp").orEmpty(),
            accent = p.getLong("accent", 0L),
            verbose = p.getBoolean("verbose", false),
        )
        set(s) {
            p.edit().putBoolean("ru_direct", s.ruDirect).putString("dns", s.dns).putBoolean("ipv6", s.ipv6)
                .putBoolean("auto_update", s.autoUpdate).putStringSet("bypass_apps", s.bypassApps)
                .putString("theme", s.theme).putLong("accent", s.accent).putBoolean("verbose", s.verbose).apply()
        }

    /** The engine's configuration. [socks]: where olcRTC listens, for its links; [dns]: the network's own servers. */
    fun config(link: String, s: Settings, socks: Socks?, dns: List<String>): String {
        val presets = JSONArray().put("private-direct")
        if (s.ruDirect) presets.put("ru-direct")
        return JSONObject()
            .put("log_level", if (s.verbose) "debug" else "info")
            .put("inbounds", JSONArray().put(JSONObject().put("type", "tun").put("mtu", MTU)))
            .put("outbounds", JSONArray().put(
                if (socks != null) JSONObject().put("tag", "proxy").put("type", "socks").put("server", "127.0.0.1").put("port", socks.port).put("username", socks.user).put("password", socks.pass)
                else JSONObject().put("tag", "proxy").put("link", link)
            ))
            .put(
                "route", JSONObject()
                    .put("presets", presets)
                    .put("final", "proxy")
                    .put("rules_dir", File(ctx.filesDir, "rules").absolutePath)
            )
            .put("dns", JSONObject().put("remote", s.dns.ifBlank { "1.1.1.1" }).put("direct", "77.88.8.8").put("system", JSONArray(dns)))
            .toString()
    }

    /** The rule lists ship inside the APK: copied once per app version, each file swapped in whole. */
    fun copyRules() {
        synchronized(LOCK) {
            val dir = File(ctx.filesDir, "rules").apply { mkdirs() }
            val names = ctx.assets.list("rules").orEmpty()
            val ver = appVersion(ctx).second
            if (p.getLong("rules_version", -1L) == ver && names.all { File(dir, it).length() > 0 }) return
            names.forEach { n ->
                val tmp = File(dir, "$n.tmp")
                ctx.assets.open("rules/$n").use { i -> tmp.outputStream().use { o -> i.copyTo(o) } }
                if (!tmp.renameTo(File(dir, n))) tmp.delete()
            }
            p.edit().putLong("rules_version", ver).apply()
        }
    }

    companion object {
        const val UPDATE_EVERY_MS = 10 * 60_000L
        /** Larger than Ethernet's on purpose: the packets never leave the phone, and fewer of them save battery. */
        const val MTU = 9000
        private val PLAN_NAMES = setOf("BOURBON VPN", "BOURBON VPN FREE")
        private val LOCK = Any()
        /** A profile went from free to paid or back (its keys are different now); set by the running VPN. */
        @Volatile var onPlanChange: ((String) -> Unit)? = null
        /** Bumped when profiles change in the background (service updates). */
        val version = kotlinx.coroutines.flow.MutableStateFlow(0)

        private val SCHEMES = listOf("vless://", "trojan://", "ss://", "hysteria2://", "hy2://", "wireguard://", "wg://", "olcrtc://")

        fun newId(): String = UUID.randomUUID().toString()

        /** (versionName, versionCode) of this build. */
        fun appVersion(ctx: Context): Pair<String, Long> = runCatching {
            val pi = ctx.packageManager.getPackageInfo(ctx.packageName, 0)
            val code = if (android.os.Build.VERSION.SDK_INT >= 28) pi.longVersionCode else @Suppress("DEPRECATION") pi.versionCode.toLong()
            pi.versionName.orEmpty() to code
        }.getOrDefault("" to 0L)

        /** Subscription servers see "Kelp/<version>" (BOURBON gives olcRTC links only to "kelp/"). */
        private val userAgent by lazy { "Kelp/" + appVersion(KelpApp.ctx).first.ifEmpty { "0" } }

        fun protocolOf(l: String): String {
            val s = l.substringBefore("://")
            val q = l.substringAfter("?", "").substringBefore("#")
            val params = q.split("&").associate { it.substringBefore("=") to it.substringAfter("=", "") }
            return when (s) {
                "vless" -> listOfNotNull(
                    "VLESS",
                    params["type"]?.takeIf { it.isNotEmpty() && it != "tcp" && it != "raw" }
                        ?.let { if (it == "xhttp" || it == "splithttp") "XHTTP" else if (it == "grpc") "gRPC" else it.uppercase() },
                    if (params["security"] == "reality") "Reality" else if (params["security"] == "tls") "TLS" else null,
                ).joinToString(" ")
                "trojan" -> "Trojan"
                "ss" -> "Shadowsocks"
                "hysteria2", "hy2" -> "Hysteria 2"
                "wireguard", "wg" -> "WireGuard"
                else -> s
            }
        }

        /** A download error in the user's language. */
        fun reason(e: Throwable?): String = when (e) {
            is java.net.UnknownHostException, is java.net.ConnectException, is java.net.NoRouteToHostException -> t(R.string.err_no_net)
            is java.net.SocketTimeoutException -> t(R.string.err_slow)
            is javax.net.ssl.SSLException -> t(R.string.err_tls)
            is java.net.MalformedURLException -> t(R.string.err_bad_link)
            else -> e?.message ?: t(R.string.err_no_net)
        }

        /** Raw text or base64 subscription body -> supported links. */
        fun parse(text: String): List<String> {
            var t = text.trim()
            if (!t.contains("://")) {
                // Panels send standard or URL-safe base64, with or without padding.
                val flat = t.replace("\n", "").replace("\r", "")
                t = runCatching { String(Base64.decode(flat, Base64.DEFAULT)) }
                    .recoverCatching { String(Base64.decode(flat, Base64.URL_SAFE)) }
                    .getOrDefault(t)
            }
            return t.split(Regex("\\s+")).map { it.trim() }.filter { l -> SCHEMES.any { l.startsWith(it, ignoreCase = true) } }
        }

        /**
         * An open connection to a site. One can get stuck on the way while the next goes through
         * another path: so three short tries, not a single long one.
         */
        private fun dial(url: String, setup: HttpURLConnection.() -> Unit = {}): HttpURLConnection {
            var wait = 4_000
            while (true) {
                val c = URL(url).openConnection() as HttpURLConnection
                c.connectTimeout = wait
                c.readTimeout = 15_000
                c.setRequestProperty("User-Agent", userAgent)
                c.setup()
                try {
                    c.connect()
                    return c
                } catch (e: java.net.SocketTimeoutException) {
                    c.disconnect()
                    if (wait >= 10_000) throw e
                    wait += 3_000
                }
            }
        }

        /**
         * The free plan (10 GB a month) without Telegram or an account. The server gets only a hash
         * of this app's id of the phone: a reinstall finds the same plan and the same counter.
         */
        fun claimFree(ctx: Context): String {
            val id = android.provider.Settings.Secure.getString(ctx.contentResolver, android.provider.Settings.Secure.ANDROID_ID).orEmpty().ifEmpty {
                val p = ctx.getSharedPreferences("kelp", Context.MODE_PRIVATE)
                p.getString("install_id", null) ?: newId().also { p.edit().putString("install_id", it).apply() }
            }
            val hash = java.security.MessageDigest.getInstance("SHA-256").digest("kelp:$id".toByteArray()).joinToString("") { "%02x".format(it) }
            val c = dial("https://cdn.osmiumvps.com/kelp/free") {
                requestMethod = "POST"
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
            }
            try {
                c.outputStream.use { it.write(JSONObject().put("device", hash).toString().toByteArray()) }
                if (c.responseCode == 429) error(t(R.string.free_busy))
                if (c.responseCode !in 200..299) error(t(R.string.err_sub_status, c.responseCode))
                return JSONObject(c.inputStream.bufferedReader().readText()).getString("sub")
            } finally {
                c.disconnect()
            }
        }

        fun fetch(url: String): Fetched {
            val c = dial(url)
            try {
                if (c.responseCode !in 200..299) error(t(R.string.err_sub_status, c.responseCode))
                val title = c.getHeaderField("profile-title")?.let { h ->
                    if (h.startsWith("base64:")) runCatching { String(Base64.decode(h.substring(7), Base64.DEFAULT)) }.getOrNull() else h
                }
                return Fetched(parse(c.inputStream.bufferedReader().readText()), title, SubInfo.parse(c.getHeaderField("subscription-userinfo"), c.getHeaderField("kelp-locked"), c.getHeaderField("kelp-buy")))
            } finally {
                c.disconnect()
            }
        }
    }
}
