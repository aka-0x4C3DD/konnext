package org.konnext.Konnext

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.os.ParcelFileDescriptor
import androidx.core.app.NotificationCompat
import java.io.FileInputStream
import java.io.FileOutputStream
import java.util.concurrent.atomic.AtomicBoolean

class KonnextPhoneNetVpnService : VpnService() {
    companion object {
        const val ACTION_START_PHONENET = "org.konnext.Konnext.action.START_PHONENET"
        const val ACTION_STOP_PHONENET = "org.konnext.Konnext.action.STOP_PHONENET"
        private const val CHANNEL_ID = "konnext_phonenet_channel"
        private const val NOTIFICATION_ID = 3102
        private const val MTU = 1500
    }

    private val running = AtomicBoolean(false)
    private var tunFd: ParcelFileDescriptor? = null
    private var pumpThread: Thread? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP_PHONENET -> {
                stopTunnel()
                stopSelf()
                return START_NOT_STICKY
            }
            else -> startTunnel()
        }
        return START_STICKY
    }

    private fun startTunnel() {
        if (running.getAndSet(true)) return
        ensureNotificationChannel()
        startForeground(NOTIFICATION_ID, buildNotification())

        val builder = Builder()
            .setSession("Konnext PhoneNet")
            .setMtu(MTU)
            .addAddress("10.8.0.2", 24)
            .addRoute("0.0.0.0", 0)
            .addDisallowedApplication(packageName)

        tunFd = builder.establish()
        val activeFd = tunFd ?: run {
            running.set(false)
            stopSelf()
            return
        }

        if (KonnextBridge.ensureLoaded()) {
            KonnextBridge.nativeSetPhoneNetState(active = true, cellularConnected = true)
        }

        pumpThread = Thread({
            pumpTunLoop(activeFd)
        }, "konnext-phonenet-tun").apply { start() }
    }

    private fun pumpTunLoop(pfd: ParcelFileDescriptor) {
        val input = FileInputStream(pfd.fileDescriptor)
        val output = FileOutputStream(pfd.fileDescriptor)
        val buf = ByteArray(MTU)
        while (running.get()) {
            try {
                if (input.available() > 0) {
                    val n = input.read(buf)
                    if (n > 0 && KonnextBridge.isNativeLoaded()) {
                        KonnextBridge.nativeEnqueuePhoneNetOutbound(buf.copyOf(n))
                    }
                }
                val inbound = if (KonnextBridge.isNativeLoaded()) {
                    KonnextBridge.nativePollPhoneNetInbound()
                } else {
                    null
                }
                if (inbound != null && inbound.isNotEmpty()) {
                    output.write(inbound)
                } else {
                    Thread.sleep(5)
                }
            } catch (_: Exception) {
                if (!running.get()) break
            }
        }
    }

    private fun stopTunnel() {
        running.set(false)
        if (KonnextBridge.isNativeLoaded()) {
            KonnextBridge.nativeSetPhoneNetState(active = false, cellularConnected = false)
        }
        pumpThread?.interrupt()
        pumpThread = null
        try {
            tunFd?.close()
        } catch (_: Exception) {
        }
        tunFd = null
        stopForeground(STOP_FOREGROUND_REMOVE)
    }

    override fun onDestroy() {
        stopTunnel()
        super.onDestroy()
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Konnext PhoneNet",
                NotificationManager.IMPORTANCE_LOW,
            )
            nm.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(): Notification =
        NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Konnext PhoneNet")
            .setContentText("Sharing encrypted phone internet tunnel")
            .setSmallIcon(R.drawable.ic_tile)
            .setOngoing(true)
            .build()
}
