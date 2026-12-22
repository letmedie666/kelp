package app.kelp.client

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class UpdaterTest {
    private val sha = "a".repeat(64)

    @Test fun picksThisPhonesApk() {
        val abi = android.os.Build.SUPPORTED_ABIS[0]
        val apk = JSONObject().put(abi, JSONObject().put("url", SITE + "kelp.apk").put("sha256", sha))
        assertEquals(SITE + "kelp.apk" to sha, Updater.pick(apk))
    }

    @Test fun refusesOtherSitesAndMissingHashes() {
        val abi = android.os.Build.SUPPORTED_ABIS[0]
        assertNull(Updater.pick(JSONObject().put(abi, JSONObject().put("url", "https://evil.example/kelp.apk").put("sha256", sha))))
        assertNull(Updater.pick(JSONObject().put(abi, JSONObject().put("url", SITE + "kelp.apk"))))
        assertNull(Updater.pick(null))
    }
}
