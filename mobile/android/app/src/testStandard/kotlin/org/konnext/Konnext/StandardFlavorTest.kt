package org.konnext.Konnext

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class StandardFlavorTest {
    @Test
    fun standardFlavorExcludesSensitiveTelephonyInstallAndAccessibilityCapabilities() {
        assertEquals("standard", BuildConfig.EDITION)
        assertEquals("org.konnext.Konnext", BuildConfig.APPLICATION_ID)
        assertFalse(BuildConfig.ALLOW_TELEPHONY)
        assertFalse(BuildConfig.IS_TV)

        val spec = FlavorCapabilities.current
        assertEquals("standard", spec.edition)
        assertFalse(spec.telephonySupported)
        assertFalse(spec.apkInstallSupported)
        assertFalse(spec.accessibilitySupported)
        assertFalse(spec.leanbackTv)
    }

    @Test
    fun standardAndMainManifestsContainZeroRestrictedPermissions() {
        val disallowed = listOf(
            "SEND_SMS",
            "READ_SMS",
            "RECEIVE_SMS",
            "READ_CALL_LOG",
            "REQUEST_INSTALL_PACKAGES",
            "BIND_ACCESSIBILITY_SERVICE",
        )
        val candidates = listOf(
            File("src/main/AndroidManifest.xml"),
            File("src/standard/AndroidManifest.xml"),
            File("app/src/main/AndroidManifest.xml"),
            File("app/src/standard/AndroidManifest.xml"),
        ).filter { it.exists() }

        assertTrue("expected manifest files to exist in test working dir", candidates.isNotEmpty())
        for (manifest in candidates) {
            val content = manifest.readText()
            for (perm in disallowed) {
                assertFalse(
                    "${manifest.path} must not declare $perm",
                    content.contains(perm),
                )
            }
        }
    }
}
