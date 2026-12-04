//! Now-playing metadata and transport control.
//!
//! Linux speaks MPRIS (`org.mpris.MediaPlayer2.*`) over a caller-supplied
//! `zbus::Connection`. Windows and macOS have no implementation here and
//! return [`AudioError::Unsupported`] - never fabricated data.

use konnext_proto::media::{MprisControlCommand, MprisNowPlaying};

use super::AudioError;

#[cfg(target_os = "linux")]
pub use mpris::{control_on, list_now_playing_on, list_player_ids};

#[cfg(target_os = "linux")]
mod mpris {
    use std::collections::HashMap;

    use konnext_proto::media::{MprisAction, MprisControlCommand, MprisNowPlaying};
    use konnext_proto::screen::{MAX_NAME_BYTES, MAX_TITLE_BYTES};
    use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
    use zbus::{Connection, ObjectPath, OwnedVariant, Proxy, Variant};

    use super::super::AudioError;

    const PREFIX: &str = "org.mpris.MediaPlayer2.";
    const PATH: &str = "/org/mpris/MediaPlayer2";
    const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
    const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";
    /// Cap on players probed per call.
    const MAX_PLAYERS: usize = 16;

    fn player_err(e: impl std::fmt::Display) -> AudioError {
        AudioError::Player(e.to_string())
    }

    /// Well-known names of the MPRIS players currently on the bus.
    pub async fn list_player_ids(conn: &Connection) -> Result<Vec<String>, AudioError> {
        let bus = zbus::fdo::DBusProxy::new(conn).await.map_err(player_err)?;
        let mut ids: Vec<String> = bus
            .list_names()
            .await
            .map_err(player_err)?
            .into_iter()
            .map(|n| n.to_string())
            .filter(|n| n.starts_with(PREFIX) && n.len() <= MAX_NAME_BYTES)
            .collect();
        ids.sort();
        ids.truncate(MAX_PLAYERS);
        Ok(ids)
    }

    async fn player_proxy<'a>(conn: &Connection, id: &'a str) -> Result<Proxy<'a>, AudioError> {
        ProxyBuilder::new(conn)
            .cache_properties(CacheProperties::No)
            .destination(id)
            .path(PATH)
            .interface(PLAYER_IFACE)
            .build()
            .await
            .map_err(player_err)
    }

    fn text(v: &OwnedVariant) -> Option<String> {
        let v: &Variant<'_> = v;
        match v {
            Variant::Str(s) => Some(s.to_string()),
            Variant::Array(a) => a.iter().find_map(|x| match x {
                Variant::Str(s) => Some(s.to_string()),
                _ => None,
            }),
            _ => None,
        }
    }

    fn micros(v: &OwnedVariant) -> Option<i64> {
        let v: &Variant<'_> = v;
        match v {
            Variant::I64(n) => Some(*n),
            Variant::U64(n) => i64::try_from(*n).ok(),
            Variant::I32(n) => Some(i64::from(*n)),
            Variant::U32(n) => Some(i64::from(*n)),
            _ => None,
        }
    }

    fn clip(mut s: String) -> String {
        let mut end = s.len().min(MAX_TITLE_BYTES);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s
    }

    fn millis(micros: Option<i64>) -> u64 {
        u64::try_from(micros.unwrap_or(0)).unwrap_or(0) / 1000
    }

    async fn read_now_playing(conn: &Connection, id: &str) -> Result<MprisNowPlaying, AudioError> {
        let proxy = player_proxy(conn, id).await?;
        let meta: HashMap<String, OwnedVariant> =
            proxy.get_property("Metadata").await.map_err(player_err)?;
        let status: String = proxy
            .get_property("PlaybackStatus")
            .await
            .map_err(player_err)?;
        // Position is optional in practice (some players omit it).
        let position: Option<i64> = proxy.get_property("Position").await.ok();
        let field = |key: &str| meta.get(key).and_then(text).map_or_default(clip);
        Ok(MprisNowPlaying {
            player_id: id.to_owned(),
            title: field("xesam:title"),
            artist: field("xesam:artist"),
            album: field("xesam:album"),
            playing: status == "Playing",
            position_ms: millis(position),
            length_ms: millis(meta.get("mpris:length").and_then(micros)),
        })
    }

    /// Now-playing state of every MPRIS player that answers.
    pub async fn list_now_playing_on(
        conn: &Connection,
    ) -> Result<Vec<MprisNowPlaying>, AudioError> {
        let mut out = Vec::new();
        for id in list_player_ids(conn).await? {
            match read_now_playing(conn, &id).await {
                Ok(np) => out.push(np),
                Err(e) => tracing::debug!("skipping MPRIS player {id}: {e}"),
            }
        }
        Ok(out)
    }

    async fn track_id(proxy: &Proxy<'_>) -> ObjectPath<'static> {
        let meta: HashMap<String, OwnedVariant> =
            proxy.get_property("Metadata").await.unwrap_or_default();
        let found = meta.get("mpris:trackid").and_then(|v| {
            let v: &Variant<'_> = v;
            match v {
                Variant::ObjectPath(p) => Some(p.to_owned()),
                Variant::Str(s) => ObjectPath::try_from(s.as_str())
                    .ok()
                    .map(ObjectPath::into_owned),
                _ => None,
            }
        });
        found.unwrap_or_else(|| ObjectPath::from_static_str_unchecked(NO_TRACK))
    }

    /// Run `cmd` on the player it names; the id must be a live MPRIS name.
    pub async fn control_on(
        conn: &Connection,
        cmd: &MprisControlCommand,
    ) -> Result<(), AudioError> {
        cmd.validate()?;
        if !list_player_ids(conn).await?.contains(&cmd.player_id) {
            return Err(AudioError::InvalidPlayerId);
        }
        let proxy = player_proxy(conn, &cmd.player_id).await?;
        let method = match cmd.action {
            MprisAction::Play => "Play",
            MprisAction::Pause => "Pause",
            MprisAction::PlayPause => "PlayPause",
            MprisAction::Stop => "Stop",
            MprisAction::Next => "Next",
            MprisAction::Previous => "Previous",
            MprisAction::SeekTo { position_ms } => {
                let micros = i64::try_from(position_ms.saturating_mul(1000)).unwrap_or(i64::MAX);
                let track = track_id(&proxy).await;
                return proxy
                    .call_method("SetPosition", &(track, micros))
                    .await
                    .map(drop)
                    .map_err(player_err);
            }
        };
        proxy
            .call_method(method, &())
            .await
            .map(drop)
            .map_err(player_err)
    }
}

/// Now-playing state of every media player on the session bus / OS.
pub async fn list_now_playing() -> Result<Vec<MprisNowPlaying>, AudioError> {
    #[cfg(target_os = "linux")]
    {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| AudioError::Player(e.to_string()))?;
        list_now_playing_on(&conn).await
    }
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(crate::win_mac_drivers::windows::list_smtc_now_playing)
            .await
            .map_err(|e| AudioError::Player(e.to_string()))?
    }
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(crate::win_mac_drivers::macos::list_mediaremote_now_playing)
            .await
            .map_err(|e| AudioError::Player(e.to_string()))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Err(AudioError::Unsupported("now-playing"))
}

/// Send a transport command to a media player.
pub async fn control(cmd: &MprisControlCommand) -> Result<(), AudioError> {
    #[cfg(target_os = "linux")]
    {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| AudioError::Player(e.to_string()))?;
        control_on(&conn, cmd).await
    }
    #[cfg(target_os = "windows")]
    {
        let owned = cmd.clone();
        tokio::task::spawn_blocking(move || {
            crate::win_mac_drivers::windows::control_smtc_now_playing(&owned)
        })
        .await
        .map_err(|e| AudioError::Player(e.to_string()))?
    }
    #[cfg(target_os = "macos")]
    {
        let owned = cmd.clone();
        tokio::task::spawn_blocking(move || {
            crate::win_mac_drivers::macos::control_mediaremote_now_playing(&owned)
        })
        .await
        .map_err(|e| AudioError::Player(e.to_string()))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = cmd;
        Err(AudioError::Unsupported("now-playing"))
    }
}
