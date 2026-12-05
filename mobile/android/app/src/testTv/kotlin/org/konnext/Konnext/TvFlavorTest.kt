package org.konnext.Konnext

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.konnext.Konnext.tv.TvMainActivity

class TvFlavorTest {
    @Test
    fun tvFlavorConfiguresLeanbackAndDpadNavigation() {
        assertEquals("tv", BuildConfig.EDITION)
        assertEquals("org.konnext.Konnext.tv", BuildConfig.APPLICATION_ID)
        assertFalse(BuildConfig.ALLOW_TELEPHONY)
        assertTrue(BuildConfig.IS_TV)

        val spec = FlavorCapabilities.current
        assertTrue(spec.leanbackTv)
        assertFalse(spec.telephonySupported)

        assertEquals("Up", TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_DPAD_UP))
        assertEquals("Down", TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_DPAD_DOWN))
        assertEquals("Left", TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_DPAD_LEFT))
        assertEquals("Right", TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_DPAD_RIGHT))
        assertEquals("Select", TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_DPAD_CENTER))
        assertEquals("Back", TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_BACK))
        assertNull(TvMainActivity.mapDpadKeyCode(KeyEvent.KEYCODE_VOLUME_UP))
    }
}
