package org.konnext.Konnext

import android.app.Notification
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import java.util.concurrent.ConcurrentHashMap

data class ReplyableNotificationHandle(
    val key: String,
    val packageName: String,
    val title: String,
    val body: String,
    val remoteInput: RemoteInput,
    val actionIntent: PendingIntent,
)

class KonnextNotificationListener : NotificationListenerService() {
    companion object {
        val supportedMessagingPackages: Set<String> = setOf(
            "com.whatsapp",
            "com.instagram.android",
            "org.telegram.messenger",
            "org.thoughtcrime.securesms",
        )

        private val replyHandles = ConcurrentHashMap<String, ReplyableNotificationHandle>()

        fun extractOtpCode(text: String): String? =
            Regex("\\b(\\d{6})\\b").find(text)?.groupValues?.getOrNull(1)

        fun dispatchInlineReply(
            context: Context,
            notificationKey: String,
            replyText: String,
        ): Boolean {
            if (replyText.isBlank() || replyText.contains('\u0000')) return false
            val handle = replyHandles[notificationKey] ?: return false
            val fillIn = Intent()
            val bundle = Bundle()
            bundle.putCharSequence(handle.remoteInput.resultKey, replyText)
            RemoteInput.addResultsToIntent(arrayOf(handle.remoteInput), fillIn, bundle)
            return try {
                handle.actionIntent.send(context, 0, fillIn)
                true
            } catch (_: PendingIntent.CanceledException) {
                false
            }
        }
    }

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        val posted = sbn ?: return
        val notif = posted.notification ?: return
        val extras = notif.extras ?: Bundle.EMPTY
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val body = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString().orEmpty()

        val replyAction = notif.actions?.firstOrNull { action ->
            action.remoteInputs?.isNotEmpty() == true && action.actionIntent != null
        }
        val remoteInput = replyAction?.remoteInputs?.firstOrNull()
        val actionIntent = replyAction?.actionIntent

        if (remoteInput != null && actionIntent != null && posted.packageName in supportedMessagingPackages) {
            replyHandles[posted.key] = ReplyableNotificationHandle(
                key = posted.key,
                packageName = posted.packageName,
                title = title,
                body = body,
                remoteInput = remoteInput,
                actionIntent = actionIntent,
            )
        }
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        sbn?.key?.let { replyHandles.remove(it) }
    }
}
