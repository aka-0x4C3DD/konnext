use iced::widget::{Space, column, pick_list, row, scrollable, text, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_core::phone_modules::{PhoneSessionState, SUPPORTED_USB_ISO_LAYOUTS, is_phone_os};
use konnext_proto::Capability;

use crate::state::{KonnextApp, Message, Page, PhoneMsg};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavPhoneScreen),
        t(locale, TextKey::SubPhoneScreen),
    );

    let Some(peer) = app.active_peer().filter(|p| is_phone_os(p.os)) else {
        return scrollable(
            column![
                header,
                card(
                    tokens,
                    column![
                        text(t(locale, TextKey::PhoneNoPeerBanner))
                            .size(14)
                            .color(tokens.text_muted),
                        secondary_btn(
                            tokens,
                            t(locale, TextKey::NavConnection),
                            Some(Message::Navigate(Page::Connection)),
                        ),
                    ]
                    .spacing(10),
                ),
            ]
            .spacing(14),
        )
        .height(Fill)
        .into();
    };

    let has_screen = peer.granted_caps.contains(Capability::Screen);
    let has_kvm = peer.granted_caps.contains(Capability::Kvm);
    let session = app.phone.session(peer.fingerprint);
    let mut content = column![header].spacing(14);
    if !has_screen || !has_kvm {
        content = content.push(card(
            tokens,
            row![
                badge(tokens, "Screen / KVM", tokens.danger),
                Space::new().width(8),
                text(t(locale, TextKey::MsgPermissionMissing))
                    .size(13)
                    .color(tokens.danger)
                    .width(Fill),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::NavConnection),
                    Some(Message::Navigate(Page::Connection)),
                ),
            ]
            .align_y(Alignment::Center),
        ));
    }

    content = content
        .push(stream_controls_section(tokens, locale, session, has_screen))
        .push(pinch_zoom_touchpad_section(
            tokens, locale, session, has_kvm,
        ));
    if let Some(quick) = phone_quick_controls_section(app, tokens) {
        content = content.push(quick);
    }

    scrollable(content).height(Fill).into()
}

fn stream_controls_section(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&PhoneSessionState>,
    has_screen: bool,
) -> Element<'_, Message> {
    let streaming = session.is_some_and(|s| s.screen_streaming);
    let toggle_label = if streaming {
        t(locale, TextKey::PhoneScreenMirrorStop)
    } else {
        t(locale, TextKey::PhoneScreenMirrorStart)
    };
    let toggle_btn = if streaming {
        secondary_btn(
            tokens,
            toggle_label,
            has_screen.then_some(Message::Phone(PhoneMsg::ToggleScreenStream(false))),
        )
    } else {
        primary_btn(
            tokens,
            toggle_label,
            has_screen.then_some(Message::Phone(PhoneMsg::ToggleScreenStream(true))),
        )
    };
    section_card(
        tokens,
        Some(t(locale, TextKey::NavPhoneScreen)),
        vec![settings_row(
            tokens,
            "H.264 / Hardware Display Stream",
            if streaming {
                "Active phone mirror stream running"
            } else {
                "Start low-latency mobile screen stream"
            },
            row![
                badge(
                    tokens,
                    if streaming { "LIVE" } else { "IDLE" },
                    if streaming {
                        tokens.success
                    } else {
                        tokens.text_muted
                    },
                ),
                toggle_btn,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )],
    )
}

fn pinch_zoom_touchpad_section(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&PhoneSessionState>,
    has_kvm: bool,
) -> Element<'_, Message> {
    let pz = session.map_or_default(|s| s.pinch_zoom);
    let zoom_bar = row![
        badge(tokens, format!("{:.2}x", pz.zoom), tokens.accent),
        badge(
            tokens,
            format!("Pan ({:.2}, {:.2})", pz.pan_x, pz.pan_y),
            tokens.text_muted,
        ),
        Space::new().width(Fill),
        secondary_btn(
            tokens,
            t(locale, TextKey::PhoneScreenZoomOut),
            has_kvm.then_some(Message::Phone(PhoneMsg::ZoomOut)),
        ),
        primary_btn(
            tokens,
            t(locale, TextKey::PhoneScreenZoomIn),
            has_kvm.then_some(Message::Phone(PhoneMsg::ZoomIn)),
        ),
        secondary_btn(
            tokens,
            t(locale, TextKey::PhoneScreenZoomReset),
            has_kvm.then_some(Message::Phone(PhoneMsg::ResetZoom)),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let touch_controls = row![
        primary_btn(
            tokens,
            t(locale, TextKey::PhoneScreenTap),
            has_kvm.then_some(Message::Phone(PhoneMsg::TouchTap {
                x_norm: 0.5,
                y_norm: 0.5,
            })),
        ),
        secondary_btn(
            tokens,
            t(locale, TextKey::PhoneScreenLongPress),
            has_kvm.then_some(Message::Phone(PhoneMsg::TouchLongPress {
                x_norm: 0.5,
                y_norm: 0.5,
            })),
        ),
        secondary_btn(
            tokens,
            "←",
            has_kvm.then_some(Message::Phone(PhoneMsg::TouchPan {
                dx_norm: -0.1,
                dy_norm: 0.0,
            })),
        ),
        secondary_btn(
            tokens,
            "→",
            has_kvm.then_some(Message::Phone(PhoneMsg::TouchPan {
                dx_norm: 0.1,
                dy_norm: 0.0,
            })),
        ),
        secondary_btn(
            tokens,
            "↑",
            has_kvm.then_some(Message::Phone(PhoneMsg::TouchPan {
                dx_norm: 0.0,
                dy_norm: -0.1,
            })),
        ),
        secondary_btn(
            tokens,
            "↓",
            has_kvm.then_some(Message::Phone(PhoneMsg::TouchPan {
                dx_norm: 0.0,
                dy_norm: 0.1,
            })),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneScreenTouchpadSection)),
        vec![zoom_bar.into(), touch_controls.into()],
    )
}

#[must_use]
pub fn phone_quick_controls_section(
    app: &KonnextApp,
    tokens: ThemeTokens,
) -> Option<Element<'_, Message>> {
    let peer = app.active_peer().filter(|p| is_phone_os(p.os))?;
    let locale = app.locale();
    let session = app.phone.session(peer.fingerprint);
    let can_phonenet = peer.granted_caps.contains(Capability::PhoneNet);
    let net_status = session.map(|s| s.phonenet_status);
    let net_active = net_status.is_some_and(|s| s.active);
    let p2p_ready = session
        .and_then(|s| s.profile.as_ref())
        .is_some_and(|p| p.phone_to_phone_ready);

    let net_badge = if net_active {
        badge(tokens, t(locale, TextKey::PhoneNetActive), tokens.success)
    } else {
        badge(
            tokens,
            t(locale, TextKey::PhoneNetInactive),
            tokens.text_muted,
        )
    };
    let stats_line = match (net_status, session.and_then(|s| s.phonenet_proxy_addr)) {
        (Some(st), Some(addr)) => format!(
            "SOCKS5/HTTP {addr} • {} tunnels • TX {} B / RX {} B",
            st.active_tunnels, st.bytes_tx, st.bytes_rx
        ),
        (Some(st), None) => format!(
            "{} tunnels • TX {} B / RX {} B",
            st.active_tunnels, st.bytes_tx, st.bytes_rx
        ),
        (None, Some(addr)) => format!("SOCKS5/HTTP {addr}"),
        (None, None) => t(locale, TextKey::CapabilityPhoneNet).to_string(),
    };

    let mut net_trailing = row![net_badge].spacing(8).align_y(Alignment::Center);
    if p2p_ready {
        net_trailing = net_trailing.push(badge(
            tokens,
            t(locale, TextKey::PhoneToPhoneReady),
            tokens.accent,
        ));
    }
    net_trailing =
        net_trailing.push(toggler(net_active).on_toggle_maybe(
            can_phonenet.then_some(|v| Message::Phone(PhoneMsg::TogglePhoneNet(v))),
        ));

    let layout_choices: Vec<String> = SUPPORTED_USB_ISO_LAYOUTS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let current_layout = session.map_or_else(
        || app.config.usb_keyboard_iso_layout.clone(),
        |s| s.usb_iso_layout.clone(),
    );
    let layout_picker = pick_list(layout_choices, Some(current_layout), |val| {
        Message::Phone(PhoneMsg::SelectUsbIsoLayout(val))
    });

    Some(section_card(
        tokens,
        Some(t(locale, TextKey::PhoneNetSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::PhoneNetToggle),
                stats_line,
                net_trailing,
            ),
            settings_row(
                tokens,
                t(locale, TextKey::UsbKeyboardLayoutLabel),
                "ISO physical keymap for Android/iOS hardware keyboard input",
                layout_picker,
            ),
        ],
    ))
}
