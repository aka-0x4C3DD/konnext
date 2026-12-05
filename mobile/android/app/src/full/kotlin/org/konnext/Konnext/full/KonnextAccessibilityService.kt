package org.konnext.Konnext.full

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Path
import android.view.accessibility.AccessibilityEvent

class KonnextAccessibilityService : AccessibilityService() {
    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit

    override fun onInterrupt() = Unit

    fun dispatchNormalizedTap(xNorm: Float, yNorm: Float): Boolean {
        if (!xNorm.isFinite() || !yNorm.isFinite()) return false
        if (xNorm !in 0f..1f || yNorm !in 0f..1f) return false
        val metrics = resources.displayMetrics
        val px = (xNorm * metrics.widthPixels).coerceIn(0f, metrics.widthPixels.toFloat())
        val py = (yNorm * metrics.heightPixels).coerceIn(0f, metrics.heightPixels.toFloat())
        val path = Path().apply { moveTo(px, py) }
        val stroke = GestureDescription.StrokeDescription(path, 0L, 40L)
        return dispatchGesture(
            GestureDescription.Builder().addStroke(stroke).build(),
            null,
            null,
        )
    }
}
