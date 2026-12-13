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
            val buy = buyHeader.orEmpty().takeIf { it.startsWith("https://t.me/") }.orEmpty()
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
     * Refreshes every subscription profile. A failed or empty download keeps the old servers,
     * so a flaky subscription server never wipes the list. Returns true if anything changed.
     */
    fun updateAll(olderThanMs: Long = UPDATE_EVERY_MS - 30_000): Boolean {
        val now = System.currentTimeMillis()
        // Download outside the lock; apply per profile id so concurrent edits survive.
        val fresh = profiles().filter { it.url.isNotBlank() && now - it.updated >= olderThanMs }
            .associate { pr -> pr.id to runCatching { fetch(pr.url) }.getOrNull() }
        if (fresh.isEmpty()) return false
        var changed = false
        val flipped = mutableListOf<String>()
        edit { list ->
            list.map { pr ->
                val got = fresh[pr.id]
                val links = got?.links
                // The plan changed (free <-> paid): the profile follows, unless the person named it themselves.
                val name = got?.title?.takeIf { pr.name in PLAN_NAMES && it in PLAN_NAMES } ?: pr.name
                when {
                    !fresh.containsKey(pr.id) -> pr
                    links.isNullOrEmpty() -> pr // failed or empty download: keep the old servers
                    links == pr.links && got.info == pr.info && name == pr.name -> pr.copy(updated = now)
                    else -> {
                        changed = true
                        if (got.info.renews != pr.info.renews) flipped += pr.id
                        pr.copy(name = name, links = links, updated = now, info = got.info)
                    }
                }
            }
        }
        if (changed) version.value++
        flipped.forEach { onPlanChange?.invoke(it) }
        return changed
    }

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

    fun config(link: String, s: Settings): String {
        val presets = JSONArray().put("private-direct")
        if (s.ruDirect) presets.put("ru-direct")
        return JSONObject()
            .put("log_level", if (s.verbose) "debug" else "info")
            .put("inbounds", JSONArray().put(JSONObject().put("type", "tun").put("mtu", 1500)))
            .put("outbounds", JSONArray().put(
                if (link.startsWith("olcrtc://")) olcSocks().let { (port, user, pass) -> JSONObject().put("tag", "proxy").put("type", "socks").put("server", "127.0.0.1").put("port", port).put("username", user).put("password", pass) }
                else JSONObject().put("tag", "proxy").put("link", link)
            ))
            .put(
                "route", JSONObject()
                    .put("presets", presets)
                    .put("final", "proxy")
                    .put("rules_dir", File(ctx.filesDir, "rules").absolutePath)
            )
            .put("dns", JSONObject().put("remote", s.dns.ifBlank { "1.1.1.1" }).put("direct", "77.88.8.8"))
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
        /**
         * olcRTC's local SOCKS port, fresh for every connect: a random port with a random
         * login, so other apps on the phone cannot use it to find or reach the VPN exit.
         */
        fun olcSocks(): Triple<Int, String, String> {
            val rnd = java.security.SecureRandom()
            fun token() = ByteArray(12).also { rnd.nextBytes(it) }.joinToString("") { "%02x".format(it) }
            return Triple(20000 + rnd.nextInt(40000), token(), token())
        }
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
         * The free plan (10 GB a month) without Telegram or an account. The server gets only a hash
         * of this app's id of the phone: a reinstall finds the same plan and the same counter.
         */
        fun claimFree(ctx: Context): String {
            val id = android.provider.Settings.Secure.getString(ctx.contentResolver, android.provider.Settings.Secure.ANDROID_ID).orEmpty().ifEmpty {
                val p = ctx.getSharedPreferences("kelp", Context.MODE_PRIVATE)
                p.getString("install_id", null) ?: newId().also { p.edit().putString("install_id", it).apply() }
            }
            val hash = java.security.MessageDigest.getInstance("SHA-256").digest("kelp:$id".toByteArray()).joinToString("") { "%02x".format(it) }
            val c = URL("https://cdn.osmiumvps.com/kelp/free").openConnection() as HttpURLConnection
            c.connectTimeout = 10_000
            c.readTimeout = 20_000
            c.requestMethod = "POST"
            c.doOutput = true
            c.setRequestProperty("Content-Type", "application/json")
            c.setRequestProperty("User-Agent", userAgent)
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
            val c = URL(url).openConnection() as HttpURLConnection
            c.connectTimeout = 10_000
            c.readTimeout = 15_000
            c.setRequestProperty("User-Agent", userAgent)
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
