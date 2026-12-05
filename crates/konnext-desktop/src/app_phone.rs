use std::path::PathBuf;

use iced::widget::{Space, column, row, text};
use iced::{Alignment, Element, Fill, Task, window};
use konnext_core::engine::{EngineCommand, EngineEvent};
use konnext_core::i18n::{TextKey, t};
use konnext_core::phone_modules::{is_phone_os, is_supported_usb_iso_layout};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::mobile::{
    CallActionCommand, CallState, CallStateEvent, LaunchPhoneAppCommand, MessagingAppReply,
    PhoneTouchEvent, SendSmsCommand, WirelessDebugPairSpec,
};
use konnext_proto::screen::{FrameFormat, ScreenSource, ScreenStreamStart};
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

use crate::app::close_matching_windows;
use crate::state::{KonnextApp, Message, PhoneMsg, WindowKind};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, primary_btn, secondary_btn};

pub(crate) fn apply_phone_engine_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<Task<Message>, Box<EngineEvent>> {
    match event {
        EngineEvent::MobileProfileUpdated { peer_fp, profile } => {
            app.phone.session_mut(peer_fp).profile = Some(profile);
            Ok(Task::none())
        }
        EngineEvent::SmsThreadsUpdated { peer_fp, threads } => {
            if app.phone.selected_sms_thread.is_none()
                && let Some(first) = threads.first()
            {
                app.phone.selected_sms_thread = Some(first.thread_id.clone());
            }
            app.phone.session_mut(peer_fp).sms_threads = threads;
            Ok(Task::none())
        }
        EngineEvent::SmsMessagesUpdated { peer_fp, messages } => {
            let st = app.phone.session_mut(peer_fp);
            for msg in messages {
                st.sms_messages.retain(|m| m.message_id != msg.message_id);
                st.sms_messages.push(msg);
            }
            Ok(Task::none())
        }
        EngineEvent::MessagingAppReplyQueued { peer_fp, reply } => {
            app.phone
                .session_mut(peer_fp)
                .pending_messaging_replies
                .push(reply);
            app.banner = Some((false, "Messaging reply queued for phone".to_string()));
            Ok(Task::none())
        }
        EngineEvent::CallLogsUpdated { peer_fp, logs } => {
            app.phone.session_mut(peer_fp).call_logs = logs;
            Ok(Task::none())
        }
        EngineEvent::PhoneCallStateUpdated {
            peer_fp,
            event,
            media_auto_paused,
        } => {
            let st = app.phone.session_mut(peer_fp);
            st.bluetooth_hfp_active = event.bluetooth_hfp_active;
            st.media_auto_paused = media_auto_paused;
            st.active_call = Some(event);
            Ok(Task::none())
        }
        EngineEvent::PhonePeerTeardown {
            peer_fp,
            revoked_caps,
        } => {
            let remaining = if revoked_caps == CapabilitySet::empty() {
                CapabilitySet::empty()
            } else {
                app.peers
                    .iter()
                    .find(|p| p.fingerprint == peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps)
            };
            app.phone.session_mut(peer_fp).teardown_caps(remaining);
            if !remaining.contains(Capability::Screen) {
                return Ok(close_matching_windows(app, |k| {
                    matches!(k, WindowKind::PhoneApp { .. })
                }));
            }
            Ok(Task::none())
        }
        other => apply_phone_media_apps_event(app, other),
    }
}

fn apply_phone_media_apps_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<Task<Message>, Box<EngineEvent>> {
    match event {
        EngineEvent::PhotoGalleryUpdated { peer_fp, page } => {
            let st = app.phone.session_mut(peer_fp);
            for item in page.items {
                st.photos.retain(|p| p.id != item.id);
                st.photos.push(item);
            }
            Ok(Task::none())
        }
        EngineEvent::PhotoThumbnailReady {
            peer_fp,
            photo_id,
            bytes,
        } => {
            app.phone
                .session_mut(peer_fp)
                .photo_thumbnails
                .insert(photo_id, bytes);
            Ok(Task::none())
        }
        EngineEvent::PhotoBackupUpdated {
            peer_fp,
            root,
            synced_count,
            pending_count,
        } => {
            if let Some(dir) = root {
                app.phone.photo_backup_dir = Some(dir);
            }
            app.phone.photo_backup_synced = synced_count;
            app.phone.photo_backup_pending = pending_count;
            if let Some(fp) = peer_fp {
                let st = app.phone.session_mut(fp);
                st.backup_synced_count = synced_count;
                st.backup_pending_count = pending_count;
            }
            Ok(Task::none())
        }
        EngineEvent::PhoneStorageUpdated { peer_fp, summary } => {
            app.phone.session_mut(peer_fp).storage = Some(summary);
            Ok(Task::none())
        }
        EngineEvent::PhoneTouchSent { .. } => Ok(Task::none()),
        EngineEvent::PhoneAppsUpdated { peer_fp, apps } => {
            app.phone.session_mut(peer_fp).apps = apps;
            Ok(Task::none())
        }
        EngineEvent::PhoneAppLaunched { peer_fp, cmd } => {
            app.phone
                .session_mut(peer_fp)
                .launched_app_windows
                .insert(cmd.package_name);
            Ok(Task::none())
        }
        EngineEvent::ApkPushStaged { peer_fp, offer } => {
            app.banner = Some((
                false,
                format!(
                    "APK {} ({}) staged & sent",
                    offer.package_name, offer.version_name
                ),
            ));
            app.phone.session_mut(peer_fp).staged_apk = Some(offer);
            Ok(Task::none())
        }
        EngineEvent::WirelessDebugUpdated {
            peer_fp,
            status,
            paired,
            connected,
        } => {
            let wiz = &mut app.phone.session_mut(peer_fp).wireless_debug;
            wiz.paired = paired;
            wiz.connected = connected;
            wiz.last_error = None;
            wiz.status_message = Some(status.clone());
            app.banner = Some((false, status));
            Ok(Task::none())
        }
        EngineEvent::PhoneNetStatusUpdated { peer_fp, status } => {
            app.phone.session_mut(peer_fp).phonenet_status = status;
            Ok(Task::none())
        }
        EngineEvent::PhoneNetProxyUpdated {
            peer_fp,
            local_addr,
        } => {
            app.phone.session_mut(peer_fp).phonenet_proxy_addr = local_addr;
            Ok(Task::none())
        }
        EngineEvent::PhoneQuietAutoMountUpdated { peer_fp, enabled } => {
            app.phone.session_mut(peer_fp).quiet_auto_mount = enabled;
            Ok(Task::none())
        }
        other => Err(Box::new(other)),
    }
}

pub(crate) fn handle_phone_message(app: &mut KonnextApp, msg: PhoneMsg) -> Task<Message> {
    match msg {
        PhoneMsg::SelectSmsThread(id) => app.phone.selected_sms_thread = Some(id),
        PhoneMsg::SmsRecipientChanged(s) => app.phone.sms_recipient_draft = s,
        PhoneMsg::SmsBodyChanged(s) => app.phone.sms_body_draft = s,
        PhoneMsg::MsgReplyPkgChanged(s) => app.phone.msg_reply_pkg_draft = s,
        PhoneMsg::MsgReplyKeyChanged(s) => app.phone.msg_reply_key_draft = s,
        PhoneMsg::MsgReplyBodyChanged(s) => app.phone.msg_reply_body_draft = s,
        PhoneMsg::DialNumberChanged(s) => app.phone.dial_number_draft = s,
        PhoneMsg::SelectPhotoAlbum(album) => app.phone.selected_photo_album = album,
        PhoneMsg::BackupAlbumChanged(s) => app.phone.photo_backup_album = s,
        PhoneMsg::ApkPathChanged(s) => app.phone.apk_path_draft = s,
        PhoneMsg::ApkPkgChanged(s) => app.phone.apk_pkg_draft = s,
        PhoneMsg::ApkVerChanged(s) => app.phone.apk_ver_draft = s,
        PhoneMsg::AdbHostChanged(s) => app.phone.adb_host_draft = s,
        PhoneMsg::AdbPairPortChanged(s) => app.phone.adb_pair_port_draft = s,
        PhoneMsg::AdbConnectPortChanged(s) => app.phone.adb_connect_port_draft = s,
        PhoneMsg::AdbPairCodeChanged(s) => app.phone.adb_pair_code_draft = s,
        PhoneMsg::PickPhotoBackupDir => {
            return Task::perform(konnext_platform::pick_folder(), |p| {
                Message::Phone(PhoneMsg::PhotoBackupDirPicked(p))
            });
        }
        PhoneMsg::PhotoBackupDirPicked(Some(dir)) => {
            app.phone.photo_backup_dir = Some(dir.clone());
            let _ = app
                .engine
                .send(EngineCommand::SetPhotoBackupDir { path: dir });
        }
        PhoneMsg::PhotoBackupDirPicked(None) => {}
        PhoneMsg::PickApkFile => {
            return Task::perform(konnext_platform::pick_files(), |f| {
                Message::Phone(PhoneMsg::ApkFilesPicked(f))
            });
        }
        PhoneMsg::ApkFilesPicked(files) => {
            if let Some(path) = files.into_iter().next() {
                if app.phone.apk_pkg_draft.trim().is_empty()
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    app.phone.apk_pkg_draft = format!("app.{stem}");
                }
                app.phone.apk_path_draft = path.display().to_string();
            }
        }
        PhoneMsg::AnswerCall { peer_fp, call_id } => {
            let _ = app.engine.send(EngineCommand::SendCallAction {
                peer_fp,
                action: CallActionCommand::Answer { call_id },
            });
        }
        PhoneMsg::DeclineCall { peer_fp, call_id } => {
            let _ = app.engine.send(EngineCommand::SendCallAction {
                peer_fp,
                action: CallActionCommand::Reject { call_id },
            });
        }
        PhoneMsg::HangupCall { peer_fp, call_id } => {
            let _ = app.engine.send(EngineCommand::SendCallAction {
                peer_fp,
                action: CallActionCommand::Hangup { call_id },
            });
        }
        other => return handle_peer_phone_action(app, other),
    }
    Task::none()
}

fn active_phone_fp(app: &KonnextApp) -> Option<CertFingerprint> {
    app.active_peer()
        .filter(|p| is_phone_os(p.os))
        .map(|p| p.fingerprint)
}

fn handle_peer_phone_action(app: &mut KonnextApp, msg: PhoneMsg) -> Task<Message> {
    let Some(peer_fp) = active_phone_fp(app) else {
        app.banner = Some((
            true,
            t(app.locale(), TextKey::PhoneNoPeerBanner).to_string(),
        ));
        return Task::none();
    };
    match msg {
        PhoneMsg::SendSms => send_sms_action(app, peer_fp),
        PhoneMsg::SendMessagingReply => send_messaging_reply_action(app, peer_fp),
        PhoneMsg::DialCall => {
            let num = app.phone.dial_number_draft.trim().to_string();
            if !num.is_empty() {
                let _ = app.engine.send(EngineCommand::SendCallAction {
                    peer_fp,
                    action: CallActionCommand::Dial { number: num },
                });
            }
        }
        PhoneMsg::ToggleBluetoothHfp(active) => {
            app.phone.session_mut(peer_fp).bluetooth_hfp_active = active;
            let _ = app.engine.send(EngineCommand::SendCallAction {
                peer_fp,
                action: CallActionCommand::SetBluetoothHfp(active),
            });
        }
        other => return handle_peer_media_apps_action(app, peer_fp, other),
    }
    Task::none()
}

fn handle_peer_media_apps_action(
    app: &mut KonnextApp,
    peer_fp: CertFingerprint,
    msg: PhoneMsg,
) -> Task<Message> {
    match msg {
        PhoneMsg::StartPhotoBackup => {
            let album = if app.phone.photo_backup_album.trim().is_empty() {
                "Camera".to_string()
            } else {
                app.phone.photo_backup_album.trim().to_string()
            };
            let _ = app.engine.send(EngineCommand::SetPhotoBackupAlbums {
                albums: vec![album.clone()],
            });
            let _ = app
                .engine
                .send(EngineCommand::StartPhotoBackup { peer_fp, album });
        }
        PhoneMsg::ToggleQuietAutoMount(on) => {
            app.phone.session_mut(peer_fp).quiet_auto_mount = on;
            let _ = app.engine.send(EngineCommand::SetPhoneQuietAutoMount {
                peer_fp,
                enabled: on,
            });
        }
        PhoneMsg::ZoomIn => adjust_pinch_zoom(app, peer_fp, Some(1.5), false),
        PhoneMsg::ZoomOut => adjust_pinch_zoom(app, peer_fp, Some(0.8), false),
        PhoneMsg::ResetZoom => adjust_pinch_zoom(app, peer_fp, None, true),
        PhoneMsg::TouchTap { x_norm, y_norm } => {
            send_touch_point(app, peer_fp, x_norm, y_norm, false);
        }
        PhoneMsg::TouchLongPress { x_norm, y_norm } => {
            send_touch_point(app, peer_fp, x_norm, y_norm, true);
        }
        PhoneMsg::TouchPan { dx_norm, dy_norm } => {
            let st = app.phone.session_mut(peer_fp);
            st.pinch_zoom.pan_by(dx_norm, dy_norm);
            let event = st.pinch_zoom.to_pinch_event(
                (0.5 + st.pinch_zoom.pan_x).clamp(0.0, 1.0),
                (0.5 + st.pinch_zoom.pan_y).clamp(0.0, 1.0),
                0.0,
            );
            let _ = app
                .engine
                .send(EngineCommand::PhoneScreenTouch { peer_fp, event });
        }
        PhoneMsg::ToggleScreenStream(on) => toggle_phone_stream(app, peer_fp, on),
        PhoneMsg::LaunchApp {
            package_name,
            display_name,
            pop_out,
        } => {
            return launch_phone_app(app, peer_fp, package_name, display_name, pop_out);
        }
        PhoneMsg::PushApk => push_apk_action(app, peer_fp),
        PhoneMsg::PairWirelessDebug => pair_adb_action(app, peer_fp),
        PhoneMsg::ConnectWirelessDebug => connect_adb_action(app, peer_fp),
        PhoneMsg::TogglePhoneNet(enabled) => {
            let _ = app
                .engine
                .send(EngineCommand::SetPhoneNetEnabled { peer_fp, enabled });
        }
        PhoneMsg::SelectUsbIsoLayout(layout) if is_supported_usb_iso_layout(&layout) => {
            app.config.usb_keyboard_iso_layout.clone_from(&layout);
            app.phone.session_mut(peer_fp).usb_iso_layout = layout;
            let _ = app
                .engine
                .send(EngineCommand::SaveConfig(Box::new(app.config.clone())));
        }
        _ => {}
    }
    Task::none()
}

fn send_touch_point(
    app: &mut KonnextApp,
    peer_fp: CertFingerprint,
    x_norm: f32,
    y_norm: f32,
    long_press: bool,
) {
    let (nx, ny) = app
        .phone
        .session_mut(peer_fp)
        .pinch_zoom
        .map_touch_norm(x_norm, y_norm);
    let event = if long_press {
        PhoneTouchEvent::LongPress {
            x_norm: nx,
            y_norm: ny,
        }
    } else {
        PhoneTouchEvent::Tap {
            x_norm: nx,
            y_norm: ny,
        }
    };
    let _ = app
        .engine
        .send(EngineCommand::PhoneScreenTouch { peer_fp, event });
}

fn toggle_phone_stream(app: &mut KonnextApp, peer_fp: CertFingerprint, on: bool) {
    app.phone.session_mut(peer_fp).screen_streaming = on;
    if on {
        let stream_id = app.phone.screen_stream_id.unwrap_or_else(Uuid::new_v4);
        app.phone.screen_stream_id = Some(stream_id);
        let _ = app.engine.send(EngineCommand::ScreenStartMirror {
            peer_fp,
            start: ScreenStreamStart {
                stream_id,
                source: ScreenSource::Monitor { monitor_id: 0 },
                format: FrameFormat::Png,
                max_fps: 30,
                max_width: 1920,
                max_height: 1080,
            },
        });
    } else if let Some(stream_id) = app.phone.screen_stream_id.take() {
        let _ = app
            .engine
            .send(EngineCommand::ScreenStopMirror { peer_fp, stream_id });
    }
}

fn send_sms_action(app: &mut KonnextApp, peer_fp: CertFingerprint) {
    let recipient = app.phone.sms_recipient_draft.trim().to_string();
    let body = app.phone.sms_body_draft.trim().to_string();
    if recipient.is_empty() || body.is_empty() {
        return;
    }
    let cmd = SendSmsCommand {
        request_id: Uuid::new_v4(),
        thread_id: app.phone.selected_sms_thread.clone(),
        recipient,
        body,
    };
    app.phone.sms_body_draft.clear();
    let _ = app.engine.send(EngineCommand::SendSms { peer_fp, cmd });
}

fn send_messaging_reply_action(app: &mut KonnextApp, peer_fp: CertFingerprint) {
    let package_name = app.phone.msg_reply_pkg_draft.trim().to_string();
    let notification_key = app.phone.msg_reply_key_draft.trim().to_string();
    let reply_text = app.phone.msg_reply_body_draft.trim().to_string();
    if package_name.is_empty() || notification_key.is_empty() || reply_text.is_empty() {
        return;
    }
    let reply = MessagingAppReply {
        package_name,
        notification_key,
        reply_text,
    };
    app.phone.msg_reply_body_draft.clear();
    let _ = app
        .engine
        .send(EngineCommand::SendMessagingAppReply { peer_fp, reply });
}

fn adjust_pinch_zoom(
    app: &mut KonnextApp,
    peer_fp: CertFingerprint,
    delta: Option<f32>,
    reset: bool,
) {
    let st = app.phone.session_mut(peer_fp);
    if reset {
        st.pinch_zoom.reset();
    } else if let Some(d) = delta {
        st.pinch_zoom.apply_pinch_delta(d);
    }
    let event = st.pinch_zoom.to_pinch_event(
        (0.5 + st.pinch_zoom.pan_x).clamp(0.0, 1.0),
        (0.5 + st.pinch_zoom.pan_y).clamp(0.0, 1.0),
        0.0,
    );
    let _ = app
        .engine
        .send(EngineCommand::PhoneScreenTouch { peer_fp, event });
}

fn launch_phone_app(
    app: &mut KonnextApp,
    peer_fp: CertFingerprint,
    package_name: String,
    display_name: String,
    pop_out: bool,
) -> Task<Message> {
    let cmd = LaunchPhoneAppCommand {
        package_name: package_name.clone(),
        target_display_id: None,
    };
    let _ = app
        .engine
        .send(EngineCommand::LaunchPhoneApp { peer_fp, cmd });
    if !pop_out {
        return Task::none();
    }
    if let Some((existing_id, _)) = app.windows.iter().find(
        |(_, kind)| matches!(kind, WindowKind::PhoneApp { app_id, .. } if *app_id == package_name),
    ) {
        return window::gain_focus(*existing_id);
    }
    let (id, open_task) = window::open(window::Settings {
        size: iced::Size::new(460.0, 820.0),
        min_size: Some(iced::Size::new(360.0, 560.0)),
        ..window::Settings::default()
    });
    app.windows.insert(
        id,
        WindowKind::PhoneApp {
            app_id: package_name,
            title: display_name,
        },
    );
    open_task.map(Message::WindowOpened)
}

fn push_apk_action(app: &mut KonnextApp, peer_fp: CertFingerprint) {
    let path_str = app.phone.apk_path_draft.trim().to_string();
    let pkg = app.phone.apk_pkg_draft.trim().to_string();
    let ver = app.phone.apk_ver_draft.trim().to_string();
    if path_str.is_empty() || pkg.is_empty() {
        app.banner = Some((
            true,
            "Select an .apk file and specify a package identifier first.".to_string(),
        ));
        return;
    }
    let _ = app.engine.send(EngineCommand::StageAndPushApk {
        peer_fp,
        apk_path: PathBuf::from(path_str),
        package_name: pkg,
        version_name: if ver.is_empty() {
            "1.0.0".to_string()
        } else {
            ver
        },
    });
}

fn pair_adb_action(app: &mut KonnextApp, peer_fp: CertFingerprint) {
    let host = app.phone.adb_host_draft.trim().to_string();
    let Ok(pair_port) = app.phone.adb_pair_port_draft.trim().parse::<u16>() else {
        app.banner = Some((true, "Invalid wireless debugging pairing port".to_string()));
        return;
    };
    let connect_port = app
        .phone
        .adb_connect_port_draft
        .trim()
        .parse::<u16>()
        .unwrap_or(5555);
    let code = app.phone.adb_pair_code_draft.trim().to_string();
    let _ = app.engine.send(EngineCommand::WirelessDebugPair {
        peer_fp,
        spec: WirelessDebugPairSpec {
            host,
            port: connect_port,
            pairing_port: Some(pair_port),
            service_name: "adb-tls".to_string(),
        },
        pairing_code: code,
    });
}

fn connect_adb_action(app: &mut KonnextApp, peer_fp: CertFingerprint) {
    let host = app.phone.adb_host_draft.trim().to_string();
    let Ok(port) = app.phone.adb_connect_port_draft.trim().parse::<u16>() else {
        app.banner = Some((true, "Invalid wireless debugging connect port".to_string()));
        return;
    };
    let _ = app.engine.send(EngineCommand::WirelessDebugConnect {
        peer_fp,
        host,
        port,
    });
}

#[must_use]
pub fn active_ringing_call(app: &KonnextApp) -> Option<(CertFingerprint, &CallStateEvent, bool)> {
    if let Some(fp) = app.active_peer().map(|p| p.fingerprint)
        && let Some(st) = app.phone.session(fp)
        && let Some(call) = st.active_call.as_ref()
        && call.state == CallState::Ringing
    {
        return Some((fp, call, st.media_auto_paused));
    }
    app.phone.sessions.iter().find_map(|(fp, st)| {
        st.active_call
            .as_ref()
            .filter(|c| c.state == CallState::Ringing)
            .map(|c| (*fp, c, st.media_auto_paused))
    })
}

#[must_use]
pub fn incoming_call_banner(app: &KonnextApp, tokens: ThemeTokens) -> Option<Element<'_, Message>> {
    let locale = app.locale();
    let (ringing_fp, call, media_auto_paused) = active_ringing_call(app)?;
    let caller = if call.display_name.is_empty() {
        call.number.as_str()
    } else {
        call.display_name.as_str()
    };
    let mut badges = row![badge(
        tokens,
        t(locale, TextKey::IncomingCallTitle),
        tokens.accent,
    )]
    .spacing(6);
    if call.bluetooth_hfp_active {
        badges = badges.push(badge(
            tokens,
            t(locale, TextKey::CallBluetoothHfp),
            tokens.success,
        ));
    }
    if media_auto_paused {
        badges = badges.push(badge(
            tokens,
            t(locale, TextKey::CallMediaAutoPaused),
            tokens.text_muted,
        ));
    }

    Some(card(
        tokens,
        row![
            column![
                badges,
                text(format!("{caller} ({})", call.number))
                    .size(14)
                    .color(tokens.text_primary),
            ]
            .spacing(4)
            .width(Fill),
            Space::new().width(8),
            primary_btn(
                tokens,
                t(locale, TextKey::CallAnswer),
                Some(Message::Phone(PhoneMsg::AnswerCall {
                    peer_fp: ringing_fp,
                    call_id: call.call_id.clone(),
                })),
            ),
            secondary_btn(
                tokens,
                t(locale, TextKey::CallDecline),
                Some(Message::Phone(PhoneMsg::DeclineCall {
                    peer_fp: ringing_fp,
                    call_id: call.call_id.clone(),
                })),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ))
}
