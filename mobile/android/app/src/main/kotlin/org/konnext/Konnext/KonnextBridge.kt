package org.konnext.Konnext

import java.util.concurrent.atomic.AtomicBoolean

object KonnextBridge {
    private val loaded = AtomicBoolean(false)

    fun ensureLoaded(): Boolean {
        if (loaded.get()) return true
        return try {
            System.loadLibrary("konnext_mobile_bridge")
            loaded.set(true)
            true
        } catch (_: UnsatisfiedLinkError) {
            false
        }
    }

    fun isNativeLoaded(): Boolean = loaded.get()

    @JvmStatic
    external fun nativeInitEngine(
        deviceId: String,
        deviceName: String,
        flavor: String,
    ): String

    @JvmStatic
    external fun nativeFlavorInfo(flavor: String): String

    @JvmStatic
    external fun nativeSetPhoneNetState(
        active: Boolean,
        cellularConnected: Boolean,
    ): String

    @JvmStatic
    external fun nativeEnqueuePhoneNetOutbound(packet: ByteArray): Boolean

    @JvmStatic
    external fun nativePollPhoneNetOutbound(): ByteArray?

    @JvmStatic
    external fun nativePushPhoneNetInbound(packet: ByteArray): Boolean

    @JvmStatic
    external fun nativePollPhoneNetInbound(): ByteArray?

    @JvmStatic
    external fun nativePushSmsSummary(
        flavor: String,
        threadId: String,
        contactName: String,
        address: String,
        snippet: String,
        timestampMs: Long,
        unreadCount: Int,
    ): String

    @JvmStatic
    external fun nativePushCallEvent(
        flavor: String,
        callId: String,
        state: String,
        number: String,
        displayName: String,
        bluetoothHfpActive: Boolean,
        autoPauseMedia: Boolean,
        timestampMs: Long,
    ): String

    @JvmStatic
    external fun nativeComputeFileBlake3(path: String): String

    @JvmStatic
    external fun nativeComputePhotoBackupDelta(
        manifestJson: String,
        existingHashesJson: String,
    ): String

    @JvmStatic
    external fun nativeMapUsbKey(
        scancode: Int,
        modifiers: Int,
        pressed: Boolean,
        isoLayout: String,
    ): String

    @JvmStatic
    external fun nativeBuildPairQr(
        deviceId: String,
        fingerprintHex: String,
        host: String,
        port: Int,
        sasCode: String,
        expiresUnixSecs: Long,
    ): String

    @JvmStatic
    external fun nativeVerifySasToken(
        sasCode: String,
        expectedSasCode: String,
    ): Boolean
}
