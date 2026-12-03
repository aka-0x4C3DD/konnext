use std::path::PathBuf;

use iced::Task;
use konnext_core::engine::{EngineCommand, EngineEvent};
use konnext_core::store::AllowIncomingTerminal;
use konnext_platform::audio_media::{
    AudioError, apply_mixer_update, control_now_playing, list_mixer_apps, list_now_playing,
};
use konnext_platform::camera_gamepad::{VirtualCameraWriter, find_virtual_cameras, rgba_to_yuyv};
use konnext_platform::display_kvm::enumerate_monitors;
use konnext_platform::mount_fs::{self, MountCommand};
use konnext_platform::os_open::open_dir_in_os;
use konnext_proto::Capability;
use konnext_proto::drive::MountProtocol;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::{CameraStreamControl, MixerUpdateCommand, MprisControlCommand};
use konnext_proto::screen::{FrameFormat, ScreenSource, ScreenStreamStart};
use uuid::Uuid;

use crate::app::copy_without_rebroadcast;
use crate::state::{
    KonnextApp, Message, Page, probe_initial_audio_state, probe_initial_camera_state,
};
use crate::views::apps::{AppsAction, AppsMsg};
use crate::views::audio::{AudioDeviceChoice, AudioPageStatus, AudioViewMsg, StreamDirectionState};
use crate::views::camera_controller::{
    CameraViewMsg, PeerCapabilityState, V4L2LOOPBACK_INSTALL_HINT, VirtualCameraState,
};
use crate::views::drive_panel::{ConflictRow, DriveMsg, FolderRow, FolderStatus};
use crate::views::mirroring::{MirroringAction, MirroringMsg, MirroringStatus};
use crate::views::mount::{ConnectState, HostState, MountMsg, PeerChoice, ShareChoice};
use crate::views::share_screen::{ShareScreenAction, ShareScreenMsg};
use crate::views::terminal::{PeerTerminalStatus, TerminalAction, TerminalMsg};

pub(crate) fn sync_phase2_peer_context(app: &mut KonnextApp) {
    let active = app.active_peer().cloned();
    app.phase2.mount.connect.peers = app
        .peers
        .iter()
        .map(|p| PeerChoice {
            id: p.device_id.clone(),
            name: p.device_name.clone(),
            online: app.connected.contains(&p.fingerprint),
        })
        .collect();
    if app.phase2.mount.connect.selected_peer.is_none() {
        app.phase2.mount.connect.selected_peer =
            app.phase2.mount.connect.peers.first().map(|p| p.id.clone());
    }
    update_mount_preview(app);

    match active {
        None => {
            app.phase2.mirroring.peer_name = None;
            app.phase2.camera.camera_peer = PeerCapabilityState::NoActivePeer;
            app.phase2.camera.controller_peer = PeerCapabilityState::NoActivePeer;
            app.phase2.terminal.peer_status = PeerTerminalStatus::NoPeer;
        }
        Some(peer) => {
            let online = app.connected.contains(&peer.fingerprint);
            let name = peer.device_name;
            app.phase2.mirroring.peer_name = Some(name.clone());
            app.phase2.camera.camera_peer = if !online {
                PeerCapabilityState::NoActivePeer
            } else if peer.granted_caps.contains(Capability::Camera) {
                PeerCapabilityState::Allowed {
                    peer_name: name.clone(),
                }
            } else {
                PeerCapabilityState::DisabledByPeer {
                    peer_name: name.clone(),
                }
            };
            app.phase2.camera.controller_peer = if !online {
                PeerCapabilityState::NoActivePeer
            } else if peer.granted_caps.contains(Capability::Kvm) {
                PeerCapabilityState::Allowed {
                    peer_name: name.clone(),
                }
            } else {
                PeerCapabilityState::DisabledByPeer {
                    peer_name: name.clone(),
                }
            };
            app.phase2.terminal.peer_status = if !online {
                PeerTerminalStatus::PeerOffline { peer_name: name }
            } else if !peer.granted_caps.contains(Capability::Terminal) {
                PeerTerminalStatus::CapabilityMissing { peer_name: name }
            } else {
                PeerTerminalStatus::Ready { peer_name: name }
            };
        }
    }
}

pub(crate) fn update_phase2(app: &mut KonnextApp, msg: Message) -> Option<Task<Message>> {
    match msg {
        Message::ToggleAllowIncomingTerminal(on) => {
            set_allow_incoming_terminal(app, on);
            Some(Task::none())
        }
        Message::Drive(drive_msg) => Some(handle_drive_msg(app, drive_msg)),
        Message::DriveFolderPicked(picked) => {
            if let Some(dir) = picked {
                let name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Shared")
                    .to_string();
                let _ = app.engine.send(EngineCommand::DriveAddFolder {
                    path: dir,
                    name,
                    read_only: false,
                });
            }
            Some(Task::none())
        }
        Message::DriveSyncNow => {
            handle_drive_sync_now(app);
            Some(Task::none())
        }
        Message::Mount(mount_msg) => Some(handle_mount_msg(app, mount_msg)),
        Message::MountCommandFinished(res) => {
            match res {
                Ok(mp) => {
                    app.phase2.mount.connect.state = ConnectState::Mounted { mount_point: mp }
                }
                Err(err) => app.phase2.mount.connect.state = ConnectState::Error(err),
            }
            Some(Task::none())
        }
        Message::UnmountCommandFinished(res) => {
            match res {
                Ok(()) => app.phase2.mount.connect.state = ConnectState::Disconnected,
                Err(err) => app.phase2.mount.connect.state = ConnectState::Error(err),
            }
            Some(Task::none())
        }
        Message::Mirroring(mirror_msg) => {
            handle_mirroring_msg(app, mirror_msg);
            Some(Task::none())
        }
        Message::ShareScreen(share_msg) => {
            handle_share_screen_msg(app, share_msg);
            Some(Task::none())
        }
        Message::Apps(apps_msg) => {
            handle_apps_msg(app, apps_msg);
            Some(Task::none())
        }
        other => update_phase2_av_term(app, other),
    }
}

fn update_phase2_av_term(app: &mut KonnextApp, msg: Message) -> Option<Task<Message>> {
    match msg {
        Message::Audio(audio_msg) => Some(handle_audio_msg(app, audio_msg)),
        Message::AudioNowPlayingLoaded(res) => {
            match res {
                Ok(list) => app.phase2.audio.now_playing = list,
                Err(err) => app.phase2.audio.now_playing_unsupported_reason = Some(err),
            }
            Some(Task::none())
        }
        Message::AudioControlFinished(Err(err)) => {
            app.banner = Some((true, format!("Media control error: {err}")));
            Some(Task::none())
        }
        Message::AudioControlFinished(Ok(())) => Some(refresh_now_playing_task()),
        Message::Camera(cam_msg) => {
            handle_camera_msg(app, cam_msg);
            Some(Task::none())
        }
        Message::GamepadPollTick => {
            poll_shared_gamepads(app);
            Some(Task::none())
        }
        Message::Terminal(term_msg) => {
            handle_terminal_msg(app, term_msg);
            Some(Task::none())
        }
        _ => None,
    }
}

fn set_allow_incoming_terminal(app: &mut KonnextApp, on: bool) {
    app.config.allow_incoming_terminal = AllowIncomingTerminal(on);
    app.phase2.terminal.allow_incoming_terminal = on;
    let _ = app.engine.send(EngineCommand::SetAllowIncomingTerminal(on));
}

fn active_connected_fp(app: &KonnextApp) -> Option<CertFingerprint> {
    app.active_peer()
        .map(|p| p.fingerprint)
        .filter(|fp| app.connected.contains(fp))
}

fn handle_drive_msg(app: &mut KonnextApp, msg: DriveMsg) -> Task<Message> {
    match msg {
        DriveMsg::AddFolder => {
            Task::perform(konnext_platform::pick_folder(), Message::DriveFolderPicked)
        }
        DriveMsg::RemoveFolder(folder_id) => {
            let _ = app
                .engine
                .send(EngineCommand::DriveRemoveFolder { folder_id });
            Task::none()
        }
        DriveMsg::ToggleReadOnly(folder_id) => {
            if let Some(row) = app
                .phase2
                .drive
                .folders
                .iter()
                .find(|f| f.folder_id == folder_id)
            {
                let _ = app.engine.send(EngineCommand::DriveSetReadOnly {
                    folder_id,
                    read_only: !row.read_only,
                });
            }
            Task::none()
        }
        DriveMsg::OpenConflict(folder_id, conflict_copy_path) => {
            if let Some(folder) = app
                .phase2
                .drive
                .folders
                .iter()
                .find(|f| f.folder_id == folder_id)
            {
                let full = PathBuf::from(&folder.path).join(&conflict_copy_path);
                let target_dir = full
                    .parent()
                    .map_or_else(|| PathBuf::from(&folder.path), PathBuf::from);
                if let Err(err) = open_dir_in_os(&target_dir) {
                    app.banner = Some((true, format!("Could not open folder: {err}")));
                }
            }
            Task::none()
        }
        DriveMsg::DismissConflict(folder_id, conflict_copy_path) => {
            let _ = app.engine.send(EngineCommand::DriveDismissConflict {
                folder_id,
                conflict_copy_path,
            });
            Task::none()
        }
        DriveMsg::Retry => {
            app.phase2.drive.error = None;
            let _ = app.engine.send(EngineCommand::DriveRescan);
            Task::none()
        }
    }
}

fn handle_drive_sync_now(app: &mut KonnextApp) {
    let Some(peer_fp) = active_connected_fp(app) else {
        app.banner = Some((
            true,
            "Connect a paired computer in Connection before syncing shared folders.".into(),
        ));
        return;
    };
    let _ = app.engine.send(EngineCommand::DriveSyncPeer { peer_fp });
    app.banner = Some((
        false,
        "Triggered two-way Drive sync with active peer.".into(),
    ));
}

fn handle_mount_msg(app: &mut KonnextApp, msg: MountMsg) -> Task<Message> {
    match msg {
        MountMsg::SelectShare(id) => app.phase2.mount.host.selected = Some(id),
        MountMsg::SetHostProtocol(p) => app.phase2.mount.host.protocol = p,
        MountMsg::SetHostReadOnly(ro) => app.phase2.mount.host.read_only = ro,
        MountMsg::StartHost | MountMsg::RetryHost => {
            if let Some(folder_id) = app.phase2.mount.host.selected {
                app.phase2.mount.host.state = HostState::Starting;
                let _ = app.engine.send(EngineCommand::MountStartHost {
                    folder_id,
                    protocol: app.phase2.mount.host.protocol,
                    read_only: app.phase2.mount.host.read_only,
                });
            }
        }
        MountMsg::StopHost => {
            let _ = app.engine.send(EngineCommand::MountStopHost);
            app.phase2.mount.host.state = HostState::Stopped;
        }
        MountMsg::CopyToken => {
            if let HostState::Running { token, .. } = &app.phase2.mount.host.state {
                let tok = token.clone();
                copy_without_rebroadcast(app, &tok);
                app.banner = Some((
                    false,
                    "Copied mount access token locally (not broadcast).".into(),
                ));
            }
        }
        MountMsg::OpenDrive => app.page = Page::Files,
        MountMsg::SelectPeer(id) => {
            app.phase2.mount.connect.selected_peer = Some(id);
            arm_selected_mount_offer(app);
            update_mount_preview(app);
        }
        MountMsg::SetConnectProtocol(p) => {
            app.phase2.mount.connect.protocol = p;
            update_mount_preview(app);
        }
        MountMsg::TokenChanged(tok) => {
            app.phase2.mount.connect.token = tok;
            update_mount_preview(app);
        }
        MountMsg::Connect | MountMsg::RetryConnect => return start_client_mount(app),
        MountMsg::Unmount => return start_client_unmount(app),
        MountMsg::Reload => {
            app.phase2.mount.error = None;
            arm_selected_mount_offer(app);
            let _ = app.engine.send(EngineCommand::DriveRescan);
        }
    }
    Task::none()
}

pub(crate) fn arm_selected_mount_offer(app: &KonnextApp) {
    if let Some(peer) = selected_mount_peer(app) {
        let _ = app.engine.send(EngineCommand::MountExpectOffer {
            peer_fp: peer.fingerprint,
        });
    }
}

fn selected_mount_peer(app: &KonnextApp) -> Option<&konnext_core::store::PairedPeer> {
    let sel = app.phase2.mount.connect.selected_peer.as_deref()?;
    app.peers.iter().find(|p| p.device_id == sel)
}

fn update_mount_preview(app: &mut KonnextApp) {
    let peer = selected_mount_peer(app);
    let host = peer
        .and_then(|p| p.last_addr)
        .map_or_else(|| "<peer-ip>".to_string(), |a| a.ip().to_string());
    let offered = peer.and_then(|p| app.phase2.peer_mount_offers.get(&p.fingerprint));
    let port_label = offered.map_or_else(|| "<port>".to_string(), |ep| ep.port.to_string());
    let preview = match app.phase2.mount.connect.protocol {
        MountProtocol::WebDav => format!("gio mount dav://{host}:{port_label}/"),
        MountProtocol::Sftp => format!("sshfs konnext@{host}:/ <mountpoint> -p {port_label}"),
        MountProtocol::Fuse => {
            let share = offered.map_or("share", |ep| ep.share_name.as_str());
            format!("konnext fuse://{host}/{share}")
        }
    };
    app.phase2.mount.connect.command = Some(preview);
}

fn start_client_mount(app: &mut KonnextApp) -> Task<Message> {
    let Some(peer) = selected_mount_peer(app).cloned() else {
        app.phase2.mount.connect.state =
            ConnectState::Error("Select a paired computer before mounting.".into());
        return Task::none();
    };
    let Some(host) = peer.last_addr.map(|a| a.ip().to_string()) else {
        app.phase2.mount.connect.state =
            ConnectState::Error("Selected peer has no reachable LAN address.".into());
        return Task::none();
    };
    let Some(endpoint) = app.phase2.peer_mount_offers.get(&peer.fingerprint).cloned() else {
        let _ = app.engine.send(EngineCommand::MountExpectOffer {
            peer_fp: peer.fingerprint,
        });
        app.phase2.mount.connect.state = ConnectState::Error(
            "No active mount offer from selected peer; start hosting on the peer first.".into(),
        );
        return Task::none();
    };
    let token = app.phase2.mount.connect.token.trim().to_string();
    let mp = std::env::temp_dir().join("konnext-client-mount");
    let built = build_client_mount_cmd(endpoint.protocol, &host, endpoint.port, &token, &mp);
    let (cmd, unmount_cmd, target_label) = match built {
        Ok(v) => v,
        Err(err) => {
            app.phase2.mount.connect.state = ConnectState::Error(err);
            return Task::none();
        }
    };
    app.phase2.active_unmount_cmd = unmount_cmd;
    app.phase2.mount.connect.state = ConnectState::Connecting;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || mount_fs::run(&cmd))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
            Ok(target_label)
        },
        Message::MountCommandFinished,
    )
}

fn build_client_mount_cmd(
    protocol: MountProtocol,
    host: &str,
    port: u16,
    token: &str,
    mp: &std::path::Path,
) -> Result<(MountCommand, Option<MountCommand>, String), String> {
    match protocol {
        MountProtocol::WebDav => {
            #[cfg(target_os = "windows")]
            {
                let cmd = mount_fs::net_use_mount('Z', host, port, token).map_err(|e| e.to_string())?;
                let un = mount_fs::net_use_unmount('Z').ok();
                Ok((cmd, un, "Z:\\".to_string()))
            }
            #[cfg(target_os = "macos")]
            {
                let _ = token;
                let cmd = mount_fs::mount_webdav_macos(host, port, "Konnext").map_err(|e| e.to_string())?;
                let un = mount_fs::umount_macos("Konnext").ok();
                Ok((cmd, un, "/Volumes/Konnext".to_string()))
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                let _ = token;
                let cmd = mount_fs::gio_mount_webdav(host, port, "/").map_err(|e| e.to_string())?;
                Ok((cmd, None, format!("dav://{host}:{port}/")))
            }
        }
        MountProtocol::Sftp => {
            let _ = std::fs::create_dir_all(mp);
            let cmd =
                mount_fs::sshfs_mount("konnext", host, port, mp, token).map_err(|e| e.to_string())?;
            let un = mount_fs::fusermount_unmount(mp).ok();
            Ok((cmd, un, mp.display().to_string()))
        }
        MountProtocol::Fuse => Err(
            "Direct remote FUSE session mount requires an active peer MountOffer; select WebDAV or SFTP."
                .into(),
        ),
    }
}

fn start_client_unmount(app: &mut KonnextApp) -> Task<Message> {
    let Some(cmd) = app.phase2.active_unmount_cmd.take() else {
        app.phase2.mount.connect.state = ConnectState::Disconnected;
        return Task::none();
    };
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || mount_fs::run(&cmd))
                .await
                .map_err(|e| e.to_string())?
                .map(|_| ())
                .map_err(|e| e.to_string())
        },
        Message::UnmountCommandFinished,
    )
}

fn handle_mirroring_msg(app: &mut KonnextApp, msg: MirroringMsg) {
    let prev_id = app.phase2.mirroring.stream_id;
    let Some(action) = app.phase2.mirroring.update(msg) else {
        return;
    };
    match action {
        MirroringAction::StartStream => {
            let Some(peer_fp) = active_connected_fp(app) else {
                let note =
                    "Connect a paired computer in Connection before starting screen mirroring.";
                app.phase2.mirroring.status = MirroringStatus::Error(note.to_owned());
                app.banner = Some((true, note.to_owned()));
                return;
            };
            let stream_id = Uuid::new_v4();
            app.phase2.mirroring.stream_id = Some(stream_id);
            let start = ScreenStreamStart {
                stream_id,
                source: ScreenSource::Monitor { monitor_id: 0 },
                format: FrameFormat::Png,
                max_fps: 15,
                max_width: 1920,
                max_height: 1080,
            };
            let _ = app
                .engine
                .send(EngineCommand::ScreenStartMirror { peer_fp, start });
        }
        MirroringAction::StopStream => {
            if let (Some(peer_fp), Some(stream_id)) = (active_connected_fp(app), prev_id) {
                let _ = app
                    .engine
                    .send(EngineCommand::ScreenStopMirror { peer_fp, stream_id });
            }
            app.phase2.mirroring.stream_id = None;
        }
        MirroringAction::SendAnnotation(action) => {
            if let (Some(peer_fp), Some(stream_id)) =
                (active_connected_fp(app), app.phase2.mirroring.stream_id)
            {
                let _ = app.engine.send(EngineCommand::ScreenAnnotate {
                    peer_fp,
                    stream_id,
                    action,
                });
            }
        }
    }
}

fn handle_share_screen_msg(app: &mut KonnextApp, msg: ShareScreenMsg) {
    let Some(action) = app.phase2.share_screen.update(msg) else {
        return;
    };
    match action {
        ShareScreenAction::RefreshMonitors => {
            let mons = enumerate_monitors();
            app.local_monitors.clone_from(&mons);
            app.phase2.share_screen.monitors = mons;
            app.phase2.share_screen.loading = false;
        }
        ShareScreenAction::StartMonitorStream { monitor_id } => {
            let Some(peer_fp) = active_connected_fp(app) else {
                app.phase2.share_screen.active_shared_monitor = None;
                let note = "Connect a paired computer before sharing a monitor.";
                app.phase2.share_screen.error = Some(note.to_owned());
                app.banner = Some((true, note.to_owned()));
                return;
            };
            app.phase2.shared_monitor_peer = Some(peer_fp);
            let _ = app.engine.send(EngineCommand::ShareStartMonitor {
                peer_fp,
                monitor_id,
            });
            app.banner = Some((
                false,
                format!("Sharing Monitor {} with connected peer.", monitor_id + 1),
            ));
        }
        ShareScreenAction::StopMonitorStream => {
            if let Some(peer_fp) = app
                .phase2
                .shared_monitor_peer
                .take()
                .or_else(|| active_connected_fp(app))
            {
                let _ = app.engine.send(EngineCommand::ShareStopMonitor { peer_fp });
            }
            app.banner = Some((false, "Stopped monitor share.".into()));
        }
        ShareScreenAction::SetExtendedDisplay(on) => {
            let _ = app.engine.send(EngineCommand::ShareSetExtended(on));
        }
        ShareScreenAction::ApplyVirtualDisplay(cfg) => {
            let _ = app
                .engine
                .send(EngineCommand::ShareApplyVirtualDisplay(cfg));
        }
        ShareScreenAction::RemoveVirtualDisplay(id) => {
            let _ = app
                .engine
                .send(EngineCommand::ShareRemoveVirtualDisplay(id));
        }
    }
}

fn handle_apps_msg(app: &mut KonnextApp, msg: AppsMsg) {
    let Some(action) = app.phase2.apps.update(msg) else {
        return;
    };
    let Some(peer_fp) = active_connected_fp(app) else {
        app.phase2.apps.loading = false;
        let note = "Connect a paired computer in Connection before browsing remote windows.";
        app.phase2.apps.error = Some(note.to_owned());
        app.banner = Some((true, note.to_owned()));
        return;
    };
    match action {
        AppsAction::RequestWindows => {
            let _ = app
                .engine
                .send(EngineCommand::AppsRequestWindows { peer_fp });
        }
        AppsAction::MoveWindow(cmd) => {
            if cmd.stream_to_peer {
                app.page = Page::Mirroring;
                app.phase2.mirroring.status = MirroringStatus::Connecting;
            }
            let _ = app
                .engine
                .send(EngineCommand::AppsMoveWindow { peer_fp, cmd });
        }
    }
}

fn handle_audio_msg(app: &mut KonnextApp, msg: AudioViewMsg) -> Task<Message> {
    match msg {
        AudioViewMsg::Refresh => {
            app.phase2.audio = probe_initial_audio_state();
            return refresh_now_playing_task();
        }
        AudioViewMsg::GrantPermission => {
            if let Some(peer) = app.active_peer().cloned() {
                let mut caps = peer.granted_caps;
                caps.grant(Capability::Audio);
                let _ = app.engine.send(EngineCommand::UpdatePeerCaps {
                    peer_fp: peer.fingerprint,
                    caps,
                });
                app.phase2.audio.status = AudioPageStatus::Ready;
            }
        }
        AudioViewMsg::ToggleOutputStream(on) => toggle_audio_stream(app, true, on),
        AudioViewMsg::ToggleInputStream(on) => toggle_audio_stream(app, false, on),
        AudioViewMsg::SelectOutputDevice(id) => {
            app.phase2.audio.selected_output = app
                .phase2
                .audio
                .outputs
                .iter()
                .find(|d| d.id == id)
                .cloned()
                .or_else(|| {
                    Some(AudioDeviceChoice {
                        id: id.clone(),
                        name: id,
                        is_default: false,
                    })
                });
        }
        AudioViewMsg::SelectInputDevice(id) => {
            app.phase2.audio.selected_input =
                app.phase2.audio.inputs.iter().find(|d| d.id == id).cloned();
        }
        AudioViewMsg::SetAppVolume {
            app_id,
            volume_percent,
        } => apply_audio_mixer_change(app, app_id, Some(volume_percent), None),
        AudioViewMsg::ToggleAppMute { app_id, muted } => {
            apply_audio_mixer_change(app, app_id, None, Some(muted));
        }
        AudioViewMsg::PlayerControl { player_id, action } => {
            let cmd = MprisControlCommand { player_id, action };
            if let Some(peer_fp) = active_connected_fp(app) {
                let _ = app.engine.send(EngineCommand::AudioRemoteMpris {
                    peer_fp,
                    cmd: cmd.clone(),
                });
            }
            return Task::perform(
                async move { control_now_playing(&cmd).await.map_err(|e| e.to_string()) },
                Message::AudioControlFinished,
            );
        }
    }
    Task::none()
}

fn toggle_audio_stream(app: &mut KonnextApp, is_output: bool, enabled: bool) {
    let Some(peer_fp) = active_connected_fp(app) else {
        app.banner = Some((
            true,
            "Connect a paired peer before streaming live PCM audio.".into(),
        ));
        return;
    };
    let dev_id = if is_output {
        app.phase2
            .audio
            .selected_output
            .as_ref()
            .map(|d| d.id.clone())
    } else {
        app.phase2
            .audio
            .selected_input
            .as_ref()
            .map(|d| d.id.clone())
    };
    let state = if enabled {
        StreamDirectionState::Streaming
    } else {
        StreamDirectionState::Stopped
    };
    if is_output {
        app.phase2.audio.output_stream = state;
    } else {
        app.phase2.audio.input_stream = state;
    }
    let _ = app.engine.send(EngineCommand::AudioSetStream {
        peer_fp,
        is_output,
        enabled,
        device_id: dev_id,
    });
}

fn apply_audio_mixer_change(
    app: &mut KonnextApp,
    app_id: String,
    vol: Option<u16>,
    muted: Option<bool>,
) {
    let existing = app
        .phase2
        .audio
        .mixer_apps
        .iter()
        .find(|a| a.app_id == app_id);
    let volume_percent = vol.unwrap_or_else(|| existing.map_or(100, |e| e.volume_percent));
    let is_muted = muted.unwrap_or_else(|| existing.is_some_and(|e| e.muted));
    let cmd = MixerUpdateCommand {
        app_id,
        volume_percent,
        muted: is_muted,
    };
    match apply_mixer_update(&cmd) {
        Ok(()) => {
            if let Ok(apps) = list_mixer_apps() {
                app.phase2.audio.mixer_apps = apps;
            }
        }
        Err(AudioError::Unsupported(reason)) => {
            app.phase2.audio.mixer_unsupported_reason = Some(reason.to_owned());
            app.banner = Some((true, format!("Mixer unsupported on this OS: {reason}")));
        }
        Err(err) => {
            app.banner = Some((true, format!("Mixer update failed: {err}")));
        }
    }
    if let Some(peer_fp) = active_connected_fp(app) {
        let _ = app
            .engine
            .send(EngineCommand::AudioRemoteMixer { peer_fp, cmd });
    }
}

fn refresh_now_playing_task() -> Task<Message> {
    Task::perform(
        async { list_now_playing().await.map_err(|e| e.to_string()) },
        Message::AudioNowPlayingLoaded,
    )
}

fn handle_camera_msg(app: &mut KonnextApp, msg: CameraViewMsg) {
    match msg {
        CameraViewMsg::RefreshDevices | CameraViewMsg::Retry => {
            let (cam, reader) = probe_initial_camera_state();
            app.phase2.camera = cam;
            app.phase2.gamepad_reader = reader;
            sync_phase2_peer_context(app);
        }
        CameraViewMsg::ToggleCameraShare { device_id, enabled } => {
            let Some(peer_fp) = active_connected_fp(app) else {
                app.banner = Some((
                    true,
                    "Connect a paired peer before sharing a camera stream.".into(),
                ));
                return;
            };
            if let Some(item) = app
                .phase2
                .camera
                .cameras
                .iter_mut()
                .find(|c| c.device_id == device_id)
            {
                item.sharing = enabled;
                let stream_id = if enabled {
                    let id = Uuid::new_v4();
                    app.phase2
                        .active_camera_streams
                        .insert(device_id.clone(), id);
                    id
                } else {
                    app.phase2
                        .active_camera_streams
                        .remove(&device_id)
                        .unwrap_or_else(Uuid::new_v4)
                };
                let control = CameraStreamControl {
                    stream_id,
                    device_id,
                    enabled,
                    width: item.max_width.max(640),
                    height: item.max_height.max(480),
                    fps: item.max_fps.clamp(1, 30),
                    format: FrameFormat::Rgba8,
                };
                let _ = app
                    .engine
                    .send(EngineCommand::CameraRequestRemote { peer_fp, control });
            }
        }
        CameraViewMsg::StartVirtualCamera => start_virtual_camera(app),
        CameraViewMsg::StopVirtualCamera => {
            app.phase2.vcam_writer = None;
            let (cam, _) = probe_initial_camera_state();
            app.phase2.camera.virtual_camera = cam.virtual_camera;
        }
        CameraViewMsg::CopyInstallHint => {
            copy_without_rebroadcast(app, V4L2LOOPBACK_INSTALL_HINT);
            app.banner = Some((false, "Copied v4l2loopback command locally.".into()));
        }
        CameraViewMsg::ToggleGamepadShare {
            controller_id,
            enabled,
        } => {
            if enabled {
                app.phase2.shared_gamepads.insert(controller_id);
            } else {
                app.phase2.shared_gamepads.remove(&controller_id);
            }
            if let Some(pad) = app
                .phase2
                .camera
                .gamepads
                .iter_mut()
                .find(|g| g.controller_id == controller_id)
            {
                pad.sharing = enabled;
            }
        }
    }
}

fn start_virtual_camera(app: &mut KonnextApp) {
    let devs = match find_virtual_cameras() {
        Ok(list) => list,
        Err(err) => {
            let msg = err.to_string();
            app.phase2.camera.virtual_camera = VirtualCameraState::Error {
                message: msg.clone(),
            };
            app.banner = Some((true, format!("Virtual camera unavailable: {msg}")));
            return;
        }
    };
    let Some(dev) = devs.into_iter().next() else {
        app.phase2.camera.virtual_camera = VirtualCameraState::DriverMissing {
            install_hint: V4L2LOOPBACK_INSTALL_HINT.to_owned(),
        };
        app.banner = Some((
            true,
            "No v4l2loopback virtual camera device found; load v4l2loopback first.".into(),
        ));
        return;
    };
    match VirtualCameraWriter::open(&dev.path, 640, 480) {
        Ok(writer) => {
            let st = writer.status();
            app.phase2.camera.virtual_camera = VirtualCameraState::Active {
                device_path: st.device.path.display().to_string(),
                card_name: st.device.card.clone(),
                width: st.width,
                height: st.height,
                format_label: "YUYV 4:2:2".to_owned(),
            };
            app.phase2.vcam_writer = Some(writer);
        }
        Err(err) => {
            let msg = err.to_string();
            app.phase2.camera.virtual_camera = VirtualCameraState::Error {
                message: msg.clone(),
            };
            app.banner = Some((true, format!("Could not open virtual camera: {msg}")));
        }
    }
}

fn poll_shared_gamepads(app: &mut KonnextApp) {
    if app.phase2.shared_gamepads.is_empty() {
        return;
    }
    let Some(peer_fp) = active_connected_fp(app) else {
        return;
    };
    let Some(reader) = &mut app.phase2.gamepad_reader else {
        return;
    };
    for dgram in reader.poll() {
        if let konnext_proto::message::KvmDatagram::GamepadInput { controller_id, .. } = dgram
            && app.phase2.shared_gamepads.contains(&controller_id)
        {
            let _ = app
                .engine
                .send(EngineCommand::GamepadSendDatagram { peer_fp, dgram });
        }
    }
}

fn handle_terminal_msg(app: &mut KonnextApp, msg: TerminalMsg) {
    let Some(action) = app.phase2.terminal.update(msg) else {
        return;
    };
    match action {
        TerminalAction::OpenSearch => app.search_open = true,
        TerminalAction::SetAllowIncoming(on) => set_allow_incoming_terminal(app, on),
        TerminalAction::TerminateHostedSessions => {
            let _ = app.engine.send(EngineCommand::TerminateHostedTerminals);
        }
        TerminalAction::OpenSession { cols, rows } => {
            let Some(peer_fp) = active_connected_fp(app) else {
                app.banner = Some((
                    true,
                    "Connect a paired computer before opening a remote terminal.".into(),
                ));
                return;
            };
            let _ = app.engine.send(EngineCommand::TerminalOpen {
                peer_fp,
                cols,
                rows,
            });
        }
        TerminalAction::CloseSession(session_id) => {
            let _ = app.engine.send(EngineCommand::TerminalClose { session_id });
        }
        TerminalAction::SendInput { session_id, bytes } => {
            let _ = app
                .engine
                .send(EngineCommand::TerminalInput { session_id, bytes });
        }
        TerminalAction::ResizeSession {
            session_id,
            cols,
            rows,
        } => {
            let _ = app.engine.send(EngineCommand::TerminalResize {
                session_id,
                cols,
                rows,
            });
        }
        TerminalAction::RetryConnection => {
            if let Some(peer) = app.active_peer().cloned()
                && let Some(addr) = peer.last_addr
            {
                let _ = app.engine.send(EngineCommand::ConnectPeer {
                    peer_fp: peer.fingerprint,
                    addr,
                });
            }
        }
    }
}

pub(crate) fn apply_phase2_engine_event(app: &mut KonnextApp, ev: EngineEvent) -> bool {
    match ev {
        EngineEvent::DriveStateUpdated { folders, conflicts } => {
            apply_drive_state_updated(app, folders, conflicts);
        }
        EngineEvent::MountHostChanged { port, token, error } => {
            app.phase2.mount.host.state = if let Some(err) = error {
                HostState::Error(err)
            } else if let (Some(port), Some(token)) = (port, token) {
                HostState::Running { port, token }
            } else {
                HostState::Stopped
            };
        }
        EngineEvent::MountOfferReceived { peer_fp, endpoint } => {
            let share_name = endpoint.share_name.clone();
            let port = endpoint.port;
            let proto = endpoint.protocol;
            app.phase2.peer_mount_offers.insert(peer_fp, endpoint);
            if selected_mount_peer(app).is_none_or(|p| p.fingerprint == peer_fp) {
                app.phase2.mount.connect.protocol = proto;
                update_mount_preview(app);
            }
            app.banner = Some((
                false,
                format!("Peer offered mount '{share_name}' on port {port}."),
            ));
        }
        EngineEvent::MountOfferRevoked { peer_fp } => {
            app.phase2.peer_mount_offers.remove(&peer_fp);
            update_mount_preview(app);
        }
        EngineEvent::ScreenFrameReceived(frame) => {
            app.phase2.mirroring.set_frame(&frame);
        }
        EngineEvent::ScreenAnnotationReceived(act) => {
            let _ = app
                .phase2
                .mirroring
                .update(MirroringMsg::RemoteAnnotation(act));
        }
        EngineEvent::AppWindowsReceived { windows, .. } => {
            app.phase2.apps.set_windows(windows);
        }
        EngineEvent::AudioMixerReceived(apps) => {
            app.phase2.audio.mixer_apps = apps;
        }
        EngineEvent::NowPlayingReceived(np) => {
            app.phase2
                .audio
                .now_playing
                .retain(|x| x.player_id != np.player_id);
            app.phase2.audio.now_playing.insert(0, np);
        }
        EngineEvent::CameraDevicesReceived(devs) => {
            app.phase2.camera.cameras = devs
                .into_iter()
                .map(|d| crate::views::camera_controller::CameraCardItem::from_info(d, false))
                .collect();
        }
        EngineEvent::CameraFrameReceived { meta, payload } => {
            if let Some(writer) = &mut app.phase2.vcam_writer {
                match meta.format {
                    FrameFormat::Rgba8 => {
                        if let Ok(yuyv) = rgba_to_yuyv(meta.width, meta.height, &payload) {
                            let _ = writer.write_frame(&yuyv);
                        }
                    }
                    FrameFormat::Jpeg => {
                        let _ = writer.write_frame(&payload);
                    }
                    _ => {}
                }
            }
        }
        EngineEvent::TerminalUpdated {
            allow_incoming,
            hosted_count,
            client,
        } => {
            app.config.allow_incoming_terminal = AllowIncomingTerminal(allow_incoming);
            app.phase2.terminal.allow_incoming_terminal = allow_incoming;
            app.phase2.terminal.hosted_session_count = hosted_count;
            app.phase2.terminal.sync_from_client(&client);
        }
        _ => return false,
    }
    true
}

fn apply_drive_state_updated(
    app: &mut KonnextApp,
    folders: Vec<konnext_core::drive::DriveFolderSummary>,
    conflicts: Vec<konnext_proto::drive::DriveConflictNotice>,
) {
    app.phase2.drive.error = None;
    app.phase2.drive.folders = folders
        .iter()
        .map(|f| FolderRow {
            folder_id: f.folder_id,
            name: f.name.clone(),
            path: f.path.display().to_string(),
            read_only: f.read_only,
            status: FolderStatus::Idle,
        })
        .collect();
    app.phase2.drive.conflicts = conflicts.into_iter().map(ConflictRow::from).collect();
    app.phase2.mount.host.shares = folders
        .into_iter()
        .map(|f| ShareChoice {
            folder_id: f.folder_id,
            name: f.name,
        })
        .collect();
    if app.phase2.mount.host.selected.is_none() {
        app.phase2.mount.host.selected = app.phase2.mount.host.shares.first().map(|s| s.folder_id);
    }
}
