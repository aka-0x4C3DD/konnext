package org.konnext.Konnext

import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.widget.LinearLayout
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity

class MainActivity : AppCompatActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val caps = FlavorCapabilities.current
        val initStatus = if (KonnextBridge.ensureLoaded()) {
            val deviceId = "knx-and-${Build.MODEL.replace(' ', '_').lowercase()}"
            KonnextBridge.nativeInitEngine(deviceId, Build.MODEL, caps.edition)
        } else {
            "native bridge pending build"
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(48, 48, 48, 48)
        }
        root.addView(
            TextView(this).apply {
                text = "Konnext (${caps.edition})"
                textSize = 22f
            },
        )
        root.addView(
            TextView(this).apply {
                text = "App ID: ${caps.applicationId}\nTelephony: ${caps.telephonySupported}\nBridge: $initStatus"
                textSize = 14f
            },
        )
        setContentView(root)
    }
}
