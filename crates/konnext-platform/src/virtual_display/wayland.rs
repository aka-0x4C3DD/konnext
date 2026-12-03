//! Wayland virtual monitors (placeholder owned by `screen-wayland`).

use konnext_proto::screen::VirtualDisplayConfig;

use super::display_err;
use crate::error::PlatformError;

pub struct WaylandVirtualDisplays;

#[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
impl WaylandVirtualDisplays {
    pub async fn connect() -> Result<Self, PlatformError> {
        Err(display_err("Wayland virtual monitors are not wired yet"))
    }

    pub async fn create(&mut self, _cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        Err(display_err("Wayland virtual monitors are not wired yet"))
    }

    pub async fn remove(&mut self, _id: u8) -> Result<(), PlatformError> {
        Err(display_err("Wayland virtual monitors are not wired yet"))
    }
}
