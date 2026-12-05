package org.konnext.Konnext

import android.telecom.Call
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.konnext.Konnext.full.KonnextApkInstaller
import org.konnext.Konnext.full.KonnextInCallService
import org.konnext.Konnext.full.KonnextSmsBridge
import java.io.File

class FullFlavorTest {
    @Test
    fun fullFlavorEnablesTelephonyApkInstallAndAccessibility() {
        assertEquals("full", BuildConfig.EDITION)
        assertEquals("org.konnext.Konnext.full", BuildConfig.APPLICATION_ID)
        assertTrue(BuildConfig.ALLOW_TELEPHONY)
        assertFalse(BuildConfig.IS_TV)

        val spec = FlavorCapabilities.current
        assertTrue(spec.telephonySupported)
        assertTrue(spec.apkInstallSupported)
        assertTrue(spec.accessibilitySupported)
        assertFalse(spec.leanbackTv)

        assertTrue(KonnextSmsBridge.validateSmsTarget("+15550199", "Hello from Konnext"))
        assertFalse(KonnextSmsBridge.validateSmsTarget("", "Hello"))
        assertFalse(KonnextSmsBridge.validateSmsTarget("+1555", "bad\u0000body"))

        assertEquals("Ringing", KonnextInCallService.mapCallState(Call.STATE_RINGING))
        assertEquals("Active", KonnextInCallService.mapCallState(Call.STATE_ACTIVE))
        assertEquals("Ended", KonnextInCallService.mapCallState(Call.STATE_DISCONNECTED))

        val tmpApk = File.createTempFile("konnext-test-", ".apk").apply {
            writeBytes(byteArrayOf(0x50, 0x4B, 0x03, 0x04))
            deleteOnExit()
        }
        assertTrue(KonnextApkInstaller.validateApkFile(tmpApk))
    }
}
