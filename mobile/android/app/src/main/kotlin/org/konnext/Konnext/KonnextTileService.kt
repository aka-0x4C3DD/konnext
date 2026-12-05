package org.konnext.Konnext

import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService

class KonnextTileService : TileService() {
    override fun onStartListening() {
        super.onStartListening()
        syncTileState(active = false)
    }

    override fun onClick() {
        super.onClick()
        val currentlyActive = qsTile?.state == Tile.STATE_ACTIVE
        val nextActive = !currentlyActive
        val action = if (nextActive) {
            KonnextPhoneNetVpnService.ACTION_START_PHONENET
        } else {
            KonnextPhoneNetVpnService.ACTION_STOP_PHONENET
        }
        val intent = Intent(this, KonnextPhoneNetVpnService::class.java).setAction(action)
        if (nextActive && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(intent)
        } else {
            startService(intent)
        }
        syncTileState(nextActive)
    }

    private fun syncTileState(active: Boolean) {
        val tile = qsTile ?: return
        tile.state = if (active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        tile.label = getString(R.string.tile_phonenet_label)
        tile.updateTile()
    }
}
