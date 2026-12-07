use iced::widget::{column, row, scrollable, text, toggler};
use iced::{Alignment, Element, Fill, Task};
use konnext_core::engine::{EngineCommand, EngineSnapshot};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::phase4::{DaemonMode, DeckPreset};

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{badge, page_header, primary_btn, secondary_btn, section_card, settings_row};

#[derive(Debug, Clone)]
pub enum Phase4Msg {
    SetDaemonMode(DaemonMode),
    ToggleAcrossDevicesNotifs(bool),
    ToggleProximityLock(bool),
    ToggleBiometricUnlock(bool),
    ToggleAirPlayReceiver(bool),
    ToggleSmbShare(bool),
    ToggleIpaAutoRefresh(bool),
    SelectDeckPreset(DeckPreset),
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct Phase4DesktopState {
    pub daemon_mode: DaemonMode,
    pub across_devices_notifications: bool,
    pub proximity_lock_enabled: bool,
    pub proximity_rssi_threshold_dbm: i16,
    pub proximity_grace_secs: u16,
    pub biometric_unlock_enabled: bool,
    pub airplay_receiver_enabled: bool,
    pub smb_share_enabled: bool,
    pub ipa_auto_refresh_enabled: bool,
    pub active_deck_preset: DeckPreset,
}

impl Phase4DesktopState {
    #[must_use]
    pub const fn from_snapshot(snap: &EngineSnapshot) -> Self {
        Self {
            daemon_mode: snap.config.daemon_mode,
            across_devices_notifications: snap.config.across_devices_notifications,
            proximity_lock_enabled: snap.config.proximity_lock_enabled,
            proximity_rssi_threshold_dbm: snap.config.proximity_rssi_threshold_dbm,
            proximity_grace_secs: snap.config.proximity_grace_secs,
            biometric_unlock_enabled: snap.config.biometric_unlock_enabled,
            airplay_receiver_enabled: snap.config.airplay_receiver_enabled,
            smb_share_enabled: snap.config.smb_share_enabled,
            ipa_auto_refresh_enabled: snap.config.ipa_auto_refresh_enabled,
            active_deck_preset: DeckPreset::Media,
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
pub fn update_phase4(app: &mut KonnextApp, msg: Phase4Msg) -> Task<Message> {
    let mut persist = true;
    match msg {
        Phase4Msg::SetDaemonMode(mode) => {
            app.phase4.daemon_mode = mode;
            app.config.daemon_mode = mode;
        }
        Phase4Msg::ToggleAcrossDevicesNotifs(on) => {
            app.phase4.across_devices_notifications = on;
            app.config.across_devices_notifications = on;
        }
        Phase4Msg::ToggleProximityLock(on) => {
            app.phase4.proximity_lock_enabled = on;
            app.config.proximity_lock_enabled = on;
        }
        Phase4Msg::ToggleBiometricUnlock(on) => {
            app.phase4.biometric_unlock_enabled = on;
            app.config.biometric_unlock_enabled = on;
        }
        Phase4Msg::ToggleAirPlayReceiver(on) => {
            app.phase4.airplay_receiver_enabled = on;
            app.config.airplay_receiver_enabled = on;
        }
        Phase4Msg::ToggleSmbShare(on) => {
            app.phase4.smb_share_enabled = on;
            app.config.smb_share_enabled = on;
        }
        Phase4Msg::ToggleIpaAutoRefresh(on) => {
            app.phase4.ipa_auto_refresh_enabled = on;
            app.config.ipa_auto_refresh_enabled = on;
        }
        Phase4Msg::SelectDeckPreset(preset) => {
            app.phase4.active_deck_preset = preset;
            persist = false;
        }
    }
    if persist {
        let _ = app
            .engine
            .send(EngineCommand::SaveConfig(Box::new(app.config.clone())));
    }
    Task::none()
}

#[must_use]
pub fn render_phase4_page(
    app: &KonnextApp,
    tokens: ThemeTokens,
    page: Page,
) -> Element<'_, Message> {
    let locale = app.locale();
    match page {
        Page::MultiDevice => render_multi_device(app, tokens, locale),
        Page::Deck => render_deck(app, tokens, locale),
        Page::ReZume => render_rezume(app, tokens, locale),
        Page::LoginAdmin => render_login_admin(app, tokens, locale),
        Page::PhoneUnlock => render_phone_unlock(app, tokens, locale),
        Page::AirPlaySmb => render_airplay_smb(app, tokens, locale),
        Page::KonnextIphone => render_konnext_iphone(app, tokens, locale),
        other => page_header(tokens, other.localized_label(locale), ""),
    }
}

fn render_multi_device(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavMultiDevice),
        t(locale, TextKey::SubMultiDevice),
    );
    let peer_count = app.connected.len();
    let mesh_card = section_card(
        tokens,
        Some(t(locale, TextKey::MultiDeviceMeshSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::MultiDeviceScreenMapSection),
                t(locale, TextKey::ModDescMultiDevice),
                badge(tokens, format!("{peer_count}/10"), tokens.accent),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::MultiDeviceAcrossDevicesNotifs),
                t(locale, TextKey::MultiDeviceMatrixSection),
                toggler(app.phase4.across_devices_notifications)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleAcrossDevicesNotifs(v))),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::MultiDeviceManagersSection),
                t(locale, TextKey::Ready),
                badge(tokens, t(locale, TextKey::Active), tokens.success),
            ),
        ],
    );
    scrollable(column![header, mesh_card].spacing(14))
        .height(Fill)
        .into()
}

fn render_deck(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavDeck),
        t(locale, TextKey::SubDeck),
    );
    let preset_row = row![
        preset_button(
            app,
            tokens,
            DeckPreset::Media,
            t(locale, TextKey::DeckPresetMedia)
        ),
        preset_button(
            app,
            tokens,
            DeckPreset::Dev,
            t(locale, TextKey::DeckPresetDev)
        ),
        preset_button(
            app,
            tokens,
            DeckPreset::Gaming,
            t(locale, TextKey::DeckPresetGaming)
        ),
        preset_button(
            app,
            tokens,
            DeckPreset::Streaming,
            t(locale, TextKey::DeckPresetStreaming),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let deck_card = section_card(
        tokens,
        Some(t(locale, TextKey::DeckPresetsSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::DeckLayoutSpacesSection),
                t(locale, TextKey::ModDescDeck),
                preset_row,
            ),
            settings_row(
                tokens,
                t(locale, TextKey::DeckTelemetrySection),
                t(locale, TextKey::Ready),
                badge(tokens, t(locale, TextKey::Ready), tokens.accent),
            ),
        ],
    );
    scrollable(column![header, deck_card].spacing(14))
        .height(Fill)
        .into()
}

fn preset_button(
    app: &KonnextApp,
    tokens: ThemeTokens,
    preset: DeckPreset,
    label: &str,
) -> Element<'static, Message> {
    let msg = Some(Message::Phase4(Phase4Msg::SelectDeckPreset(preset)));
    if app.phase4.active_deck_preset == preset {
        primary_btn(tokens, label, msg)
    } else {
        secondary_btn(tokens, label, msg)
    }
}

fn render_rezume(_app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavReZume),
        t(locale, TextKey::SubReZume),
    );
    let rezume_card = section_card(
        tokens,
        Some(t(locale, TextKey::ReZumeActiveHandoffsSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::ReZumeLiveEditSection),
                t(locale, TextKey::ModDescReZume),
                badge(tokens, t(locale, TextKey::Ready), tokens.accent),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::ReZumeWindowChooserSection),
                t(locale, TextKey::SubReZume),
                badge(tokens, t(locale, TextKey::Active), tokens.success),
            ),
        ],
    );
    scrollable(column![header, rezume_card].spacing(14))
        .height(Fill)
        .into()
}

fn render_login_admin(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavLoginAdmin),
        t(locale, TextKey::SubLoginAdmin),
    );
    let modes_row = row![
        daemon_mode_button(
            app,
            tokens,
            DaemonMode::Off,
            t(locale, TextKey::LoginAdminDaemonOff),
        ),
        daemon_mode_button(
            app,
            tokens,
            DaemonMode::Simple,
            t(locale, TextKey::LoginAdminDaemonSimple),
        ),
        daemon_mode_button(
            app,
            tokens,
            DaemonMode::SystemWide,
            t(locale, TextKey::LoginAdminDaemonSystemWide),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let daemon_card = section_card(
        tokens,
        Some(t(locale, TextKey::LoginAdminDaemonModeSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::LoginAdminDaemonModeSection),
                t(locale, TextKey::ModDescLoginAdmin),
                modes_row,
            ),
            settings_row(
                tokens,
                t(locale, TextKey::LoginAdminPortableSection),
                t(locale, TextKey::SubLoginAdmin),
                text(konnext_proto::APP_ID)
                    .size(12)
                    .color(tokens.text_muted),
            ),
        ],
    );
    scrollable(column![header, daemon_card].spacing(14))
        .height(Fill)
        .into()
}

fn daemon_mode_button(
    app: &KonnextApp,
    tokens: ThemeTokens,
    mode: DaemonMode,
    label: &str,
) -> Element<'static, Message> {
    let msg = Some(Message::Phase4(Phase4Msg::SetDaemonMode(mode)));
    if app.phase4.daemon_mode == mode {
        primary_btn(tokens, label, msg)
    } else {
        secondary_btn(tokens, label, msg)
    }
}

fn render_phone_unlock(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavPhoneUnlock),
        t(locale, TextKey::SubPhoneUnlock),
    );
    let unlock_card = section_card(
        tokens,
        Some(t(locale, TextKey::PhoneUnlockBiometricSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::PhoneUnlockBiometricSection),
                t(locale, TextKey::ModDescPhoneUnlock),
                toggler(app.phase4.biometric_unlock_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleBiometricUnlock(v))),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::PhoneUnlockProximitySection),
                format!(
                    "{} dBm / {} s",
                    app.phase4.proximity_rssi_threshold_dbm, app.phase4.proximity_grace_secs
                ),
                toggler(app.phase4.proximity_lock_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleProximityLock(v))),
            ),
        ],
    );
    scrollable(column![header, unlock_card].spacing(14))
        .height(Fill)
        .into()
}

fn render_airplay_smb(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavAirPlaySmb),
        t(locale, TextKey::SubAirPlaySmb),
    );
    let card_el = section_card(
        tokens,
        Some(t(locale, TextKey::NavAirPlaySmb)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::AirPlayReceiverSection),
                t(locale, TextKey::ModDescAirPlaySmb),
                toggler(app.phase4.airplay_receiver_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleAirPlayReceiver(v))),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::SmbShareSection),
                t(locale, TextKey::SubAirPlaySmb),
                toggler(app.phase4.smb_share_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleSmbShare(v))),
            ),
        ],
    );
    scrollable(column![header, card_el].spacing(14))
        .height(Fill)
        .into()
}

fn render_konnext_iphone(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavKonnextIphone),
        t(locale, TextKey::SubKonnextIphone),
    );
    let iphone_card = section_card(
        tokens,
        Some(t(locale, TextKey::KonnextIphoneUsbSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::KonnextIphoneIpaSection),
                t(locale, TextKey::ModDescKonnextIphone),
                badge(tokens, t(locale, TextKey::Ready), tokens.accent),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::KonnextIphoneAutoRefresh),
                t(locale, TextKey::SubKonnextIphone),
                toggler(app.phase4.ipa_auto_refresh_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleIpaAutoRefresh(v))),
            ),
        ],
    );
    scrollable(column![header, iphone_card].spacing(14))
        .height(Fill)
        .into()
}
