package app.kelp.client

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/**
 * The new version in one tap: the APK for this phone's CPU comes from our site, its SHA-256 must be the
 * one version.json names, and then Android's own "Install" window opens. Android itself refuses an APK
 * signed with another key, so only our builds can ever replace Kelp.
 */
object Updater {
    /** The APK for this phone from version.json's "android.apk": (url, sha256), or null. */
    fun pick(apk: org.json.JSONObject?): Pair<String, String>? {
        apk ?: return null
        for (abi in Build.SUPPORTED_ABIS) {
            val o = apk.optJSONObject(abi) ?: continue
            val url = o.optString("url")
            val sha = o.optString("sha256").lowercase()
            // only from our own site, and only with a hash to check
            if (url.startsWith(SITE) && sha.matches(Regex("[0-9a-f]{64}"))) return url to sha
        }
        return null
    }

    private fun file(ctx: Context) = File(ctx.cacheDir, "update").apply { mkdirs() }.let { File(it, "kelp.apk") }

    /** Downloads and checks; [progress] gets 0..100. Blocking. Throws with a short reason. */
    fun download(ctx: Context, url: String, sha: String, progress: (Int) -> Unit): File {
        val out = file(ctx)
        out.delete()
        val c = URL(url).openConnection() as HttpURLConnection
        c.connectTimeout = 10_000
        c.readTimeout = 20_000
        c.setRequestProperty("User-Agent", "Kelp/" + Store.appVersion(ctx).first)
        try {
            if (c.responseCode != 200) error("HTTP ${c.responseCode}")
            val total = c.contentLengthLong
            val md = MessageDigest.getInstance("SHA-256")
            var done = 0L
            var shown = -1
            c.inputStream.use { inp ->
                out.outputStream().use { o ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val n = inp.read(buf)
                        if (n < 0) break
                        o.write(buf, 0, n)
                        md.update(buf, 0, n)
                        done += n
                        if (total > 0) {
                            val p = (done * 100 / total).toInt()
                            if (p != shown) { shown = p; progress(p) }
                        }
                    }
                }
            }
            val got = md.digest().joinToString("") { "%02x".format(it) }
            if (got != sha) {
                out.delete()
                error("checksum")
            }
            return out
        } finally {
            c.disconnect()
        }
    }

    /** Whether Android lets Kelp open the install window; if not, [askPermission] first. */
    fun allowed(ctx: Context) = ctx.packageManager.canRequestPackageInstalls()

    fun askPermission(ctx: Context) {
        ctx.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + ctx.packageName)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    fun install(ctx: Context, apk: File) {
        val uri = FileProvider.getUriForFile(ctx, ctx.packageName + ".files", apk)
        ctx.startActivity(
            Intent(Intent.ACTION_VIEW).setDataAndType(uri, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }
}
