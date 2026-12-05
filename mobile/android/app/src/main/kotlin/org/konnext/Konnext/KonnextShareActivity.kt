package org.konnext.Konnext

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.appcompat.app.AppCompatActivity
import java.util.concurrent.CopyOnWriteArrayList

class KonnextShareActivity : AppCompatActivity() {
    companion object {
        private val stagedShares = CopyOnWriteArrayList<String>()

        fun drainStagedShares(): List<String> {
            val copy = stagedShares.toList()
            stagedShares.clear()
            return copy
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleShareIntent(intent)
        finish()
    }

    private fun handleShareIntent(incoming: Intent?) {
        incoming ?: return
        when (incoming.action) {
            Intent.ACTION_SEND -> {
                val uri = getParcelableUri(incoming, Intent.EXTRA_STREAM)
                val text = incoming.getStringExtra(Intent.EXTRA_TEXT)
                uri?.let { stageUri(it) }
                if (!text.isNullOrBlank()) {
                    stagedShares.add("text:$text")
                }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val uris = getParcelableUriList(incoming, Intent.EXTRA_STREAM)
                uris.forEach { stageUri(it) }
            }
        }
    }

    private fun stageUri(uri: Uri) {
        val name = uri.lastPathSegment?.substringAfterLast('/') ?: "shared_item.bin"
        val staged = KonnextSafDocumentBridge.stageUriToCache(this, uri, name) ?: return
        val digest = if (KonnextBridge.ensureLoaded()) {
            KonnextBridge.nativeComputeFileBlake3(staged.absolutePath)
        } else {
            ""
        }
        stagedShares.add("file:${staged.absolutePath}:$digest")
    }

    private fun getParcelableUri(intent: Intent, key: String): Uri? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(key, Uri::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(key)
        }

    private fun getParcelableUriList(intent: Intent, key: String): List<Uri> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableArrayListExtra(key, Uri::class.java).orEmpty()
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableArrayListExtra<Uri>(key).orEmpty()
        }
}
