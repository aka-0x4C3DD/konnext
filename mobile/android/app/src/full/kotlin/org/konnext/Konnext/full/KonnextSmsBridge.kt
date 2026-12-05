package org.konnext.Konnext.full

import android.content.Context
import android.os.Build
import android.telephony.SmsManager
import org.konnext.Konnext.FlavorCapabilities
import org.konnext.Konnext.KonnextBridge

object KonnextSmsBridge {
    fun validateSmsTarget(recipient: String, body: String): Boolean {
        if (recipient.isBlank() || recipient.length > 64 || recipient.any { it.isISOControl() }) {
            return false
        }
        return body.isNotBlank() && body.length <= 4096 && !body.contains('\u0000')
    }

    fun sendSms(context: Context, recipient: String, body: String): Boolean {
        if (!FlavorCapabilities.current.telephonySupported) return false
        if (!validateSmsTarget(recipient, body)) return false
        val smsManager = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            context.getSystemService(SmsManager::class.java)
        } else {
            @Suppress("DEPRECATION")
            SmsManager.getDefault()
        } ?: return false
        smsManager.sendTextMessage(recipient, null, body, null, null)
        return true
    }

    fun forwardSummaryToNative(
        threadId: String,
        contactName: String,
        address: String,
        snippet: String,
        timestampMs: Long,
        unreadCount: Int,
    ): String? {
        if (!KonnextBridge.ensureLoaded()) return null
        return KonnextBridge.nativePushSmsSummary(
            flavor = FlavorCapabilities.current.edition,
            threadId = threadId,
            contactName = contactName,
            address = address,
            snippet = snippet,
            timestampMs = timestampMs,
            unreadCount = unreadCount,
        )
    }
}
