package org.konnext.Konnext

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothHidDevice
import android.bluetooth.BluetoothHidDeviceAppSdpSettings
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.content.ContextCompat
import java.util.concurrent.Executors

class KonnextBtHidGamepad(private val context: Context) {
    companion object {
        const val REPORT_ID: Int = 1

        // Standard USB HID gamepad report descriptor: 16 buttons + 4 8-bit axes
        val GAMEPAD_DESCRIPTOR: ByteArray = byteArrayOf(
            0x05, 0x01,       // Usage Page (Generic Desktop)
            0x09, 0x05,       // Usage (Game Pad)
            0xA1.toByte(), 0x01, // Collection (Application)
            0x85.toByte(), 0x01, //   Report ID (1)
            0x05, 0x09,       //   Usage Page (Button)
            0x19, 0x01,       //   Usage Minimum (1)
            0x29, 0x10,       //   Usage Maximum (16)
            0x15, 0x00,       //   Logical Minimum (0)
            0x25, 0x01,       //   Logical Maximum (1)
            0x95.toByte(), 0x10, //   Report Count (16)
            0x75, 0x01,       //   Report Size (1)
            0x81.toByte(), 0x02, //   Input (Data,Var,Abs)
            0x05, 0x01,       //   Usage Page (Generic Desktop)
            0x09, 0x30,       //   Usage (X)
            0x09, 0x31,       //   Usage (Y)
            0x09, 0x32,       //   Usage (Z)
            0x09, 0x35,       //   Usage (Rz)
            0x15, 0x81.toByte(), //   Logical Minimum (-127)
            0x25, 0x7F,       //   Logical Maximum (127)
            0x75, 0x08,       //   Report Size (8)
            0x95.toByte(), 0x04, //   Report Count (4)
            0x81.toByte(), 0x02, //   Input (Data,Var,Abs)
            0xC0.toByte(),    // End Collection
        )

        fun encodeReport(
            buttonsMask: Int,
            lx: Byte,
            ly: Byte,
            rx: Byte,
            ry: Byte,
        ): ByteArray = byteArrayOf(
            (buttonsMask and 0xFF).toByte(),
            ((buttonsMask ushr 8) and 0xFF).toByte(),
            lx,
            ly,
            rx,
            ry,
        )
    }

    private var hidDevice: BluetoothHidDevice? = null

    fun hasConnectPermission(): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.BLUETOOTH_CONNECT,
            ) == PackageManager.PERMISSION_GRANTED
        } else {
            true
        }

    @SuppressLint("MissingPermission")
    fun registerApp(onReady: (Boolean) -> Unit) {
        if (!hasConnectPermission()) {
            onReady(false)
            return
        }
        val btManager = context.getSystemService(BluetoothManager::class.java)
        val adapter: BluetoothAdapter = btManager?.adapter ?: run {
            onReady(false)
            return
        }
        adapter.getProfileProxy(
            context,
            object : BluetoothProfile.ServiceListener {
                override fun onServiceConnected(profile: Int, proxy: BluetoothProfile) {
                    if (profile != BluetoothProfile.HID_DEVICE || !hasConnectPermission()) {
                        onReady(false)
                        return
                    }
                    val hid = proxy as BluetoothHidDevice
                    hidDevice = hid
                    val sdp = BluetoothHidDeviceAppSdpSettings(
                        "Konnext Gamepad",
                        "Konnext Virtual Bluetooth Gamepad",
                        "Konnext",
                        BluetoothHidDevice.SUBCLASS1_COMBO,
                        GAMEPAD_DESCRIPTOR,
                    )
                    try {
                        val ok = hid.registerApp(
                            sdp,
                            null,
                            null,
                            Executors.newSingleThreadExecutor(),
                            object : BluetoothHidDevice.Callback() {},
                        )
                        onReady(ok)
                    } catch (_: SecurityException) {
                        onReady(false)
                    }
                }

                override fun onServiceDisconnected(profile: Int) {
                    hidDevice = null
                }
            },
            BluetoothProfile.HID_DEVICE,
        )
    }

    @SuppressLint("MissingPermission")
    fun sendGamepadReport(
        host: BluetoothDevice,
        buttonsMask: Int,
        lx: Byte,
        ly: Byte,
        rx: Byte,
        ry: Byte,
    ): Boolean {
        if (!hasConnectPermission()) return false
        val hid = hidDevice ?: return false
        return try {
            hid.sendReport(host, REPORT_ID, encodeReport(buttonsMask, lx, ly, rx, ry))
        } catch (_: SecurityException) {
            false
        }
    }
}
