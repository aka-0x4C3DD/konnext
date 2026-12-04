//! Extended / virtual display management (at most [`MAX_VIRTUAL_DISPLAYS`]).
//!
//! * **Linux X11** – real `RandR` 1.5 `SetMonitor` / `DeleteMonitor` (`x11` module).
//! * **Linux Wayland** – mutter virtual monitor / portal `ScreenCast` virtual source (`wayland`).
//! * **Windows** – Indirect Display Driver (`IddCx`) client bridge (`win_mac_drivers::windows`).
//! * **macOS** – `CGVirtualDisplay` `objc2` runtime bridge (`win_mac_drivers::macos`).

use std::collections::BTreeMap;

use konnext_proto::screen::{MAX_VIRTUAL_DISPLAYS, VirtualDisplayConfig};

use crate::display_kvm::{MonitorInfo, enumerate_monitors};
use crate::error::PlatformError;

#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod x11;

pub(crate) fn display_err(msg: impl Into<String>) -> PlatformError {
    PlatformError::DisplayKvm(format!("virtual display: {}", msg.into()))
}

enum Backend {
    #[cfg(target_os = "linux")]
    X11(Box<x11::RandrMonitors>),
    #[cfg(target_os = "linux")]
    Wayland(wayland::WaylandVirtualDisplays),
    #[cfg(target_os = "windows")]
    WindowsIdd(crate::win_mac_drivers::windows::WindowsIddClient),
    #[cfg(target_os = "macos")]
    MacOsCg(crate::win_mac_drivers::macos::CgVirtualDisplayManager),
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Unsupported(&'static str),
}

/// Owns the live virtual displays of this device and enforces [`MAX_VIRTUAL_DISPLAYS`].
pub struct VirtualDisplayManager {
    backend: Backend,
    displays: BTreeMap<u8, VirtualDisplayConfig>,
    extended: bool,
}

impl VirtualDisplayManager {
    /// Pick the backend for the running session (Wayland/X11 on Linux, IDD on Windows,
    /// `CGVirtualDisplay` on `macOS`).
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            clippy::unnecessary_wraps
        )
    )]
    pub async fn detect() -> Result<Self, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            if crate::screen_capture::wayland::is_wayland_session() {
                return Ok(Self::with_backend(Backend::Wayland(
                    wayland::WaylandVirtualDisplays::connect().await?,
                )));
            }
            Self::x11()
        }
        #[cfg(target_os = "windows")]
        {
            Ok(Self::with_backend(Backend::WindowsIdd(
                crate::win_mac_drivers::windows::WindowsIddClient::detect(),
            )))
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self::with_backend(Backend::MacOsCg(
                crate::win_mac_drivers::macos::CgVirtualDisplayManager::new(),
            )))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Ok(Self::with_backend(Backend::Unsupported(
                "No virtual display backend for this OS",
            )))
        }
    }

    /// Force the X11 `RandR` backend (needs `$DISPLAY` with `RandR` >= 1.5).
    #[cfg(target_os = "linux")]
    pub fn x11() -> Result<Self, PlatformError> {
        Ok(Self::with_backend(Backend::X11(Box::new(
            x11::RandrMonitors::connect()?,
        ))))
    }

    fn with_backend(backend: Backend) -> Self {
        Self {
            backend,
            displays: BTreeMap::new(),
            extended: true,
        }
    }

    /// Enumerate physical and active virtual monitors currently visible to the OS.
    #[must_use]
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        enumerate_monitors()
    }

    /// Whether extended-display mode is active for configured virtual displays.
    #[must_use]
    pub const fn extended_enabled(&self) -> bool {
        self.extended
    }

    /// Toggle extended-display mode globally; disabling detaches active virtual displays without
    /// forgetting their configurations, and enabling re-attaches every enabled configuration.
    pub async fn set_extended(&mut self, enabled: bool) -> Result<(), PlatformError> {
        if self.extended == enabled {
            return Ok(());
        }
        let entries: Vec<VirtualDisplayConfig> = self.displays.values().cloned().collect();
        if enabled {
            for cfg in entries.into_iter().filter(|c| c.enabled) {
                self.backend_create(&cfg).await?;
            }
        } else {
            for cfg in entries.into_iter().filter(|c| c.enabled) {
                self.backend_remove(cfg.id).await?;
            }
        }
        self.extended = enabled;
        Ok(())
    }

    /// Create, update or (when `enabled == false`) remove the display `cfg.id`.
    pub async fn apply(&mut self, cfg: VirtualDisplayConfig) -> Result<(), PlatformError> {
        cfg.validate()?;
        if !self.displays.contains_key(&cfg.id) && self.displays.len() >= MAX_VIRTUAL_DISPLAYS {
            return Err(display_err(format!(
                "at most {MAX_VIRTUAL_DISPLAYS} virtual displays are allowed"
            )));
        }
        if cfg.enabled && self.extended {
            self.backend_create(&cfg).await?;
        } else {
            self.backend_remove(cfg.id).await?;
        }
        self.displays.insert(cfg.id, cfg);
        Ok(())
    }

    /// Remove a display and forget its configuration.
    pub async fn remove(&mut self, id: u8) -> Result<(), PlatformError> {
        if !self.displays.contains_key(&id) {
            return Err(display_err(format!("no virtual display with id {id}")));
        }
        self.backend_remove(id).await?;
        self.displays.remove(&id);
        Ok(())
    }

    /// Remove and forget every virtual display (used on capability revocation or disconnect).
    pub async fn clear_all(&mut self) -> Result<(), PlatformError> {
        let ids: Vec<u8> = self.displays.keys().copied().collect();
        let mut first_err = None;
        for id in ids {
            if let Err(err) = self.backend_remove(id).await
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            self.displays.remove(&id);
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Known configurations, ordered by id.
    #[must_use]
    pub fn configs(&self) -> Vec<VirtualDisplayConfig> {
        self.displays.values().cloned().collect()
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::unused_async, clippy::unused_async_trait_impl)
    )]
    async fn backend_create(&mut self, cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        match &mut self.backend {
            #[cfg(target_os = "linux")]
            Backend::X11(b) => b.create(cfg),
            #[cfg(target_os = "linux")]
            Backend::Wayland(b) => b.create(cfg).await,
            #[cfg(target_os = "windows")]
            Backend::WindowsIdd(b) => b.create(cfg),
            #[cfg(target_os = "macos")]
            Backend::MacOsCg(b) => b.create(cfg),
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            Backend::Unsupported(why) => {
                let _ = cfg;
                Err(display_err(*why))
            }
        }
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::unused_async, clippy::unused_async_trait_impl)
    )]
    async fn backend_remove(&mut self, id: u8) -> Result<(), PlatformError> {
        match &mut self.backend {
            #[cfg(target_os = "linux")]
            Backend::X11(b) => b.remove(id),
            #[cfg(target_os = "linux")]
            Backend::Wayland(b) => b.remove(id).await,
            #[cfg(target_os = "windows")]
            Backend::WindowsIdd(b) => b.remove(id),
            #[cfg(target_os = "macos")]
            Backend::MacOsCg(b) => b.remove(id),
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            Backend::Unsupported(why) => {
                let _ = id;
                Err(display_err(*why))
            }
        }
    }
}
