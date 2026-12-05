package org.konnext.Konnext.full

import android.media.AudioManager
import android.os.Build
import android.telecom.Call
import android.telecom.InCallService
import org.konnext.Konnext.FlavorCapabilities
import org.konnext.Konnext.KonnextBridge

class KonnextInCallService : InCallService() {
    companion object {
        fun mapCallState(androidState: Int): String =
            when (androidState) {
                Call.STATE_RINGING -> "Ringing"
                Call.STATE_ACTIVE, Call.STATE_DIALING, Call.STATE_CONNECTING -> "Active"
                Call.STATE_DISCONNECTED, Call.STATE_DISCONNECTING -> "Ended"
                else -> "Idle"
            }
    }

    private val activeCalls = mutableMapOf<String, Call>()

    override fun onCallAdded(call: Call) {
        super.onCallAdded(call)
        val callId = System.identityHashCode(call).toString()
        activeCalls[callId] = call
        emitCallUpdate(callId, call)
        call.registerCallback(object : Call.Callback() {
            override fun onStateChanged(call: Call, state: Int) {
                emitCallUpdate(callId, call)
                if (state == Call.STATE_DISCONNECTED) {
                    activeCalls.remove(callId)
                }
            }
        })
    }

    override fun onCallRemoved(call: Call) {
        super.onCallRemoved(call)
        val callId = System.identityHashCode(call).toString()
        activeCalls.remove(callId)
    }

    private fun emitCallUpdate(callId: String, call: Call) {
        if (!KonnextBridge.ensureLoaded()) return
        val audioMgr = getSystemService(AudioManager::class.java)
        val hfpActive = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            audioMgr?.communicationDevice?.type == android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO
        } else {
            @Suppress("DEPRECATION")
            audioMgr?.isBluetoothScoOn == true
        }
        val stateCode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            call.details.state
        } else {
            @Suppress("DEPRECATION")
            call.state
        }
        val state = mapCallState(stateCode)
        val number = call.details.handle?.schemeSpecificPart.orEmpty()
        val display = call.details.callerDisplayName.orEmpty()
        KonnextBridge.nativePushCallEvent(
            flavor = FlavorCapabilities.current.edition,
            callId = callId,
            state = state,
            number = number,
            displayName = display,
            bluetoothHfpActive = hfpActive,
            autoPauseMedia = state == "Ringing" || state == "Active",
            timestampMs = System.currentTimeMillis(),
        )
    }
}
