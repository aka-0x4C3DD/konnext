//! Camera & Controller desktop page (`Phase 2`).
//!
//! Renders local camera sharing, `v4l2loopback` virtual-camera status, and connected gamepads
//! without requiring changes to `crate::state::Message` until the slice integrator wires it in:
//! callers pass a `map: impl Fn(CameraViewMsg) -> Message + Copy` closure.

use iced::widget::{column, row, scrollable, text, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_platform::camera_gamepad::GamepadInfo;
use konnext_proto::media::CameraDeviceInfo;

use crate::state::Message;
use crate::theme::ThemeTokens;
use crate::views::{
    action_pair, badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

/// Default Linux command hint shown when `v4l2loopback` is not loaded.
pub const V4L2LOOPBACK_INSTALL_HINT: &str =
    "sudo modprobe v4l2loopback exclusive_caps=1 card_label=\"Konnext Camera\"";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraTab {
    #[default]
    Camera,
    Controller,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerPlatformPolicy {
    Bidirectional,
    SendOnlyMacOs { note: &'static str },
}

impl ControllerPlatformPolicy {
    #[must_use]
    pub const fn macos_send_only() -> Self {
        Self::SendOnlyMacOs {
            note: "macOS hosts can capture and send local controller input, while OS-side virtual gamepad injection is disabled.",
        }
    }
}

#[allow(clippy::derivable_impls)]
impl Default for ControllerPlatformPolicy {
    fn default() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::macos_send_only()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::Bidirectional
        }
    }
}

/// Local UI messages emitted by the Camera & Controller view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraViewMsg {
    SelectTab(CameraTab),
    RefreshDevices,
    Retry,
    ToggleCameraShare { device_id: String, enabled: bool },
    StartVirtualCamera,
    StopVirtualCamera,
    CopyInstallHint,
    ToggleGamepadShare { controller_id: u8, enabled: bool },
    ToggleIdleAutoRelease(bool),
    ReleaseAllGamepadsNow,
}

/// Top-level discovery/platform state of the Camera & Controller page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PageLoadState {
    Loading,
    #[default]
    Ready,
    Error(String),
    UnsupportedOs {
        reason: String,
    },
}

/// Whether the active connected peer permits a given capability (`Camera` or `Kvm`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PeerCapabilityState {
    #[default]
    NoActivePeer,
    Allowed {
        peer_name: String,
    },
    DisabledByPeer {
        peer_name: String,
    },
}

impl PeerCapabilityState {
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed { .. })
    }

    #[must_use]
    pub fn status_note(&self, capability_label: &str) -> String {
        match self {
            Self::NoActivePeer => {
                format!("Connect a paired peer in Connection to stream {capability_label}.")
            }
            Self::Allowed { peer_name } => {
                format!("{capability_label} permitted with {peer_name}.")
            }
            Self::DisabledByPeer { peer_name } => {
                format!("{peer_name} disabled {capability_label} in Connection permissions.")
            }
        }
    }
}

/// One local capture camera shown in the Camera list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraCardItem {
    pub device_id: String,
    pub name: String,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u8,
    pub sharing: bool,
}

impl CameraCardItem {
    #[must_use]
    pub fn from_info(info: CameraDeviceInfo, sharing: bool) -> Self {
        Self {
            device_id: info.device_id,
            name: info.name,
            max_width: info.max_width,
            max_height: info.max_height,
            max_fps: info.max_fps,
            sharing,
        }
    }

    #[must_use]
    pub fn mode_summary(&self) -> String {
        format!(
            "{}×{} @ {} fps • {}",
            self.max_width, self.max_height, self.max_fps, self.device_id
        )
    }
}

/// Status of the local virtual-camera output sink (`v4l2loopback` on Linux).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualCameraState {
    UnsupportedOs {
        reason: String,
    },
    DriverMissing {
        install_hint: String,
    },
    Ready {
        device_path: String,
        card_name: String,
        format_label: String,
    },
    Active {
        device_path: String,
        card_name: String,
        width: u32,
        height: u32,
        format_label: String,
    },
    Error {
        message: String,
    },
}

impl Default for VirtualCameraState {
    fn default() -> Self {
        Self::DriverMissing {
            install_hint: V4L2LOOPBACK_INSTALL_HINT.to_owned(),
        }
    }
}

/// One gamepad entry in the controller list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamepadCardItem {
    pub controller_id: u8,
    pub name: String,
    pub connected: bool,
    pub sharing: bool,
}

impl GamepadCardItem {
    #[must_use]
    pub fn from_info(info: GamepadInfo, sharing: bool) -> Self {
        Self {
            controller_id: info.controller_id,
            name: info.name,
            connected: info.connected,
            sharing,
        }
    }
}

/// Availability of local virtual gamepad injection (`/dev/uinput` on Linux, `ViGEmBus` on Windows).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GamepadInjectorState {
    #[default]
    Ready,
    Unavailable {
        reason: String,
    },
    SendOnlyMacOs {
        reason: String,
    },
    UnsupportedOs {
        reason: String,
    },
}

/// Complete view model for the Camera & Controller page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraControllerViewState {
    pub active_tab: CameraTab,
    pub status: PageLoadState,
    pub camera_peer: PeerCapabilityState,
    pub controller_peer: PeerCapabilityState,
    pub cameras: Vec<CameraCardItem>,
    pub virtual_camera: VirtualCameraState,
    pub gamepads: Vec<GamepadCardItem>,
    pub injector: GamepadInjectorState,
    pub controller_policy: ControllerPlatformPolicy,
    pub idle_auto_release_enabled: bool,
    pub idle_countdown_secs: Option<u64>,
    pub locale: Locale,
}

impl Default for CameraControllerViewState {
    fn default() -> Self {
        Self {
            active_tab: CameraTab::Camera,
            status: PageLoadState::default(),
            camera_peer: PeerCapabilityState::default(),
            controller_peer: PeerCapabilityState::default(),
            cameras: Vec::new(),
            virtual_camera: VirtualCameraState::default(),
            gamepads: Vec::new(),
            injector: GamepadInjectorState::default(),
            controller_policy: ControllerPlatformPolicy::default(),
            idle_auto_release_enabled: true,
            idle_countdown_secs: None,
            locale: Locale::En,
        }
    }
}

/// Render the Camera & Controller desktop page.
pub fn view<'a>(
    state: &'a CameraControllerViewState,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let locale = state.locale;
    let header = page_header(
        tokens,
        t(locale, TextKey::NavCameraController),
        t(locale, TextKey::SubCameraController),
    );

    let tab_bar = card(
        tokens,
        row![
            if state.active_tab == CameraTab::Camera {
                primary_btn(
                    tokens,
                    t(locale, TextKey::TabCamera),
                    Some(map(CameraViewMsg::SelectTab(CameraTab::Camera))),
                )
            } else {
                secondary_btn(
                    tokens,
                    t(locale, TextKey::TabCamera),
                    Some(map(CameraViewMsg::SelectTab(CameraTab::Camera))),
                )
            },
            if state.active_tab == CameraTab::Controller {
                primary_btn(
                    tokens,
                    t(locale, TextKey::TabController),
                    Some(map(CameraViewMsg::SelectTab(CameraTab::Controller))),
                )
            } else {
                secondary_btn(
                    tokens,
                    t(locale, TextKey::TabController),
                    Some(map(CameraViewMsg::SelectTab(CameraTab::Controller))),
                )
            },
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );

    let mut content = column![header, tab_bar].spacing(14);
    match &state.status {
        PageLoadState::Loading => {
            content = content.push(loading_card(tokens));
            return scrollable(content).height(Fill).into();
        }
        PageLoadState::Error(err) => {
            content = content.push(error_banner(tokens, err, map));
        }
        PageLoadState::UnsupportedOs { reason } => {
            content = content.push(unsupported_banner(tokens, reason, map));
        }
        PageLoadState::Ready => {}
    }

    match state.active_tab {
        CameraTab::Camera => {
            content = content
                .push(cameras_section(state, tokens, map))
                .push(virtual_camera_section(state, tokens, map));
        }
        CameraTab::Controller => {
            if let ControllerPlatformPolicy::SendOnlyMacOs { note } = state.controller_policy {
                content = content.push(card(
                    tokens,
                    row![
                        badge(tokens, "macOS Send-Only", tokens.warning),
                        text(format!(
                            "{} — {note}",
                            t(locale, TextKey::ControllerMacOsSendOnlyNote)
                        ))
                        .size(13)
                        .color(tokens.text_muted)
                        .width(Fill),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                ));
            }
            content = content
                .push(controller_watchdog_section(state, tokens, map))
                .push(controllers_section(state, tokens, map));
        }
    }

    scrollable(content).height(Fill).into()
}

fn controller_watchdog_section<'a>(
    state: &'a CameraControllerViewState,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let locale = state.locale;
    let countdown = state.idle_countdown_secs.map_or_else(
        || badge(tokens, "30s watchdog armed", tokens.text_muted),
        |secs| badge(tokens, format!("Auto-release in {secs}s"), tokens.accent),
    );
    section_card(
        tokens,
        Some(t(locale, TextKey::TabController)),
        vec![settings_row(
            tokens,
            t(locale, TextKey::ControllerIdleAutoRelease),
            "Automatically unshares idle controllers after 30 seconds without input.",
            row![
                countdown,
                toggler(state.idle_auto_release_enabled)
                    .on_toggle(move |v| map(CameraViewMsg::ToggleIdleAutoRelease(v))),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::ControllerReleaseNow),
                    Some(map(CameraViewMsg::ReleaseAllGamepadsNow)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )],
    )
}

fn loading_card(tokens: ThemeTokens) -> Element<'static, Message> {
    card(
        tokens,
        row![
            badge(tokens, "Discovering", tokens.accent),
            text("Probing local cameras, virtual-camera driver, and connected controllers…")
                .size(13)
                .color(tokens.text_muted),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn error_banner<'a>(
    tokens: ThemeTokens,
    err: &'a str,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    card(
        tokens,
        row![
            badge(tokens, "Error", tokens.danger),
            column![
                text("Could not refresh cameras or controllers").size(14),
                text(err).size(12).color(tokens.text_muted),
            ]
            .spacing(2)
            .width(Fill),
            primary_btn(tokens, "Retry", Some(map(CameraViewMsg::Retry))),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
}

fn unsupported_banner<'a>(
    tokens: ThemeTokens,
    reason: &'a str,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    card(
        tokens,
        row![
            badge(tokens, "OS Limit", tokens.warning),
            column![
                text("Some hardware bridges are unavailable on this operating system").size(14),
                text(reason).size(12).color(tokens.text_muted),
            ]
            .spacing(2)
            .width(Fill),
            secondary_btn(tokens, "Re-check", Some(map(CameraViewMsg::RefreshDevices))),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
}

fn peer_permission_row<'a>(
    peer: &'a PeerCapabilityState,
    capability_label: &'static str,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let pill = match peer {
        PeerCapabilityState::Allowed { .. } => badge(tokens, "Permitted", tokens.success),
        PeerCapabilityState::DisabledByPeer { .. } => {
            badge(tokens, "Disabled by peer", tokens.warning)
        }
        PeerCapabilityState::NoActivePeer => badge(tokens, "No active peer", tokens.text_muted),
    };
    settings_row(
        tokens,
        format!("{capability_label} Peer Access"),
        peer.status_note(capability_label),
        row![
            pill,
            secondary_btn(tokens, "Refresh", Some(map(CameraViewMsg::RefreshDevices))),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
}

fn cameras_section<'a>(
    state: &'a CameraControllerViewState,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = vec![peer_permission_row(
        &state.camera_peer,
        "Camera",
        tokens,
        map,
    )];

    if let PageLoadState::UnsupportedOs { reason } = &state.status {
        rows.push(settings_row(
            tokens,
            "Local camera capture unavailable",
            reason.as_str(),
            badge(tokens, "Unsupported OS", tokens.warning),
        ));
        return section_card(tokens, Some("Local Cameras"), rows);
    }

    if state.cameras.is_empty() {
        rows.push(settings_row(
            tokens,
            "No capture cameras detected",
            "Connect a USB webcam or enable your built-in camera, then press Refresh.",
            secondary_btn(tokens, "Refresh", Some(map(CameraViewMsg::RefreshDevices))),
        ));
        return section_card(tokens, Some("Local Cameras"), rows);
    }

    let allowed = state.camera_peer.is_allowed();
    for cam in &state.cameras {
        rows.push(camera_row(cam, allowed, tokens, map));
    }
    section_card(tokens, Some("Local Cameras"), rows)
}

fn camera_row<'a>(
    cam: &'a CameraCardItem,
    peer_allowed: bool,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let status_badge = if cam.sharing {
        badge(tokens, "Sharing", tokens.success)
    } else if !peer_allowed {
        badge(tokens, "Locked", tokens.text_muted)
    } else {
        badge(tokens, "Idle", tokens.text_muted)
    };

    let can_act = peer_allowed || cam.sharing;
    let next_enabled = !cam.sharing;
    let id_for_btn = cam.device_id.clone();
    let action_btn = if cam.sharing {
        secondary_btn(
            tokens,
            "Stop sharing",
            Some(map(CameraViewMsg::ToggleCameraShare {
                device_id: id_for_btn,
                enabled: false,
            })),
        )
    } else {
        primary_btn(
            tokens,
            "Start sharing",
            can_act.then(|| {
                map(CameraViewMsg::ToggleCameraShare {
                    device_id: id_for_btn,
                    enabled: next_enabled,
                })
            }),
        )
    };

    let id_for_toggle = cam.device_id.clone();
    let mut toggle = toggler(cam.sharing);
    if can_act {
        toggle = toggle.on_toggle(move |enabled| {
            map(CameraViewMsg::ToggleCameraShare {
                device_id: id_for_toggle.clone(),
                enabled,
            })
        });
    }

    settings_row(
        tokens,
        cam.name.as_str(),
        cam.mode_summary(),
        row![status_badge, toggle, action_btn]
            .spacing(10)
            .align_y(Alignment::Center),
    )
}

fn virtual_camera_section<'a>(
    state: &'a CameraControllerViewState,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let peer_allowed = state.camera_peer.is_allowed();
    let row_el = match &state.virtual_camera {
        VirtualCameraState::UnsupportedOs { reason } => settings_row(
            tokens,
            "Virtual Camera Output",
            reason.as_str(),
            badge(tokens, "Unsupported OS", tokens.warning),
        ),
        VirtualCameraState::DriverMissing { install_hint } => settings_row(
            tokens,
            "Virtual camera driver missing (v4l2loopback)",
            format!("Install v4l2loopback-dkms and run: {install_hint}"),
            row![
                badge(tokens, "Driver missing", tokens.warning),
                action_pair(
                    tokens,
                    secondary_btn(
                        tokens,
                        "Copy load command",
                        Some(map(CameraViewMsg::CopyInstallHint)),
                    ),
                    secondary_btn(tokens, "Re-check", Some(map(CameraViewMsg::RefreshDevices))),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ),
        VirtualCameraState::Ready {
            device_path,
            card_name,
            format_label,
        } => settings_row(
            tokens,
            card_name.as_str(),
            format!("{device_path} • {format_label} output ready for video calls"),
            row![
                badge(tokens, "Ready", tokens.accent),
                primary_btn(
                    tokens,
                    "Start virtual camera",
                    peer_allowed.then(|| map(CameraViewMsg::StartVirtualCamera)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ),
        VirtualCameraState::Active {
            device_path,
            card_name,
            width,
            height,
            format_label,
        } => settings_row(
            tokens,
            card_name.as_str(),
            format!("{device_path} • {width}×{height} ({format_label}) receiving peer feed"),
            row![
                badge(tokens, "Streaming", tokens.success),
                secondary_btn(
                    tokens,
                    "Stop virtual camera",
                    Some(map(CameraViewMsg::StopVirtualCamera)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ),
        VirtualCameraState::Error { message } => settings_row(
            tokens,
            "Virtual camera error",
            message.as_str(),
            row![
                badge(tokens, "Error", tokens.danger),
                primary_btn(tokens, "Retry", Some(map(CameraViewMsg::Retry))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ),
    };

    section_card(tokens, Some("Virtual Camera Output"), vec![row_el])
}

fn controllers_section<'a>(
    state: &'a CameraControllerViewState,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = vec![
        peer_permission_row(&state.controller_peer, "Controller (KVM)", tokens, map),
        injector_status_row(&state.injector, tokens),
    ];

    if state.gamepads.is_empty() {
        rows.push(settings_row(
            tokens,
            "No gamepads connected",
            "Connect a USB or Bluetooth controller and press Refresh to forward inputs.",
            secondary_btn(tokens, "Refresh", Some(map(CameraViewMsg::RefreshDevices))),
        ));
        return section_card(tokens, Some("Controllers & Gamepads"), rows);
    }

    let allowed = state.controller_peer.is_allowed();
    for pad in &state.gamepads {
        rows.push(gamepad_row(pad, allowed, tokens, map));
    }
    section_card(tokens, Some("Controllers & Gamepads"), rows)
}

fn injector_status_row(
    injector: &GamepadInjectorState,
    tokens: ThemeTokens,
) -> Element<'_, Message> {
    match injector {
        GamepadInjectorState::Ready => settings_row(
            tokens,
            "Incoming peer controller target",
            "Virtual gamepad driver ready to replay remote controller input.",
            badge(tokens, "Ready", tokens.success),
        ),
        GamepadInjectorState::Unavailable { reason } => settings_row(
            tokens,
            "Incoming peer controller target unavailable",
            reason.as_str(),
            badge(tokens, "Permission needed", tokens.warning),
        ),
        GamepadInjectorState::SendOnlyMacOs { reason } => settings_row(
            tokens,
            "Controller forwarding is send-only on macOS",
            reason.as_str(),
            badge(tokens, "Send-only (macOS)", tokens.text_muted),
        ),
        GamepadInjectorState::UnsupportedOs { reason } => settings_row(
            tokens,
            "Incoming peer controller target unsupported",
            reason.as_str(),
            badge(tokens, "Unsupported OS", tokens.warning),
        ),
    }
}

fn gamepad_row<'a>(
    pad: &'a GamepadCardItem,
    peer_allowed: bool,
    tokens: ThemeTokens,
    map: impl Fn(CameraViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let conn_badge = if pad.connected {
        badge(tokens, "Connected", tokens.success)
    } else {
        badge(tokens, "Disconnected", tokens.text_muted)
    };
    let forward_badge = if pad.sharing && pad.connected {
        badge(tokens, "Forwarding", tokens.accent)
    } else {
        badge(tokens, "Local only", tokens.text_muted)
    };

    let cid = pad.controller_id;
    let can_act = (pad.connected && peer_allowed) || pad.sharing;
    let mut toggle = toggler(pad.sharing);
    if can_act {
        toggle = toggle.on_toggle(move |enabled| {
            map(CameraViewMsg::ToggleGamepadShare {
                controller_id: cid,
                enabled,
            })
        });
    }
    let btn = if pad.sharing {
        secondary_btn(
            tokens,
            "Stop sharing",
            Some(map(CameraViewMsg::ToggleGamepadShare {
                controller_id: cid,
                enabled: false,
            })),
        )
    } else {
        primary_btn(
            tokens,
            "Share controller",
            can_act.then(|| {
                map(CameraViewMsg::ToggleGamepadShare {
                    controller_id: cid,
                    enabled: true,
                })
            }),
        )
    };

    settings_row(
        tokens,
        pad.name.as_str(),
        format!("Controller #{cid} • Share controller with active peer"),
        row![conn_badge, forward_badge, toggle, btn]
            .spacing(8)
            .align_y(Alignment::Center),
    )
}

#[cfg(test)]
mod tests {
    use konnext_platform::theme::{ColorMode, DesktopStyle};

    use super::*;
    use crate::theme::wcag_contrast;

    fn dummy_map(_msg: CameraViewMsg) -> Message {
        Message::EngineTick
    }

    fn all_profiles() -> Vec<ThemeTokens> {
        let styles = [
            DesktopStyle::GnomeAdwaita,
            DesktopStyle::KdeBreeze,
            DesktopStyle::WindowsFluent,
            DesktopStyle::MacOsHig,
        ];
        let modes = [ColorMode::Light, ColorMode::Dark];
        let mut out = Vec::with_capacity(8);
        for style in styles {
            for mode in modes {
                out.push(ThemeTokens::for_profile(style, mode, None, false));
            }
        }
        out
    }

    #[test]
    fn peer_capability_notes_cover_all_three_states() {
        assert!(!PeerCapabilityState::NoActivePeer.is_allowed());
        assert!(
            PeerCapabilityState::NoActivePeer
                .status_note("Camera")
                .contains("Connect a paired peer")
        );

        let disabled = PeerCapabilityState::DisabledByPeer {
            peer_name: "Studio Mac".into(),
        };
        assert!(!disabled.is_allowed());
        assert!(disabled.status_note("Camera").contains("Studio Mac"));

        let allowed = PeerCapabilityState::Allowed {
            peer_name: "Desk Linux".into(),
        };
        assert!(allowed.is_allowed());
        assert!(allowed.status_note("Camera").contains("Desk Linux"));
    }

    #[test]
    fn camera_and_gamepad_items_convert_from_platform_types() {
        let info = CameraDeviceInfo {
            device_id: "/dev/video0".into(),
            name: "HD Webcam".into(),
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
        };
        let cam = CameraCardItem::from_info(info, true);
        assert!(cam.sharing);
        assert_eq!(cam.mode_summary(), "1920×1080 @ 60 fps • /dev/video0");

        let pad = GamepadCardItem::from_info(
            GamepadInfo {
                controller_id: 2,
                name: "DualSense".into(),
                connected: true,
            },
            false,
        );
        assert_eq!(pad.controller_id, 2);
        assert!(pad.connected);
        assert!(!pad.sharing);
    }

    fn sample_states() -> [CameraControllerViewState; 6] {
        [
            CameraControllerViewState {
                status: PageLoadState::Loading,
                ..Default::default()
            },
            CameraControllerViewState::default(),
            CameraControllerViewState {
                status: PageLoadState::Error("permission denied on /dev/video0".into()),
                virtual_camera: VirtualCameraState::Error {
                    message: "VIDIOC_S_FMT failed".into(),
                },
                injector: GamepadInjectorState::Unavailable {
                    reason: "/dev/uinput requires uaccess seat ACL".into(),
                },
                ..Default::default()
            },
            CameraControllerViewState {
                status: PageLoadState::UnsupportedOs {
                    reason: "Camera capture and virtual controller injection require Linux.".into(),
                },
                virtual_camera: VirtualCameraState::UnsupportedOs {
                    reason: "v4l2loopback is Linux-only.".into(),
                },
                injector: GamepadInjectorState::UnsupportedOs {
                    reason: "/dev/uinput is Linux-only.".into(),
                },
                ..Default::default()
            },
            populated_disabled_camera_state(),
            populated_active_camera_state(),
        ]
    }

    fn populated_disabled_camera_state() -> CameraControllerViewState {
        CameraControllerViewState {
            status: PageLoadState::Ready,
            camera_peer: PeerCapabilityState::DisabledByPeer {
                peer_name: "Laptop".into(),
            },
            controller_peer: PeerCapabilityState::Allowed {
                peer_name: "Laptop".into(),
            },
            cameras: vec![CameraCardItem {
                device_id: "/dev/video0".into(),
                name: "Integrated Camera".into(),
                max_width: 1280,
                max_height: 720,
                max_fps: 30,
                sharing: false,
            }],
            virtual_camera: VirtualCameraState::Ready {
                device_path: "/dev/video2".into(),
                card_name: "Konnext Camera".into(),
                format_label: "YUYV".into(),
            },
            gamepads: vec![
                GamepadCardItem {
                    controller_id: 0,
                    name: "Xbox Wireless Controller".into(),
                    connected: true,
                    sharing: true,
                },
                GamepadCardItem {
                    controller_id: 1,
                    name: "8BitDo Pro 2".into(),
                    connected: false,
                    sharing: false,
                },
            ],
            injector: GamepadInjectorState::Ready,
            ..Default::default()
        }
    }

    fn populated_active_camera_state() -> CameraControllerViewState {
        CameraControllerViewState {
            status: PageLoadState::Ready,
            camera_peer: PeerCapabilityState::Allowed {
                peer_name: "Workstation".into(),
            },
            controller_peer: PeerCapabilityState::DisabledByPeer {
                peer_name: "Workstation".into(),
            },
            cameras: vec![CameraCardItem {
                device_id: "/dev/video0".into(),
                name: "Brio 4K".into(),
                max_width: 3840,
                max_height: 2160,
                max_fps: 30,
                sharing: true,
            }],
            virtual_camera: VirtualCameraState::Active {
                device_path: "/dev/video2".into(),
                card_name: "Konnext Camera".into(),
                width: 1280,
                height: 720,
                format_label: "YUYV".into(),
            },
            gamepads: vec![],
            injector: GamepadInjectorState::Ready,
            ..Default::default()
        }
    }

    #[test]
    fn view_renders_every_state_across_all_eight_native_palettes_with_wcag_aa() {
        let states = sample_states();
        for tokens in all_profiles() {
            assert!(wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5);
            assert!(wcag_contrast(tokens.text_muted, tokens.card_bg) >= 4.5);
            assert!(wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5);
            for state in &states {
                let _element = view(state, tokens, dummy_map);
            }
        }
    }
}
