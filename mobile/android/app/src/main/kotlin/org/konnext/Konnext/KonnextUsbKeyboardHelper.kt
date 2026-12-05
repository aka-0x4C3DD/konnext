package org.konnext.Konnext

import android.content.Context
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.view.KeyEvent

object KonnextUsbKeyboardHelper {
    val supportedIsoLayouts: Set<String> = setOf("US", "DE", "UK", "FR", "ES", "PT", "RU", "TR", "JP", "ZH")

    fun listAttachedHidKeyboards(context: Context): List<UsbDevice> {
        val mgr = context.getSystemService(UsbManager::class.java) ?: return emptyList()
        return mgr.deviceList.values.filter { dev ->
            (0 until dev.interfaceCount).any { idx ->
                val iface = dev.getInterface(idx)
                iface.interfaceClass == UsbConstants.USB_CLASS_HID && iface.interfaceProtocol == 1
            }
        }
    }

    fun mapAndroidKeyToJson(
        androidKeyCode: Int,
        modifiers: Int,
        pressed: Boolean,
        isoLayout: String,
    ): String? {
        if (!KonnextBridge.ensureLoaded()) return null
        val evdev = androidKeyCodeToEvdev(androidKeyCode) ?: return null
        return KonnextBridge.nativeMapUsbKey(evdev, modifiers, pressed, isoLayout)
    }

    fun androidKeyCodeToEvdev(keyCode: Int): Int? =
        when (keyCode) {
            KeyEvent.KEYCODE_ESCAPE -> 1
            KeyEvent.KEYCODE_1 -> 2
            KeyEvent.KEYCODE_2 -> 3
            KeyEvent.KEYCODE_3 -> 4
            KeyEvent.KEYCODE_4 -> 5
            KeyEvent.KEYCODE_5 -> 6
            KeyEvent.KEYCODE_6 -> 7
            KeyEvent.KEYCODE_7 -> 8
            KeyEvent.KEYCODE_8 -> 9
            KeyEvent.KEYCODE_9 -> 10
            KeyEvent.KEYCODE_0 -> 11
            KeyEvent.KEYCODE_DEL -> 14
            KeyEvent.KEYCODE_TAB -> 15
            KeyEvent.KEYCODE_Q -> 16
            KeyEvent.KEYCODE_W -> 17
            KeyEvent.KEYCODE_E -> 18
            KeyEvent.KEYCODE_R -> 19
            KeyEvent.KEYCODE_T -> 20
            KeyEvent.KEYCODE_Y -> 21
            KeyEvent.KEYCODE_U -> 22
            KeyEvent.KEYCODE_I -> 23
            KeyEvent.KEYCODE_O -> 24
            KeyEvent.KEYCODE_P -> 25
            KeyEvent.KEYCODE_ENTER -> 28
            KeyEvent.KEYCODE_A -> 30
            KeyEvent.KEYCODE_S -> 31
            KeyEvent.KEYCODE_D -> 32
            KeyEvent.KEYCODE_F -> 33
            KeyEvent.KEYCODE_G -> 34
            KeyEvent.KEYCODE_H -> 35
            KeyEvent.KEYCODE_J -> 36
            KeyEvent.KEYCODE_K -> 37
            KeyEvent.KEYCODE_L -> 38
            KeyEvent.KEYCODE_Z -> 44
            KeyEvent.KEYCODE_X -> 45
            KeyEvent.KEYCODE_C -> 46
            KeyEvent.KEYCODE_V -> 47
            KeyEvent.KEYCODE_B -> 48
            KeyEvent.KEYCODE_N -> 49
            KeyEvent.KEYCODE_M -> 50
            KeyEvent.KEYCODE_SPACE -> 57
            KeyEvent.KEYCODE_YEN -> 124
            else -> null
        }
}
