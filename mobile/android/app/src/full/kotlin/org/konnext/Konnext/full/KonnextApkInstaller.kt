package org.konnext.Konnext.full

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import org.konnext.Konnext.FlavorCapabilities
import org.konnext.Konnext.KonnextBridge
import java.io.File
import java.io.FileInputStream

class KonnextInstallResultReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context?, intent: Intent?) = Unit
}

object KonnextApkInstaller {
    fun validateApkFile(apkFile: File): Boolean {
        val canonical = apkFile.canonicalFile
        return canonical.isFile &&
            canonical.length() > 0L &&
            canonical.extension.equals("apk", ignoreCase = true)
    }

    fun stageAndInstall(
        context: Context,
        apkFile: File,
        expectedBlake3Hex: String,
    ): Boolean {
        if (!FlavorCapabilities.current.apkInstallSupported) return false
        if (!validateApkFile(apkFile)) return false
        if (!KonnextBridge.ensureLoaded()) return false

        val actualHash = KonnextBridge.nativeComputeFileBlake3(apkFile.canonicalPath)
        if (!actualHash.equals(expectedBlake3Hex.trim(), ignoreCase = true)) {
            return false
        }

        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(
            PackageInstaller.SessionParams.MODE_FULL_INSTALL,
        )
        val sessionId = installer.createSession(params)
        installer.openSession(sessionId).use { session ->
            session.openWrite("konnext_push.apk", 0, apkFile.length()).use { out ->
                FileInputStream(apkFile).use { input ->
                    input.copyTo(out)
                }
                session.fsync(out)
            }
            val callbackIntent = Intent(context, KonnextInstallResultReceiver::class.java)
            val mutabilityFlag = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                PendingIntent.FLAG_MUTABLE
            } else {
                0
            }
            val pending = PendingIntent.getBroadcast(
                context,
                sessionId,
                callbackIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or mutabilityFlag,
            )
            session.commit(pending.intentSender)
        }
        return true
    }
}
