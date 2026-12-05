use std::collections::HashMap;
use std::path::Path;

use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::{Envelope, PeerOs};
use konnext_proto::mobile::{
    CallActionCommand, CallStateEvent, MobileApkFlavor, MobilePeerProfile, PhoneNetStatus,
    PhotoBackupManifest, PhotoGalleryPage, UsbKeyboardHidEvent, WirelessDebugPairSpec,
};
use konnext_proto::{Capability, CapabilitySet};
use tokio::sync::mpsc;

use crate::engine::{EngineCommand, EngineDrivers, EngineEvent, PeerSession};
use crate::error::CoreError;
use crate::phone_modules::{PhoneManager, is_phone_os, is_supported_usb_iso_layout};
use crate::store::CoreStore;

pub(crate) struct PhoneDispatchCtx<'a> {
    pub(crate) store: &'a mut CoreStore,
    pub(crate) phone: &'a mut PhoneManager,
    pub(crate) drivers: &'a EngineDrivers,
    pub(crate) sessions: &'a HashMap<CertFingerprint, PeerSession>,
    pub(crate) ev_tx: &'a mpsc::UnboundedSender<EngineEvent>,
}

fn granted_caps(store: &CoreStore, peer_fp: CertFingerprint) -> CapabilitySet {
    store
        .peer(&peer_fp)
        .map_or_else(CapabilitySet::empty, |p| p.granted_caps)
}

fn emit_err(ev_tx: &mpsc::UnboundedSender<EngineEvent>, err: impl std::fmt::Display) {
    let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
}

async fn send_authorized_envelope(
    ctx: &PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    env: &Envelope,
) -> Result<(), CoreError> {
    let granted = granted_caps(ctx.store, peer_fp);
    PhoneManager::authorize_outbound(granted, env)?;
    let Some(sess) = ctx.sessions.get(&peer_fp) else {
        return Err(CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "Phone peer is not connected",
        )));
    };
    sess.send_control(env).await.map_err(CoreError::from)
}

pub(crate) async fn handle_command(ctx: &mut PhoneDispatchCtx<'_>, cmd: EngineCommand) {
    match cmd {
        EngineCommand::SendSms { .. }
        | EngineCommand::SendMessagingAppReply { .. }
        | EngineCommand::SendCallAction { .. } => handle_telephony_command(ctx, cmd).await,
        EngineCommand::SetPhotoBackupDir { path } => {
            if let Err(err) = ctx.phone.photo_backup.set_backup_root(&path) {
                emit_err(ctx.ev_tx, err);
                return;
            }
            ctx.store.config.photo_backup_dir =
                ctx.phone.photo_backup.backup_root().map(Path::to_path_buf);
            let _ = ctx.store.save();
            let _ = ctx.ev_tx.send(EngineEvent::PhotoBackupUpdated {
                peer_fp: None,
                root: ctx.store.config.photo_backup_dir.clone(),
                synced_count: ctx.phone.photo_backup.synced_count(),
                pending_count: 0,
            });
        }
        EngineCommand::SetPhotoBackupAlbums { albums } => {
            if let Err(err) = ctx.phone.photo_backup.set_selected_albums(albums) {
                emit_err(ctx.ev_tx, err);
            }
        }
        EngineCommand::StartPhotoBackup { peer_fp, album } => {
            handle_start_photo_backup(ctx, peer_fp, album).await;
        }
        EngineCommand::PhoneScreenTouch { peer_fp, event } => {
            let env = Envelope::PhoneTouch(event);
            if let Err(err) = send_authorized_envelope(ctx, peer_fp, &env).await {
                emit_err(ctx.ev_tx, err);
                return;
            }
            let _ = ctx
                .ev_tx
                .send(EngineEvent::PhoneTouchSent { peer_fp, event });
        }
        EngineCommand::LaunchPhoneApp { peer_fp, cmd } => {
            if let Err(err) = PhoneManager::sanitize_launch_app(&cmd) {
                emit_err(ctx.ev_tx, err);
                return;
            }
            let env = Envelope::LaunchPhoneApp(cmd.clone());
            if let Err(err) = send_authorized_envelope(ctx, peer_fp, &env).await {
                emit_err(ctx.ev_tx, err);
                return;
            }
            ctx.phone
                .session_mut(peer_fp)
                .launched_app_windows
                .insert(cmd.package_name.clone());
            let _ = ctx
                .ev_tx
                .send(EngineEvent::PhoneAppLaunched { peer_fp, cmd });
        }
        EngineCommand::StageAndPushApk {
            peer_fp,
            apk_path,
            package_name,
            version_name,
        } => {
            handle_stage_and_push_apk(ctx, peer_fp, &apk_path, &package_name, &version_name).await;
        }
        EngineCommand::WirelessDebugPair {
            peer_fp,
            spec,
            pairing_code,
        } => handle_wireless_debug_pair(ctx, peer_fp, spec, &pairing_code).await,
        EngineCommand::WirelessDebugConnect {
            peer_fp,
            host,
            port,
        } => handle_wireless_debug_connect(ctx, peer_fp, host, port).await,
        EngineCommand::SetPhoneNetEnabled { peer_fp, enabled } => {
            handle_set_phonenet_enabled(ctx, peer_fp, enabled).await;
        }
        EngineCommand::SendUsbKeyboardHid { peer_fp, event } => {
            handle_send_usb_hid(ctx, peer_fp, event).await;
        }
        EngineCommand::SendUsbKeyboardScancode {
            peer_fp,
            scancode,
            modifiers,
            pressed,
            iso_layout,
        } => match PhoneManager::encode_usb_key(scancode, modifiers, pressed, &iso_layout) {
            Ok(event) => handle_send_usb_hid(ctx, peer_fp, event).await,
            Err(err) => emit_err(ctx.ev_tx, err),
        },
        EngineCommand::SetPhoneQuietAutoMount { peer_fp, enabled } => {
            handle_set_quiet_auto_mount(ctx, peer_fp, enabled);
        }
        _ => {}
    }
}

fn handle_set_quiet_auto_mount(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    enabled: bool,
) {
    if enabled {
        let granted = granted_caps(ctx.store, peer_fp);
        if granted.require(Capability::Files).is_err() {
            emit_err(
                ctx.ev_tx,
                "missing required Files capability for phone quiet auto-mount",
            );
            return;
        }
    }
    ctx.phone.session_mut(peer_fp).quiet_auto_mount = enabled;
    let _ = ctx
        .ev_tx
        .send(EngineEvent::PhoneQuietAutoMountUpdated { peer_fp, enabled });
}

async fn handle_telephony_command(ctx: &mut PhoneDispatchCtx<'_>, cmd: EngineCommand) {
    match cmd {
        EngineCommand::SendSms { peer_fp, cmd } => {
            if let Err(err) = PhoneManager::sanitize_sms(&cmd) {
                emit_err(ctx.ev_tx, err);
                return;
            }
            if let Err(err) = send_authorized_envelope(ctx, peer_fp, &Envelope::SendSms(cmd)).await
            {
                emit_err(ctx.ev_tx, err);
            }
        }
        EngineCommand::SendMessagingAppReply { peer_fp, reply } => {
            if let Err(err) = PhoneManager::sanitize_messaging_reply(&reply) {
                emit_err(ctx.ev_tx, err);
                return;
            }
            let env = Envelope::MessagingAppReply(reply.clone());
            if let Err(err) = send_authorized_envelope(ctx, peer_fp, &env).await {
                emit_err(ctx.ev_tx, err);
                return;
            }
            ctx.phone
                .session_mut(peer_fp)
                .pending_messaging_replies
                .push(reply.clone());
            let _ = ctx
                .ev_tx
                .send(EngineEvent::MessagingAppReplyQueued { peer_fp, reply });
        }
        EngineCommand::SendCallAction { peer_fp, action } => {
            if let Err(err) = PhoneManager::sanitize_call_action(&action) {
                emit_err(ctx.ev_tx, err);
                return;
            }
            let env = Envelope::CallAction(action.clone());
            if let Err(err) = send_authorized_envelope(ctx, peer_fp, &env).await {
                emit_err(ctx.ev_tx, err);
                return;
            }
            if let CallActionCommand::SetBluetoothHfp(active) = action {
                ctx.phone.session_mut(peer_fp).bluetooth_hfp_active = active;
            }
        }
        _ => {}
    }
}

async fn handle_wireless_debug_pair(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    spec: WirelessDebugPairSpec,
    pairing_code: &str,
) {
    let res = ctx.drivers.usb_adb.pair_wireless(&spec, pairing_code).await;
    let wiz = &mut ctx.phone.session_mut(peer_fp).wireless_debug;
    wiz.host = spec.host;
    wiz.connect_port = spec.port.to_string();
    wiz.pairing_port = spec
        .pairing_port
        .map_or_else(String::new, |p| p.to_string());
    match res {
        Ok(status) => {
            wiz.paired = true;
            wiz.last_error = None;
            wiz.status_message = Some(status.clone());
            let _ = ctx.ev_tx.send(EngineEvent::WirelessDebugUpdated {
                peer_fp,
                status,
                paired: wiz.paired,
                connected: wiz.connected,
            });
        }
        Err(err) => {
            wiz.paired = false;
            wiz.last_error = Some(err.to_string());
            emit_err(ctx.ev_tx, err);
        }
    }
}

async fn handle_wireless_debug_connect(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    host: String,
    port: u16,
) {
    let res = ctx.drivers.usb_adb.connect_wireless(&host, port).await;
    let wiz = &mut ctx.phone.session_mut(peer_fp).wireless_debug;
    wiz.host = host;
    wiz.connect_port = port.to_string();
    match res {
        Ok(status) => {
            wiz.connected = true;
            wiz.last_error = None;
            wiz.status_message = Some(status.clone());
            let _ = ctx.ev_tx.send(EngineEvent::WirelessDebugUpdated {
                peer_fp,
                status,
                paired: wiz.paired,
                connected: wiz.connected,
            });
        }
        Err(err) => {
            wiz.connected = false;
            wiz.last_error = Some(err.to_string());
            emit_err(ctx.ev_tx, err);
        }
    }
}

async fn handle_send_usb_hid(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    event: UsbKeyboardHidEvent,
) {
    if let Err(err) = PhoneManager::sanitize_usb_hid(&event) {
        emit_err(ctx.ev_tx, err);
        return;
    }
    if !is_supported_usb_iso_layout(&event.iso_layout) {
        emit_err(
            ctx.ev_tx,
            format!("Unsupported USB keyboard ISO layout: {}", event.iso_layout),
        );
        return;
    }
    ctx.store
        .config
        .usb_keyboard_iso_layout
        .clone_from(&event.iso_layout);
    let _ = ctx.store.save();
    ctx.phone
        .session_mut(peer_fp)
        .usb_iso_layout
        .clone_from(&event.iso_layout);
    if let Err(err) = send_authorized_envelope(ctx, peer_fp, &Envelope::UsbKeyboardHid(event)).await
    {
        emit_err(ctx.ev_tx, err);
    }
}

async fn handle_start_photo_backup(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    album: String,
) {
    let granted = granted_caps(ctx.store, peer_fp);
    if granted.require(Capability::Files).is_err() {
        emit_err(ctx.ev_tx, "missing required Files capability for backup");
        return;
    }
    let Some(root) = ctx.phone.photo_backup.backup_root().map(Path::to_path_buf) else {
        emit_err(ctx.ev_tx, "Choose a photo backup destination folder first");
        return;
    };
    let items = ctx
        .phone
        .session_mut(peer_fp)
        .photos
        .iter()
        .filter(|p| album.is_empty() || p.album == album)
        .cloned()
        .collect::<Vec<_>>();
    if items.is_empty() {
        let Some(sess) = ctx.sessions.get(&peer_fp) else {
            emit_err(ctx.ev_tx, "Phone peer is not connected");
            return;
        };
        let req = Envelope::PhotoGalleryPage(PhotoGalleryPage {
            album: (!album.is_empty()).then_some(album),
            page: 0,
            has_more: true,
            items: Vec::new(),
        });
        if let Err(err) = sess.send_control(&req).await {
            emit_err(ctx.ev_tx, err);
        }
        return;
    }

    let target_album = if album.is_empty() {
        items[0].album.clone()
    } else {
        album
    };
    let manifest = PhotoBackupManifest {
        album: target_album,
        part: 0,
        last: true,
        items,
    };
    match ctx.phone.photo_backup.plan_manifest(&manifest) {
        Ok(plan) => {
            let synced_count = ctx.phone.photo_backup.synced_count();
            let pending_count = plan.pending_count;
            let st = ctx.phone.session_mut(peer_fp);
            st.backup_synced_count = synced_count;
            st.backup_pending_count = pending_count;
            if let Some(delta) = plan.delta_request
                && let Some(sess) = ctx.sessions.get(&peer_fp)
                && let Err(err) = sess.send_control(&Envelope::PhotoBackupDelta(delta)).await
            {
                emit_err(ctx.ev_tx, err);
            }
            let _ = ctx.ev_tx.send(EngineEvent::PhotoBackupUpdated {
                peer_fp: Some(peer_fp),
                root: Some(root),
                synced_count,
                pending_count,
            });
        }
        Err(err) => emit_err(ctx.ev_tx, err),
    }
}

async fn handle_stage_and_push_apk(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    apk_path: &Path,
    package_name: &str,
    version_name: &str,
) {
    let granted = granted_caps(ctx.store, peer_fp);
    if granted.require(Capability::Files).is_err() {
        emit_err(
            ctx.ev_tx,
            "missing required Files capability to push APK packages",
        );
        return;
    }
    let offer = match ctx
        .drivers
        .usb_adb
        .stage_apk_offer(apk_path, package_name, version_name)
        .await
    {
        Ok(o) => o,
        Err(err) => {
            emit_err(ctx.ev_tx, err);
            return;
        }
    };
    if let Err(err) =
        send_authorized_envelope(ctx, peer_fp, &Envelope::ApkPushOffer(offer.clone())).await
    {
        emit_err(ctx.ev_tx, err);
        return;
    }
    ctx.phone.session_mut(peer_fp).staged_apk = Some(offer.clone());
    let _ = ctx
        .ev_tx
        .send(EngineEvent::ApkPushStaged { peer_fp, offer });
}

async fn handle_set_phonenet_enabled(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    enabled: bool,
) {
    if enabled {
        let granted = granted_caps(ctx.store, peer_fp);
        if granted.require(Capability::PhoneNet).is_err() {
            emit_err(
                ctx.ev_tx,
                "missing required PhoneNet capability for phone peer",
            );
            return;
        }
        let Some(sess) = ctx.sessions.get(&peer_fp).cloned() else {
            emit_err(ctx.ev_tx, "Phone peer is not connected");
            return;
        };
        match ctx
            .drivers
            .phonenet
            .start_local_proxy(peer_fp, sess.clone(), ctx.ev_tx.clone())
            .await
        {
            Ok((local_addr, status)) => {
                let st = ctx.phone.session_mut(peer_fp);
                st.phonenet_status = status;
                st.phonenet_proxy_addr = Some(local_addr);
                let _ = sess.send_control(&Envelope::PhoneNetStatus(status)).await;
                let _ = ctx.ev_tx.send(EngineEvent::PhoneNetProxyUpdated {
                    peer_fp,
                    local_addr: Some(local_addr),
                });
                let _ = ctx
                    .ev_tx
                    .send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
            }
            Err(err) => emit_err(ctx.ev_tx, err),
        }
        return;
    }

    let status = ctx
        .drivers
        .phonenet
        .sync_caps_async(peer_fp, CapabilitySet::empty())
        .await;
    let st = ctx.phone.session_mut(peer_fp);
    st.phonenet_status = status;
    st.phonenet_proxy_addr = None;
    if let Some(sess) = ctx.sessions.get(&peer_fp) {
        let _ = sess.send_control(&Envelope::PhoneNetStatus(status)).await;
    }
    let _ = ctx.ev_tx.send(EngineEvent::PhoneNetProxyUpdated {
        peer_fp,
        local_addr: None,
    });
    let _ = ctx
        .ev_tx
        .send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
}

const fn is_phase3_envelope(env: &Envelope) -> bool {
    matches!(
        env,
        Envelope::Hello { .. }
            | Envelope::Welcome { .. }
            | Envelope::MobileProfile(_)
            | Envelope::SmsThreads(_)
            | Envelope::SmsMessages(_)
            | Envelope::CallLogs(_)
            | Envelope::CallState(_)
            | Envelope::PhotoGalleryPage(_)
            | Envelope::PhotoThumbnail(_)
            | Envelope::PhotoBackupManifest(_)
            | Envelope::PhoneStorage(_)
            | Envelope::PhoneApps(_)
            | Envelope::PhoneNetOpen(_)
            | Envelope::PhoneNetData(_)
            | Envelope::PhoneNetClose(_)
            | Envelope::PhoneNetStatus(_)
            | Envelope::SendSms(_)
            | Envelope::MessagingAppReply(_)
            | Envelope::CallAction(_)
            | Envelope::PhotoBackupDelta(_)
            | Envelope::PhoneTouch(_)
            | Envelope::LaunchPhoneApp(_)
            | Envelope::ApkPushOffer(_)
            | Envelope::WirelessDebugPair(_)
            | Envelope::UsbKeyboardHid(_)
    )
}

pub(crate) async fn dispatch_inbound(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    env: Envelope,
) -> Option<Envelope> {
    if !is_phase3_envelope(&env) {
        return Some(env);
    }
    let granted = granted_caps(ctx.store, peer_fp);
    if let Err(err) = PhoneManager::check_inbound(granted, &env) {
        emit_err(ctx.ev_tx, err);
        return None;
    }

    match env {
        Envelope::Hello {
            device_name, os, ..
        }
        | Envelope::Welcome {
            device_name, os, ..
        } => {
            update_peer_identity(ctx, peer_fp, Some(device_name), Some(os));
        }
        Envelope::MobileProfile(profile) => handle_inbound_mobile_profile(ctx, peer_fp, profile),
        Envelope::SmsThreads(threads) => {
            ctx.phone.apply_sms_threads(peer_fp, threads.clone());
            let _ = ctx
                .ev_tx
                .send(EngineEvent::SmsThreadsUpdated { peer_fp, threads });
        }
        Envelope::SmsMessages(messages) => {
            ctx.phone.apply_sms_messages(peer_fp, messages.clone());
            let _ = ctx
                .ev_tx
                .send(EngineEvent::SmsMessagesUpdated { peer_fp, messages });
        }
        Envelope::CallLogs(logs) => {
            ctx.phone.apply_call_logs(peer_fp, logs.clone());
            let _ = ctx
                .ev_tx
                .send(EngineEvent::CallLogsUpdated { peer_fp, logs });
        }
        Envelope::CallState(event) => handle_inbound_call_state(ctx, peer_fp, event).await,
        other => dispatch_inbound_media_and_net(ctx, peer_fp, other).await,
    }
    None
}

async fn dispatch_inbound_media_and_net(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    env: Envelope,
) {
    match env {
        Envelope::PhotoGalleryPage(page) => {
            ctx.phone.apply_gallery_page(peer_fp, &page);
            let _ = ctx
                .ev_tx
                .send(EngineEvent::PhotoGalleryUpdated { peer_fp, page });
        }
        Envelope::PhotoThumbnail(chunk) => {
            if let Some((photo_id, bytes)) = ctx.phone.apply_thumbnail_chunk(peer_fp, chunk) {
                let _ = ctx.ev_tx.send(EngineEvent::PhotoThumbnailReady {
                    peer_fp,
                    photo_id,
                    bytes,
                });
            }
        }
        Envelope::PhotoBackupManifest(manifest) => {
            handle_inbound_backup_manifest(ctx, peer_fp, &manifest).await;
        }
        Envelope::PhoneStorage(summary) => {
            ctx.phone.session_mut(peer_fp).storage = Some(summary);
            let _ = ctx
                .ev_tx
                .send(EngineEvent::PhoneStorageUpdated { peer_fp, summary });
        }
        Envelope::PhoneApps(apps) => {
            ctx.phone.apply_phone_apps(peer_fp, apps.clone());
            let _ = ctx
                .ev_tx
                .send(EngineEvent::PhoneAppsUpdated { peer_fp, apps });
        }
        Envelope::PhoneNetOpen(_)
        | Envelope::PhoneNetData(_)
        | Envelope::PhoneNetClose(_)
        | Envelope::PhoneNetStatus(_) => {
            handle_inbound_phonenet_frame(ctx, peer_fp, env).await;
        }
        _ => {}
    }
}

fn update_peer_identity(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    device_name: Option<String>,
    os: Option<PeerOs>,
) {
    let mut changed = false;
    if let Some(peer) = ctx.store.peer_mut(&peer_fp) {
        if let Some(name) = device_name
            && !name.is_empty()
            && peer.device_name != name
        {
            peer.device_name = name;
            changed = true;
        }
        if let Some(new_os) = os
            && peer.os != new_os
        {
            peer.os = new_os;
            changed = true;
        }
    }
    if changed {
        let _ = ctx.store.save();
        let _ = ctx.ev_tx.send(EngineEvent::PeersUpdated(ctx.store.peers()));
    }
}

fn handle_inbound_mobile_profile(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    profile: MobilePeerProfile,
) {
    let inferred_os = ctx.store.peer(&peer_fp).and_then(|peer| {
        if profile.flavor == MobileApkFlavor::Tv {
            (peer.os != PeerOs::AndroidTv).then_some(PeerOs::AndroidTv)
        } else if !is_phone_os(peer.os) {
            Some(PeerOs::Android)
        } else {
            None
        }
    });
    update_peer_identity(ctx, peer_fp, None, inferred_os);
    ctx.phone.session_mut(peer_fp).profile = Some(profile);
    let _ = ctx
        .ev_tx
        .send(EngineEvent::MobileProfileUpdated { peer_fp, profile });
}

async fn handle_inbound_call_state(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    event: CallStateEvent,
) {
    let media_auto_paused = ctx
        .phone
        .call_media
        .on_call_state(peer_fp, &event, &*ctx.drivers.call_media)
        .await;
    let st = ctx.phone.session_mut(peer_fp);
    st.bluetooth_hfp_active = event.bluetooth_hfp_active;
    st.media_auto_paused = media_auto_paused;
    st.active_call = Some(event.clone());
    let _ = ctx.ev_tx.send(EngineEvent::PhoneCallStateUpdated {
        peer_fp,
        event,
        media_auto_paused,
    });
}

async fn handle_inbound_backup_manifest(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    manifest: &PhotoBackupManifest,
) {
    match ctx.phone.photo_backup.plan_manifest(manifest) {
        Ok(plan) => {
            let root = ctx.phone.photo_backup.backup_root().map(Path::to_path_buf);
            let synced_count = ctx.phone.photo_backup.synced_count();
            let pending_count = plan.pending_count;
            let st = ctx.phone.session_mut(peer_fp);
            st.backup_synced_count = synced_count;
            st.backup_pending_count = pending_count;
            if let Some(delta) = plan.delta_request
                && let Some(sess) = ctx.sessions.get(&peer_fp)
                && let Err(err) = sess.send_control(&Envelope::PhotoBackupDelta(delta)).await
            {
                emit_err(ctx.ev_tx, err);
            }
            let _ = ctx.ev_tx.send(EngineEvent::PhotoBackupUpdated {
                peer_fp: Some(peer_fp),
                root,
                synced_count,
                pending_count,
            });
        }
        Err(err) => emit_err(ctx.ev_tx, err),
    }
}

async fn handle_inbound_phonenet_frame(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    env: Envelope,
) {
    let granted = granted_caps(ctx.store, peer_fp);
    let Some(sess) = ctx.sessions.get(&peer_fp).cloned() else {
        emit_err(ctx.ev_tx, "Phone peer is not connected");
        return;
    };
    let cellular_connected = ctx
        .phone
        .sessions
        .get(&peer_fp)
        .and_then(|s| s.profile.as_ref())
        .is_some_and(|p| p.cellular_active);
    match ctx
        .drivers
        .phonenet
        .route_inbound(
            peer_fp,
            granted,
            cellular_connected,
            env,
            sess,
            ctx.ev_tx.clone(),
        )
        .await
    {
        Ok(Some(status)) => {
            ctx.phone.session_mut(peer_fp).phonenet_status = status;
            let _ = ctx
                .ev_tx
                .send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
        }
        Ok(None) => {}
        Err(err) => emit_err(ctx.ev_tx, err),
    }
}

pub(crate) async fn on_caps_updated(
    ctx: &mut PhoneDispatchCtx<'_>,
    peer_fp: CertFingerprint,
    prev_caps: CapabilitySet,
    new_caps: CapabilitySet,
) {
    ctx.phone
        .on_caps_updated(
            peer_fp,
            new_caps,
            &*ctx.drivers.phonenet,
            &*ctx.drivers.call_media,
        )
        .await;

    let phone_bits = [
        Capability::Telephony,
        Capability::PhoneNet,
        Capability::Files,
        Capability::Screen,
        Capability::Kvm,
    ];
    let mut revoked = CapabilitySet::empty();
    let mut any_revoked = false;
    for cap in phone_bits {
        if prev_caps.contains(cap) && !new_caps.contains(cap) {
            revoked.grant(cap);
            any_revoked = true;
        }
    }
    if revoked.contains(Capability::PhoneNet) {
        let status: PhoneNetStatus = ctx.drivers.phonenet.status(peer_fp);
        let _ = ctx.ev_tx.send(EngineEvent::PhoneNetProxyUpdated {
            peer_fp,
            local_addr: ctx.drivers.phonenet.proxy_addr(peer_fp),
        });
        let _ = ctx
            .ev_tx
            .send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
    }
    if any_revoked {
        let _ = ctx.ev_tx.send(EngineEvent::PhonePeerTeardown {
            peer_fp,
            revoked_caps: revoked,
        });
    }
}

pub(crate) async fn on_disconnected(ctx: &mut PhoneDispatchCtx<'_>, peer_fp: CertFingerprint) {
    let had_state = ctx.phone.sessions.contains_key(&peer_fp)
        || ctx.drivers.phonenet.status(peer_fp).active
        || ctx.drivers.phonenet.proxy_addr(peer_fp).is_some()
        || ctx.phone.call_media.is_auto_paused(peer_fp);
    ctx.phone
        .on_disconnected(peer_fp, &*ctx.drivers.phonenet, &*ctx.drivers.call_media)
        .await;
    if had_state {
        let status = ctx.drivers.phonenet.status(peer_fp);
        let _ = ctx.ev_tx.send(EngineEvent::PhoneNetProxyUpdated {
            peer_fp,
            local_addr: None,
        });
        let _ = ctx
            .ev_tx
            .send(EngineEvent::PhoneNetStatusUpdated { peer_fp, status });
        let _ = ctx.ev_tx.send(EngineEvent::PhonePeerTeardown {
            peer_fp,
            revoked_caps: CapabilitySet::empty(),
        });
    }
}
