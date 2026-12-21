package app.kelp.client

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalInspectionMode
import androidx.compose.foundation.LocalIndication
import androidx.compose.ui.Modifier
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Before
import org.junit.Test

import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Draws every screen to app/build/shots/<name>.png on the PC (no phone, no emulator, no native
 * engine): `gradlew testDebugUnitTest --tests '*Screens*'`. Made for looking at the design.
 */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w393dp-h851dp-xxhdpi")
open class Screens {
    private val now get() = org.robolectric.shadows.ShadowSystem.currentTimeMillis()
    private val links = listOf(
        "vless://a@1.2.3.4:443?type=grpc&security=reality#BOURBON-GRPC",
        "hysteria2://a@1.2.3.4:443#BOURBON-UDP",
        "vless://a@1.2.3.4:443?type=tcp&security=reality#BOURBON-REALITY",
        "olcrtc://salutejazz?datachannel@room#" + "0".repeat(64) + "\$BOURBON-RTC",
    )
    private val free = Profile(
        "p1", "BOURBON VPN FREE", "https://cdn.example/sub/x", links, now - 4 * 60_000,
        SubInfo(used = 3_600_000_000, total = 10_737_418_240, expire = System.currentTimeMillis() / 1000 + 19 * 86_400,
            locked = listOf(Locked("BOURBON-XHTTP", "VLESS XHTTP")), buy = "https://t.me/bourbonvpnbot?start=app_x"),
    )
    private val other = Profile("p2", "Работа", "", listOf("trojan://a@5.6.7.8:443#Frankfurt", "ss://YWVzLTI1Ni1nY206YQ@5.6.7.8:8388#Helsinki"), System.currentTimeMillis() - 86_400_000)
    private val out = Profile("p3", "Old provider", "https://old.example/sub", listOf("vless://a@9.9.9.9:443#Tokyo"), System.currentTimeMillis() - 3 * 86_400_000,
        SubInfo(used = 50L shl 30, total = 50L shl 30, expire = System.currentTimeMillis() / 1000 + 5 * 86_400))
    private val all = listOf(free, other, out)
    private val server get() = free.servers[0]

    @Before
    fun fake() {
        Engine.linkName = { l -> android.net.Uri.decode(l.substringAfter('#', "server")) }
        Engine.stats = { longArrayOf(52_000_000, 1_830_000_000, 100, 48) }
        Engine.logs = { "15:02:11 server: proxy (vless 1.2.3.4:443 grpc reality)\n15:02:11 routing: private-direct, ru-direct\n15:02:11 server check ok\n15:02:12 tun inbound up (mtu 9000)\n15:07:40 network changed: new connections from here on\n15:09:02 WARN: tcp example.com:443 via proxy: connect timed out (the server does not answer in time)" }
        K.apply(theme, 0)
    }

    /** Theme of this run; subclasses draw the same screens in another look. */
    open val theme = "kelp"

    private fun shot(name: String, tab: Tab? = null, content: @Composable () -> Unit) {
        val prefix = when (this) {
            is ScreensSmall -> "small_"
            is ScreensRust -> "rust_ru_"
            is ScreensRu -> "ru_"
            is ScreensTall -> "tall_"
            else -> ""
        }
        captureRoboImage("build/shots/$prefix$name.png") {
            CompositionLocalProvider(LocalInspectionMode provides true, LocalIndication provides Press) {
                Column(Modifier.fillMaxSize().background(K.Deep)) {
                    Box(Modifier.weight(1f)) { content() }
                    if (tab != null) BottomBar(tab) {}
                }
            }
        }
    }

    private fun home(name: String, state: VpnState, profile: Profile? = free, claiming: Boolean = false, error: String? = null, live: Live? = null) =
        shot(name, Tab.Home) { Home(state, profile?.servers?.firstOrNull(), profile, claiming, true, {}, {}, {}, error, live) }

    @Test fun homeOff() = home("home_off", VpnState.Off)
    @Test fun homeConnecting() = home("home_connecting", VpnState.Connecting, live = Live(stage = 40))
    @Test fun homeOn() = home("home_on", VpnState.On(System.currentTimeMillis() - 3_723_000), live = Live(100, 52_000_000, 1_830_000_000, 1_150_000.0, 24_600_000.0))
    @Test fun homeWaiting() = home("home_waiting", VpnState.Waiting)
    @Test fun homeFailed() = home("home_failed", VpnState.Failed("server check failed [timeout]: probe timed out"))
    @Test fun homeFailedLong() = home("home_failed_long", VpnState.Failed("server check failed [closed]: tls: eof during handshake"))
    @Test fun homePlanOut() = home("home_plan_out", VpnState.Off, out)
    @Test fun homeEmpty() = home("home_empty", VpnState.Off, null)
    @Test fun homeClaiming() = home("home_claiming", VpnState.Off, null, claiming = true)
    @Test fun homeEager() = home("home_eager", VpnState.Connecting, null, claiming = true)
    @Test fun homeNoPlan() = home("home_no_plan", VpnState.Off, null, error = t(R.string.err_free, t(R.string.err_slow)))

    @Test fun profiles() = shot("profiles", Tab.Profiles) {
        Profiles(all, Pick("p1", 0, server.name), setOf("p3"), mapOf("p2" to t(R.string.err_slow)), {}, { all }, {}, false, null, {})
    }
    /** Only the free plan: the screen people see after the first start. */
    @Test fun profilesOne() = shot("profiles_one", Tab.Profiles) {
        Profiles(listOf(free), Pick("p1", 0, server.name), emptySet(), emptyMap(), {}, { listOf(free) }, {}, false, null, {})
    }
    @Test fun profilesEmpty() = shot("profiles_empty", Tab.Profiles) { Profiles(emptyList(), null, emptySet(), emptyMap(), {}, { emptyList() }, {}, false, null, {}) }
    @Test fun profilesEmptyError() = shot("profiles_empty_error", Tab.Profiles) {
        Profiles(emptyList(), null, emptySet(), emptyMap(), {}, { emptyList() }, {}, false, t(R.string.err_free, t(R.string.err_slow)), {})
    }
    @Test fun edit() = shot("edit") { ProfileEdit(free, "", null, false, { _, _ -> }, {}, {}) }
    @Test fun editNew() = shot("edit_new") { ProfileEdit(null, "", "Не нашёл серверов, которые Kelp умеет открывать.", false, { _, _ -> }, {}, {}) }
    @Test fun settings() = shot("settings", Tab.Settings) { SettingsScreen(Settings(), {}, {}, {}, {}, "0.8.0") }
    @Test fun settingsUpdate() = shot("settings_update", Tab.Settings) { SettingsScreen(Settings(), {}, {}, {}, {}, "0.8.0", "0.8.1") }
    @Test fun dns() = shot("dns") { DnsScreen("1.1.1.1", {}, {}) }
    @Test fun dnsCustom() = shot("dns_custom") { DnsScreen("76.76.2.0", {}, {}) }
    @Test fun apps() = shot("apps") { AppsScreen(emptySet(), {}, {}, true) }
    @Test fun look() = shot("look") { Look(Settings(), {}) }
    @Test fun lookRust() = shot("look_rust") { Look(Settings(theme = "rust", accent = 0xFF5AA9E6), {}) }
    @Test fun log() = shot("log") { LogScreen(false, {}, {}, {}) }

    @Test fun rustHomeOn() {
        K.apply("rust", 0)
        home("rust_home_on", VpnState.On(System.currentTimeMillis() - 65_000))
    }
}

/** The same screens on a small phone with large text. */
@Config(sdk = [34], qualifiers = "w360dp-h640dp-xhdpi", fontScale = 1.3f)
class ScreensSmall : Screens()

/** The Rust theme, in Russian (for the download page and the README). */
@Config(sdk = [34], qualifiers = "ru-w393dp-h851dp-xxhdpi")
class ScreensRust : Screens() {
    override val theme = "rust"
}

/** The green theme in Russian: the screenshots for the README and the download page. */
@Config(sdk = [34], qualifiers = "ru-w393dp-h851dp-xxhdpi")
class ScreensRu : Screens()

/** Long pages whole, without scrolling. */
@Config(sdk = [34], qualifiers = "ru-w393dp-h1400dp-xhdpi")
class ScreensTall : Screens()
