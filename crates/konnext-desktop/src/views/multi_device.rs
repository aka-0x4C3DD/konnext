//! `Multi-device` (`Mesh`) desktop view: 10-peer mesh coordinator, interactive
//! Share Screen Map, Who Shares What capability matrix, cross-device
//! notifications with echo-loop deduplication, Mesh Managers, and Wake-on-LAN.

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Geometry, Path, Stroke};
use iced::widget::{Space, column, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Element, Fill, Point, Rectangle, Renderer, Size, Theme};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::Capability;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::ScreenEdge;
use konnext_proto::phase4::MAX_MESH_PEERS;

use crate::app_phase4::{
    MeshStreamKind, P4Key, Phase4Msg, empty_state_card, p4_t, phase4_state_banners, short_fp_hex,
};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

struct MeshScreenMapCanvas<'a> {
    app: &'a KonnextApp,
    tokens: ThemeTokens,
}

impl canvas::Program<Message> for MeshScreenMapCanvas<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let bg_rect = Path::rectangle(Point::ORIGIN, bounds.size());
        frame.fill(&bg_rect, self.tokens.window_bg);
        frame.stroke(
            &bg_rect,
            Stroke::default()
                .with_width(1.0)
                .with_color(self.tokens.border_color),
        );

        let center = frame.center();
        let desk_size = Size::new(148.0, 74.0);
        let desk_tl = Point::new(
            center.x - desk_size.width / 2.0,
            center.y - desk_size.height / 2.0,
        );
        let desk_rect = Path::rounded_rectangle(desk_tl, desk_size, 8.0.into());
        frame.fill(&desk_rect, self.tokens.primary_btn_bg);
        let res_label = self.app.local_monitors.first().map_or_else(
            || "1920x1080".to_string(),
            |m| format!("{}x{}", m.width, m.height),
        );
        frame.fill_text(canvas::Text {
            content: format!("{}\n{}", self.app.config.device_name, res_label),
            position: Point::new(desk_tl.x + 12.0, desk_tl.y + 18.0),
            color: self.tokens.primary_btn_text,
            size: 12.0.into(),
            ..canvas::Text::default()
        });

        for (idx, placement) in self
            .app
            .phase4
            .mesh_placements
            .iter()
            .take(MAX_MESH_PEERS)
            .enumerate()
        {
            let pos = placement_point(
                desk_tl,
                desk_size,
                placement.docked_edge.unwrap_or(ScreenEdge::Right),
                idx,
            );
            let node_size = Size::new(132.0, 58.0);
            let clamped = Point::new(
                pos.x
                    .clamp(10.0, (bounds.width - node_size.width - 10.0).max(10.0)),
                pos.y
                    .clamp(10.0, (bounds.height - node_size.height - 10.0).max(10.0)),
            );
            let node_rect = Path::rounded_rectangle(clamped, node_size, 6.0.into());
            let selected = self.app.phase4.mesh_selected_peer == Some(placement.peer_fp);
            let border_color = if selected {
                self.tokens.accent
            } else {
                self.tokens.border_color
            };
            frame.fill(&node_rect, self.tokens.card_bg);
            frame.stroke(
                &node_rect,
                Stroke::default()
                    .with_width(if selected { 2.0 } else { 1.0 })
                    .with_color(border_color),
            );
            let edge_lbl = placement
                .docked_edge
                .map_or("Float", |e| format_edge_short(e));
            frame.fill_text(canvas::Text {
                content: format!("{}\n[{}]", placement.label, edge_lbl),
                position: Point::new(clamped.x + 10.0, clamped.y + 12.0),
                color: self.tokens.text_primary,
                size: 11.0.into(),
                ..canvas::Text::default()
            });
        }

        vec![frame.into_geometry()]
    }
}

fn placement_point(desk_tl: Point, desk_size: Size, edge: ScreenEdge, idx: usize) -> Point {
    let shift = f32::from(u16::try_from(idx % 3).unwrap_or(0)) * 22.0;
    match edge {
        ScreenEdge::Left => Point::new(desk_tl.x - 156.0, desk_tl.y + shift - 14.0),
        ScreenEdge::Right => {
            Point::new(desk_tl.x + desk_size.width + 24.0, desk_tl.y + shift - 14.0)
        }
        ScreenEdge::Top => Point::new(desk_tl.x + shift - 16.0, desk_tl.y - 72.0),
        ScreenEdge::Bottom => Point::new(
            desk_tl.x + shift - 16.0,
            desk_tl.y + desk_size.height + 16.0,
        ),
    }
}

const fn format_edge_short(edge: ScreenEdge) -> &'static str {
    match edge {
        ScreenEdge::Left => "Left",
        ScreenEdge::Right => "Right",
        ScreenEdge::Top => "Top",
        ScreenEdge::Bottom => "Bottom",
    }
}

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavMultiDevice),
        t(locale, TextKey::SubMultiDevice),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::MultiDevice) {
        col = col.push(banner);
    }
    col = col
        .push(mesh_summary_and_map(app, tokens, locale))
        .push(who_shares_what_matrix(app, tokens, locale))
        .push(notifications_dedup_card(app, tokens, locale))
        .push(managers_and_wol_card(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn mesh_summary_and_map<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'a, Message> {
    let peer_count = app.peers.len().min(MAX_MESH_PEERS);
    let connected_count = app.connected.len();
    let slot_tint = if peer_count >= MAX_MESH_PEERS {
        tokens.warning
    } else if connected_count > 0 {
        tokens.success
    } else {
        tokens.accent
    };

    let status_bar = row![
        text(t(locale, TextKey::MultiDeviceMeshSection))
            .size(15)
            .width(Fill),
        badge(
            tokens,
            format!("{peer_count} / {MAX_MESH_PEERS} slots"),
            slot_tint
        ),
        badge(
            tokens,
            format!("{connected_count} online"),
            if connected_count > 0 {
                tokens.success
            } else {
                tokens.text_muted
            },
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if app.peers.is_empty() {
        return column![
            card(tokens, status_bar),
            empty_state_card(
                tokens,
                t(locale, TextKey::NoPeers),
                p4_t(locale, P4Key::NoPairedMeshPeers),
                t(locale, TextKey::NavConnection),
                Message::Navigate(Page::Connection),
            ),
        ]
        .spacing(12)
        .into();
    }

    let selected_fp = app
        .phase4
        .mesh_selected_peer
        .filter(|fp| app.peers.iter().any(|p| p.fingerprint == *fp))
        .or_else(|| app.peers.first().map(|p| p.fingerprint));

    let peer_pills = app.peers.iter().take(MAX_MESH_PEERS).map(|peer| {
        let is_sel = selected_fp == Some(peer.fingerprint);
        let msg = Some(Message::Phase4(Phase4Msg::SelectMeshPeer(peer.fingerprint)));
        if is_sel {
            primary_btn(tokens, peer.device_name.as_str(), msg)
        } else {
            secondary_btn(tokens, peer.device_name.as_str(), msg)
        }
    });

    let edge_controls: Element<'a, Message> = if let Some(fp) = selected_fp {
        row![
            text(t(locale, TextKey::MultiDeviceScreenMapSection))
                .size(13)
                .color(tokens.text_muted),
            edge_btn(tokens, fp, ScreenEdge::Left, "Left"),
            edge_btn(tokens, fp, ScreenEdge::Right, "Right"),
            edge_btn(tokens, fp, ScreenEdge::Top, "Top"),
            edge_btn(tokens, fp, ScreenEdge::Bottom, "Bottom"),
            secondary_btn(
                tokens,
                t(locale, TextKey::Clear),
                Some(Message::Phase4(Phase4Msg::RemoveMeshPeerPlacement(fp))),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap()
        .into()
    } else {
        Space::new().height(0).into()
    };

    card(
        tokens,
        column![
            status_bar,
            Canvas::new(MeshScreenMapCanvas { app, tokens })
                .width(Fill)
                .height(210),
            row(peer_pills).spacing(8).wrap(),
            edge_controls,
        ]
        .spacing(10),
    )
}

fn edge_btn(
    tokens: ThemeTokens,
    peer_fp: CertFingerprint,
    edge: ScreenEdge,
    label: &str,
) -> Element<'static, Message> {
    secondary_btn(
        tokens,
        label,
        Some(Message::Phase4(Phase4Msg::SetMeshPeerEdge {
            peer_fp,
            edge,
        })),
    )
}

fn who_shares_what_matrix<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'a, Message> {
    if app.peers.is_empty() {
        return section_card(
            tokens,
            Some(t(locale, TextKey::MultiDeviceMatrixSection)),
            vec![
                text(p4_t(locale, P4Key::NoPairedMeshPeers))
                    .size(13)
                    .color(tokens.text_muted)
                    .into(),
            ],
        );
    }

    let rows: Vec<Element<'a, Message>> = app
        .peers
        .iter()
        .take(MAX_MESH_PEERS)
        .map(|peer| {
            let fp = peer.fingerprint;
            let online = app.connected.contains(&fp);
            let cell = app
                .phase4
                .mesh_share_cells
                .iter()
                .find(|c| c.target_fp == fp);
            let screen_on = cell.is_some_and(|c| c.sharing_screen);
            let audio_on = cell.is_some_and(|c| c.sharing_audio);
            let cam_on = cell.is_some_and(|c| c.sharing_camera);

            let cap_row = row![
                cap_toggle_btn(tokens, fp, Capability::Kvm, "KVM", peer.granted_caps),
                cap_toggle_btn(tokens, fp, Capability::Clipboard, "Clip", peer.granted_caps),
                cap_toggle_btn(tokens, fp, Capability::Files, "Files", peer.granted_caps),
                cap_toggle_btn(tokens, fp, Capability::Power, "Power", peer.granted_caps),
                stream_toggle_btn(tokens, fp, MeshStreamKind::Screen, "Screen", screen_on),
                stream_toggle_btn(tokens, fp, MeshStreamKind::Audio, "Audio", audio_on),
                stream_toggle_btn(tokens, fp, MeshStreamKind::Camera, "Cam", cam_on),
            ]
            .spacing(6)
            .wrap();

            column![
                row![
                    text(peer.device_name.as_str()).size(14).width(Fill),
                    badge(
                        tokens,
                        if online {
                            t(locale, TextKey::Connected)
                        } else {
                            t(locale, TextKey::Offline)
                        },
                        if online {
                            tokens.success
                        } else {
                            tokens.text_muted
                        },
                    ),
                ]
                .align_y(Alignment::Center),
                cap_row,
            ]
            .spacing(8)
            .into()
        })
        .collect();

    section_card(
        tokens,
        Some(t(locale, TextKey::MultiDeviceMatrixSection)),
        rows,
    )
}

fn cap_toggle_btn(
    tokens: ThemeTokens,
    fp: CertFingerprint,
    cap: Capability,
    label: &str,
    caps: konnext_proto::CapabilitySet,
) -> Element<'static, Message> {
    let has = caps.contains(cap);
    let msg = Some(Message::TogglePeerCap(fp, cap, !has));
    if has {
        primary_btn(tokens, label, msg)
    } else {
        secondary_btn(tokens, label, msg)
    }
}

fn stream_toggle_btn(
    tokens: ThemeTokens,
    target_fp: CertFingerprint,
    kind: MeshStreamKind,
    label: &str,
    active: bool,
) -> Element<'static, Message> {
    let msg = Some(Message::Phase4(Phase4Msg::ToggleMeshShareStream {
        target_fp,
        kind,
    }));
    if active {
        primary_btn(tokens, format!("{label}: On"), msg)
    } else {
        secondary_btn(tokens, label, msg)
    }
}

fn notifications_dedup_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    section_card(
        tokens,
        Some(t(locale, TextKey::NavNotifications)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::MultiDeviceAcrossDevicesNotifs),
                t(locale, TextKey::ModDescMultiDevice),
                toggler(app.phase4.across_devices_notifications)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleAcrossDevicesNotifs(v))),
            ),
            settings_row(
                tokens,
                p4_t(locale, P4Key::DedupCounterTitle),
                "Filters duplicate (origin_fp, seq) packets with hop_count <= 10 across mesh peers.",
                row![
                    badge(
                        tokens,
                        format!("{} deduped", app.phase4.mesh_dedup_count),
                        tokens.accent,
                    ),
                    secondary_btn(
                        tokens,
                        p4_t(locale, P4Key::ResetCounter),
                        Some(Message::Phase4(Phase4Msg::ResetMeshDedupCounter)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
        ],
    )
}

fn managers_and_wol_card<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    let any_power = app
        .peers
        .iter()
        .any(|p| p.granted_caps.contains(Capability::Power));
    if !app.peers.is_empty() && !any_power {
        rows.push(
            row![
                badge(tokens, "Power ACL", tokens.warning),
                Space::new().width(8),
                text(t(locale, TextKey::RequiresPowerCap))
                    .size(12)
                    .color(tokens.warning)
                    .width(Fill),
            ]
            .align_y(Alignment::Center)
            .into(),
        );
    }

    for peer in app.peers.iter().take(MAX_MESH_PEERS) {
        let fp = peer.fingerprint;
        let is_mgr = app.phase4.mesh_managers.contains(&fp);
        let btn = if is_mgr {
            secondary_btn(
                tokens,
                p4_t(locale, P4Key::RevokeManager),
                Some(Message::Phase4(Phase4Msg::ToggleMeshManager {
                    peer_fp: fp,
                    approved: false,
                })),
            )
        } else {
            primary_btn(
                tokens,
                p4_t(locale, P4Key::ApproveManager),
                Some(Message::Phase4(Phase4Msg::ToggleMeshManager {
                    peer_fp: fp,
                    approved: true,
                })),
            )
        };
        rows.push(settings_row(
            tokens,
            peer.device_name.as_str(),
            format!("Ed25519 fingerprint: {}", short_fp_hex(fp)),
            row![
                badge(
                    tokens,
                    if is_mgr { "Manager" } else { "Peer" },
                    if is_mgr {
                        tokens.success
                    } else {
                        tokens.text_muted
                    },
                ),
                btn,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ));
    }

    rows.push(
        column![
            text(p4_t(locale, P4Key::WolTargetMac)).size(14),
            row![
                text_input("00:11:22:33:44:55", &app.phase4.wol_mac_draft)
                    .on_input(|s| Message::Phase4(Phase4Msg::WolMacChanged(s)))
                    .width(180),
                text_input("Workstation name", &app.phase4.wol_name_draft)
                    .on_input(|s| Message::Phase4(Phase4Msg::WolNameChanged(s)))
                    .width(150),
                text_input("9", &app.phase4.wol_port_draft)
                    .on_input(|s| Message::Phase4(Phase4Msg::WolPortChanged(s)))
                    .width(64),
                primary_btn(
                    tokens,
                    p4_t(locale, P4Key::SendWolPacket),
                    Some(Message::Phase4(Phase4Msg::SendWakeOnLan)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .wrap(),
        ]
        .spacing(8)
        .into(),
    );

    section_card(
        tokens,
        Some(t(locale, TextKey::MultiDeviceManagersSection)),
        rows,
    )
}
