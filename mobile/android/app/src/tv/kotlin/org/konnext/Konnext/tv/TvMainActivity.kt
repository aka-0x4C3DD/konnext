package org.konnext.Konnext.tv

import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.view.KeyEvent
import android.widget.LinearLayout
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import org.konnext.Konnext.FlavorCapabilities
import org.konnext.Konnext.KonnextBridge

class TvMainActivity : AppCompatActivity() {
    companion object {
        fun mapDpadKeyCode(keyCode: Int): String? =
            when (keyCode) {
                KeyEvent.KEYCODE_DPAD_UP -> "Up"
                KeyEvent.KEYCODE_DPAD_DOWN -> "Down"
                KeyEvent.KEYCODE_DPAD_LEFT -> "Left"
                KeyEvent.KEYCODE_DPAD_RIGHT -> "Right"
                KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER -> "Select"
                KeyEvent.KEYCODE_BACK -> "Back"
                else -> null
            }
    }

    private lateinit var statusView: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val caps = FlavorCapabilities.current
        if (KonnextBridge.ensureLoaded()) {
            KonnextBridge.nativeInitEngine("knx-tv-1", Build.MODEL, caps.edition)
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(96, 64, 96, 64)
        }
        statusView = TextView(this).apply {
            text = "Konnext TV (${caps.applicationId}) — Use D-pad to navigate"
            textSize = 24f
            isFocusable = true
        }
        root.addView(statusView)
        setContentView(root)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        val dpad = mapDpadKeyCode(keyCode)
        if (dpad != null) {
            statusView.text = "Konnext TV D-pad: $dpad"
            if (dpad != "Back") return true
        }
        return super.onKeyDown(keyCode, event)
    }
}
