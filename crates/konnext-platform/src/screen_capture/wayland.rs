//! Wayland capture through the `ScreenCast` portal and `PipeWire` (placeholder owned by `screen-wayland`).

use konnext_proto::screen::ScreenSource;

use super::{CapturedFrame, capture_err};
use crate::error::PlatformError;

#[must_use]
pub fn is_wayland_session() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland")
}

#[allow(clippy::unused_async)]
pub async fn capture_once(_source: ScreenSource) -> Result<CapturedFrame, PlatformError> {
    Err(capture_err("Wayland ScreenCast capture is not wired yet"))
}
