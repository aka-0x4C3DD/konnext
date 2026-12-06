package org.konnext.Konnext

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.lang.reflect.Modifier
import java.nio.file.Files

class BridgeContractTest {
    @Test
    fun jniBridgeExposesExpectedNativeStaticSignatures() {
        val expectedMethods = mapOf(
            "nativeInitEngine" to arrayOf(String::class.java, String::class.java, String::class.java),
            "nativeFlavorInfo" to arrayOf(String::class.java),
            "nativeSetPhoneNetState" to arrayOf(Boolean::class.javaPrimitiveType!!, Boolean::class.javaPrimitiveType!!),
            "nativeEnqueuePhoneNetOutbound" to arrayOf(ByteArray::class.java),
            "nativePollPhoneNetOutbound" to emptyArray(),
            "nativePushPhoneNetInbound" to arrayOf(ByteArray::class.java),
            "nativePollPhoneNetInbound" to emptyArray(),
            "nativePushSmsSummary" to arrayOf(
                String::class.java,
                String::class.java,
                String::class.java,
                String::class.java,
                String::class.java,
                Long::class.javaPrimitiveType!!,
                Int::class.javaPrimitiveType!!,
            ),
            "nativePushCallEvent" to arrayOf(
                String::class.java,
                String::class.java,
                String::class.java,
                String::class.java,
                String::class.java,
                Boolean::class.javaPrimitiveType!!,
                Boolean::class.javaPrimitiveType!!,
                Long::class.javaPrimitiveType!!,
            ),
            "nativeComputeFileBlake3" to arrayOf(String::class.java),
            "nativeComputePhotoBackupDelta" to arrayOf(String::class.java, String::class.java),
            "nativeMapUsbKey" to arrayOf(
                Int::class.javaPrimitiveType!!,
                Int::class.javaPrimitiveType!!,
                Boolean::class.javaPrimitiveType!!,
                String::class.java,
            ),
            "nativeBuildPairQr" to arrayOf(
                String::class.java,
                String::class.java,
                String::class.java,
                Int::class.javaPrimitiveType!!,
                String::class.java,
                Long::class.javaPrimitiveType!!,
            ),
            "nativeVerifySasToken" to arrayOf(String::class.java, String::class.java),
        )

        val bridgeClass = KonnextBridge::class.java
        for ((name, params) in expectedMethods) {
            val method = bridgeClass.getDeclaredMethod(name, *params)
            assertTrue("$name must be static", Modifier.isStatic(method.modifiers))
            assertTrue("$name must be native", Modifier.isNative(method.modifiers))
        }
    }

    @Test
    fun safPathValidatorNotificationOtpAndGamepadDescriptorAreValid() {
        assertEquals(listOf("DCIM", "Camera", "img.jpg"), KonnextSafDocumentBridge.validateRelativePath("DCIM/Camera/img.jpg"))
        assertNull(KonnextSafDocumentBridge.validateRelativePath("../escape.txt"))
        assertNull(KonnextSafDocumentBridge.validateRelativePath("/etc/passwd"))
        assertNull(KonnextSafDocumentBridge.validateRelativePath("bad\u0000name"))

        val safRoot = Files.createTempDirectory("konnext-saf-root-").toFile()
        val sibling = File(safRoot.parentFile, "${safRoot.name}_x").apply { mkdirs() }
        try {
            val resolved = KonnextSafDocumentBridge.resolveSafeTarget(safRoot, "Inbox/photo.jpg")
            assertNotNull(resolved)
            assertEquals("photo.jpg.konnext.part", resolved!!.second.name)

            val linkDir = File(safRoot, "link_out")
            Files.createSymbolicLink(linkDir.toPath(), sibling.toPath())
            assertNull(KonnextSafDocumentBridge.resolveSafeTarget(safRoot, "link_out/escape.bin"))
        } finally {
            safRoot.deleteRecursively()
            sibling.deleteRecursively()
        }

        assertEquals("482910", KonnextNotificationListener.extractOtpCode("Security code 482910 expires soon"))
        assertNull(KonnextNotificationListener.extractOtpCode("No otp present here"))

        val report = KonnextBtHidGamepad.encodeReport(0x0105, 12, -12, 0, 64)
        assertEquals(6, report.size)
        assertEquals(0x05.toByte(), report[0])
        assertEquals(0x01.toByte(), report[1])
        assertTrue(KonnextBtHidGamepad.GAMEPAD_DESCRIPTOR.isNotEmpty())

        assertEquals(21, KonnextUsbKeyboardHelper.androidKeyCodeToEvdev(KeyEvent.KEYCODE_Y))
        assertTrue("DE" in KonnextUsbKeyboardHelper.supportedIsoLayouts)
        assertFalse(KonnextUsbKeyboardHelper.supportedIsoLayouts.isEmpty())
    }

    @Test
    fun issueReporterExposesNativeMethodsAndEnforcesUrlAndConsentContracts() {
        val reporterMethods = mapOf(
            "nativeValidateIssueUrl" to arrayOf(String::class.java),
            "nativeRedactDiagnostics" to arrayOf(String::class.java),
            "nativeBuildIssueUrl" to arrayOf(
                String::class.java,
                String::class.java,
                String::class.java,
                String::class.java,
                String::class.java,
            ),
        )
        val reporterClass = KonnextIssueReporter::class.java
        for ((name, params) in reporterMethods) {
            val method = reporterClass.getDeclaredMethod(name, *params)
            assertTrue("$name must be static", Modifier.isStatic(method.modifiers))
            assertTrue("$name must be native", Modifier.isNative(method.modifiers))
        }

        val validUrl = "${KonnextIssueReporter.ISSUE_NEW_PREFIX}?template=bug_report.yml&labels=bug&title=Pairing%20timeout"
        assertEquals(validUrl, KonnextIssueReporter.validateIssueUrlFallback(validUrl))
        assertNull(KonnextIssueReporter.validateIssueUrlFallback("https://evil.example/aka-0x4C3DD/konnext/issues/new"))
        assertNull(KonnextIssueReporter.validateIssueUrlFallback("${KonnextIssueReporter.ISSUE_NEW_PREFIX}.evil"))
        assertNull(KonnextIssueReporter.validateIssueUrlFallback("${KonnextIssueReporter.ISSUE_NEW_PREFIX}?title=%ZZ"))
        assertNull(KonnextIssueReporter.validateIssueUrlFallback("${KonnextIssueReporter.ISSUE_NEW_PREFIX}?title=bad space"))

        val unconsentedUrl = KonnextIssueReporter.buildValidatedIssueUrl(
            kind = "bug",
            title = "Touchpad glitch",
            diagnostics = "SHOULD_NOT_APPEAR_WITHOUT_CONSENT token=secret1",
            includeLogsWithConsent = false,
        )
        assertNotNull(unconsentedUrl)
        assertTrue(unconsentedUrl!!.contains("&summary=Touchpad%20glitch&"))
        assertFalse(unconsentedUrl.contains("SHOULD_NOT_APPEAR_WITHOUT_CONSENT"))

        val consentedUrl = KonnextIssueReporter.buildValidatedIssueUrl(
            kind = "bug",
            title = "Touchpad glitch",
            diagnostics = "token=secret1 /home/alice/cfg AA:BB:CC:DD:EE:FF a@b.org",
            includeLogsWithConsent = true,
        )
        assertNotNull(consentedUrl)
        assertTrue(consentedUrl!!.contains("&summary=Touchpad%20glitch&"))
        assertFalse(consentedUrl.contains("secret1"))
        assertFalse(consentedUrl.contains("/home/alice"))
        assertFalse(consentedUrl.contains("AA:BB:CC:DD:EE:FF"))
        assertFalse(consentedUrl.contains("a@b.org"))

        val jsonRedacted = KonnextIssueReporter.redactDiagnosticsFallback("{\"auth_token\": \"secret_json\", \"ok\": 1}")
        assertFalse(jsonRedacted.contains("secret_json"))
        assertTrue(jsonRedacted.contains("\"ok\": 1"))
    }
}
