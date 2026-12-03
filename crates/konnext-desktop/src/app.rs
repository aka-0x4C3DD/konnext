use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use iced::widget::{column, container, qr_code, row, text};
use iced::{Alignment, Element, Fill, Size, Subscription, Task, Theme, keyboard, time, window};
use konnext_core::engine::{EngineCommand, EngineEvent, KonnextEngine};
use konnext_core::kvm::PeerDockPlacement;
use konnext_platform::clipboard::PlatformClipboard;
use konnext_platform::display_kvm::connect_default_injector;
use konnext_platform::single_instance::{AcquireOutcome, SingleInstanceGuard};
use konnext_platform::theme::detect_desktop_theme;
use konnext_platform::tray_notify::{TrayCommand, is_tray_available, send_notification};

use crate::state::{KonnextApp, KvmActivity, Message, Page};
use crate::views::{self, card, secondary_btn, sidebar_view};

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub config_dir: PathBuf,
    pub port_override: Option<u16>,
}

pub fn run_gui(opts: LaunchOptions) -> iced::Result {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let bootstrap = rt.block_on(async move {
        let sock_path = opts.config_dir.join("konnext.sock");
        let guard = match SingleInstanceGuard::acquire(&sock_path).await {
            Ok(AcquireOutcome::SecondaryNotifiedPrimary) => return Ok(None),
            Ok(AcquireOutcome::Primary(g)) => Some(g),
            Err(err) => {
                tracing::warn!("single-instance guard disabled: {err}");
                None
            }
        };

        let tray_ok = is_tray_available().await;
        let detected = detect_desktop_theme().await;
        let (engine, ev_rx, snap) = KonnextEngine::spawn(opts.config_dir, opts.port_override)
            .await
            .expect("spawn KonnextEngine");

        #[cfg(target_os = "linux")]
        let tray_rx = if tray_ok {
            konnext_platform::tray_notify::spawn_tray()
                .await
                .ok()
                .map(|(handle, rx)| {
                    std::mem::forget(handle);
                    rx
                })
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let tray_rx = None;

        Ok::<_, iced::Error>(Some((
            engine, ev_rx, tray_rx, guard, tray_ok, detected, snap,
        )))
    })?;

    let Some((engine, ev_rx, tray_rx, guard, tray_ok, detected, snap)) = bootstrap else {
        return Ok(());
    };

    let _guard = rt.enter();
    let boot_cell = std::sync::Mutex::new(Some((ev_rx, tray_rx, guard)));
    iced::daemon(
        move || {
            let (ev_rx, tray_rx, guard) = boot_cell
                .lock()
                .expect("boot lock")
                .take()
                .expect("boot called once");
            let app = KonnextApp::from_bootstrap(
                engine.clone(),
                ev_rx,
                tray_rx,
                guard,
                tray_ok,
                detected,
                snap.clone(),
            );
            let (id, open_task) = window::open(window::Settings {
                size: Size::new(980.0, 680.0),
                min_size: Some(Size::new(760.0, 520.0)),
                exit_on_close_request: false,
                ..Default::default()
            });
            let mut app = app;
            app.main_window = Some(id);
            (app, open_task.map(Message::WindowOpened))
        },
        update,
        view,
    )
    .title(|app: &KonnextApp, _| format!("Konnext — {}", app.config.device_name))
    .theme(|app: &KonnextApp, _| app.tokens().to_iced_theme())
    .subscription(subscription)
    .run()
}

fn subscription(_app: &KonnextApp) -> Subscription<Message> {
    let engine_poll = time::every(Duration::from_millis(80)).map(|_| Message::EngineTick);
    let clip_poll = time::every(Duration::from_millis(900)).map(|_| Message::ClipboardPollTick);
    let close_req = window::close_requests().map(Message::WindowCloseRequested);
    let events = iced::event::listen_with(|event, _, _| match event {
        iced::Event::Keyboard(kb) => Some(Message::KeyShortcut(kb)),
        iced::Event::Window(window::Event::FileDropped(path)) => Some(Message::FileDropped(path)),
        _ => None,
    });
    Subscription::batch([engine_poll, clip_poll, close_req, events])
}

fn update(app: &mut KonnextApp, message: Message) -> Task<Message> {
    match message {
        Message::WindowOpened(id) => {
            app.main_window = Some(id);
            apply_platform_vibrancy(id);
            Task::none()
        }
        Message::WindowCloseRequested(id) => handle_close_request(app, id),
        Message::Navigate(page) => {
            app.page = page;
            app.search_open = false;
            Task::none()
        }
        Message::SelectPeer(fp) => {
            app.selected_peer = Some(fp);
            app.search_open = false;
            Task::none()
        }
        Message::EngineTick => drain_background(app),
        Message::ClipboardPollTick => {
            poll_local_clipboard(app);
            Task::none()
        }
        Message::TrayEvent(cmd) => handle_tray_cmd(app, cmd),
        Message::SingleInstanceRaise => raise_main_window(app),
        Message::FileDropped(path) => {
            app.shelf.stage_paths(&[path]);
            app.page = Page::Files;
            app.banner = Some((false, "Staged dropped file onto File Shelf.".into()));
            Task::none()
        }
        Message::KeyShortcut(kb) => handle_shortcut(app, &kb),
        other => handle_user_action(app, other),
    }
}

fn handle_close_request(app: &mut KonnextApp, id: window::Id) -> Task<Message> {
    if app.config.hide_to_tray && app.tray_status.is_available() {
        app.main_window = None;
        window::close(id)
    } else {
        let _ = app.engine.send(EngineCommand::Shutdown);
        iced::exit()
    }
}

fn handle_tray_cmd(app: &mut KonnextApp, cmd: TrayCommand) -> Task<Message> {
    match cmd {
        TrayCommand::ShowWindow => raise_main_window(app),
        TrayCommand::TogglePauseKvm => {
            app.kvm_activity = KvmActivity::from_paused(!app.kvm_activity.is_paused());
            Task::none()
        }
        TrayCommand::Quit => {
            let _ = app.engine.send(EngineCommand::Shutdown);
            iced::exit()
        }
    }
}

fn raise_main_window(app: &mut KonnextApp) -> Task<Message> {
    if let Some(id) = app.main_window {
        window::gain_focus(id)
    } else {
        let (id, open_task) = window::open(window::Settings {
            size: Size::new(980.0, 680.0),
            min_size: Some(Size::new(760.0, 520.0)),
            exit_on_close_request: false,
            ..Default::default()
        });
        app.main_window = Some(id);
        open_task.map(Message::WindowOpened)
    }
}

fn handle_shortcut(app: &mut KonnextApp, kb: &keyboard::Event) -> Task<Message> {
    if let keyboard::Event::KeyPressed { key, modifiers, .. } = kb {
        let cmd_or_ctrl = modifiers.control() || modifiers.logo();
        if cmd_or_ctrl && matches!(key.as_ref(), keyboard::Key::Character("k" | "K")) {
            app.search_open = !app.search_open;
            app.search_query.clear();
        } else if matches!(
            key.as_ref(),
            keyboard::Key::Named(keyboard::key::Named::Escape)
        ) {
            app.search_open = false;
        }
    }
    Task::none()
}

fn handle_user_action(app: &mut KonnextApp, msg: Message) -> Task<Message> {
    if handle_peer_action(app, &msg) {
        return Task::none();
    }
    handle_pref_or_file_action(app, msg)
}

fn handle_peer_action(app: &mut KonnextApp, msg: &Message) -> bool {
    match msg {
        Message::StartPairingHost => {
            let _ = app.engine.send(EngineCommand::StartPairingHost {
                granted_caps: app.join_caps,
            });
        }
        Message::CancelPairingHost => {
            app.host_sas = None;
            app.host_qr = None;
            let _ = app.engine.send(EngineCommand::CancelPairingHost);
        }
        Message::JoinAddrChanged(s) => app.join_addr.clone_from(s),
        Message::JoinSasChanged(s) => app.join_sas.clone_from(s),
        Message::ToggleJoinCap(cap, on) => {
            if *on {
                app.join_caps.grant(*cap);
            } else {
                app.join_caps.revoke(*cap);
            }
        }
        Message::PairWithPeerSubmitted => submit_pair(app),
        Message::UseDiscoveredPeer(d) => app.join_addr = d.addr.to_string(),
        Message::ConnectPeer(fp) => {
            if let Some(addr) = app
                .peers
                .iter()
                .find(|p| p.fingerprint == *fp)
                .and_then(|p| p.last_addr)
            {
                let _ = app
                    .engine
                    .send(EngineCommand::ConnectPeer { peer_fp: *fp, addr });
            } else {
                app.banner = Some((
                    true,
                    "No saved address for peer; wait for discovery or re-pair.".into(),
                ));
            }
        }
        Message::DisconnectPeer(fp) => {
            let _ = app
                .engine
                .send(EngineCommand::DisconnectPeer { peer_fp: *fp });
        }
        Message::TogglePeerCap(fp, cap, on) => {
            if let Some(peer) = app.peers.iter_mut().find(|p| p.fingerprint == *fp) {
                if *on {
                    peer.granted_caps.grant(*cap);
                } else {
                    peer.granted_caps.revoke(*cap);
                }
                let _ = app.engine.send(EngineCommand::UpdatePeerCaps {
                    peer_fp: *fp,
                    caps: peer.granted_caps,
                });
            }
        }
        Message::TogglePeerAutoAccept(fp, auto_accept) => {
            let _ = app.engine.send(EngineCommand::SetPeerAutoAcceptFiles {
                peer_fp: *fp,
                auto_accept: *auto_accept,
            });
        }
        Message::ForgetPeer(fp) => {
            let _ = app.engine.send(EngineCommand::ForgetPeer { peer_fp: *fp });
        }
        Message::DockPeerEdge(fp, edge) => dock_peer(app, *fp, *edge),
        _ => return false,
    }
    true
}

fn handle_pref_or_file_action(app: &mut KonnextApp, msg: Message) -> Task<Message> {
    match msg {
        Message::PortalMinChanged(s) => app.portal_min = s,
        Message::PortalMaxChanged(s) => app.portal_max = s,
        Message::JumpHotkeyChanged(s) => app.jump_hotkey = s,
        Message::ToggleKvmPaused(p) => app.kvm_activity = KvmActivity::from_paused(p),
        Message::ToggleClipSend(v) => app.clip_sync.send = v,
        Message::ToggleClipRecv(v) => app.clip_sync.recv = v,
        Message::ClipDraftChanged(s) => app.clip_draft = s,
        Message::SendClipDraft => send_clip_draft(app),
        Message::CopyHistoryItem(txt) => {
            if let Ok(mut cb) = PlatformClipboard::new() {
                let _ = cb.set_text(&txt);
                app.last_local_clip_hash = Some(*blake3::hash(txt.as_bytes()).as_bytes());
            }
        }
        Message::PickFilesRequested => {
            return Task::perform(konnext_platform::pick_files(), Message::FilesPicked);
        }
        Message::FilesPicked(paths) => {
            app.shelf.stage_paths(&paths);
            app.page = Page::Files;
        }
        Message::RemoveShelfItem(p) => app.shelf.remove_staged(&p),
        Message::ClearShelf => app.shelf.staged.clear(),
        Message::SendShelfToPeer => send_shelf_to_peer(app),
        Message::ToggleOfferAutoAccept(v) => app.offer_always_auto_accept = v,
        Message::RespondFileOffer(tid, accept) => {
            app.shelf.pending_offers.retain(|o| o.transfer_id != tid);
            let _ = app.engine.send(EngineCommand::RespondFileOffer {
                transfer_id: tid,
                accept,
                always_auto_accept: app.offer_always_auto_accept,
            });
            app.offer_always_auto_accept = false;
        }
        Message::PickReceiveFolderRequested => {
            return Task::perform(
                konnext_platform::pick_folder(),
                Message::ReceiveFolderPicked,
            );
        }
        Message::ReceiveFolderPicked(Some(dir)) => {
            app.config.receive_dir = dir;
            save_appearance(app);
        }
        Message::ThemePrefChanged(pref) => {
            app.config.theme_preference = pref;
            save_appearance(app);
        }
        Message::ColorModeChanged(mode) => {
            app.config.color_mode = mode;
            save_appearance(app);
        }
        Message::ToggleSubtleGlass(v) => {
            app.config.subtle_glass = v;
            save_appearance(app);
        }
        Message::ToggleHideToTray(v) => {
            app.config.hide_to_tray = v;
            save_appearance(app);
        }
        Message::DeviceNameChanged(s) => app.device_name_draft = s,
        Message::SaveSettings => {
            if !app.device_name_draft.trim().is_empty() {
                app.config.device_name = app.device_name_draft.trim().to_string();
            }
            save_appearance(app);
            app.banner = Some((false, "Settings saved.".into()));
        }
        Message::OpenSearch => app.search_open = true,
        Message::CloseSearch => app.search_open = false,
        Message::SearchQueryChanged(q) => app.search_query = q,
        Message::DismissBanner => app.banner = None,
        _ => {}
    }
    Task::none()
}

fn submit_pair(app: &mut KonnextApp) {
    let Ok(addr) = app.join_addr.trim().parse::<SocketAddr>() else {
        app.join_error = Some("Enter a valid IP:port (for example 192.168.1.42:47900).".into());
        return;
    };
    let sas = app.join_sas.trim().to_string();
    if sas.len() != 6 || !sas.bytes().all(|b| b.is_ascii_digit()) {
        app.join_error = Some("Enter the 6-digit SAS pairing code shown on the other desk.".into());
        return;
    }
    app.join_error = None;
    let _ = app.engine.send(EngineCommand::PairWithPeer {
        addr,
        sas_code: sas,
        requested_caps: app.join_caps,
    });
}

fn dock_peer(
    app: &mut KonnextApp,
    fp: konnext_proto::identity::CertFingerprint,
    edge: konnext_proto::message::ScreenEdge,
) {
    let min_norm = app
        .portal_min
        .trim()
        .parse::<f32>()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let max_norm = app
        .portal_max
        .trim()
        .parse::<f32>()
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let placement = PeerDockPlacement {
        peer_fp: fp,
        edge,
        remote_width: 1920,
        remote_height: 1080,
        portal: Some(konnext_core::kvm::CursorPortal { min_norm, max_norm }),
    };
    app.placements.retain(|p| p.peer_fp != fp);
    app.placements.push(placement.clone());
    let _ = app
        .engine
        .send(EngineCommand::DockPeerMonitor { placement });
}

fn send_clip_draft(app: &mut KonnextApp) {
    let text = app.clip_draft.trim().to_string();
    if text.is_empty() {
        return;
    }
    app.last_local_clip_hash = Some(*blake3::hash(text.as_bytes()).as_bytes());
    let _ = app.engine.send(EngineCommand::SendClipboardText { text });
    app.clip_draft.clear();
}

fn send_shelf_to_peer(app: &mut KonnextApp) {
    let Some(peer) = app.active_peer().cloned() else {
        return;
    };
    let paths: Vec<PathBuf> = app.shelf.staged.iter().map(|s| s.path.clone()).collect();
    if paths.is_empty() {
        return;
    }
    let _ = app.engine.send(EngineCommand::SendFiles {
        peer_fp: peer.fingerprint,
        paths,
        shelf_only: false,
    });
    app.shelf.staged.clear();
}

fn save_appearance(app: &KonnextApp) {
    let _ = app.engine.send(EngineCommand::SaveAppearance {
        device_name: app.config.device_name.clone(),
        theme_preference: app.config.theme_preference,
        color_mode: app.config.color_mode,
        subtle_glass: app.config.subtle_glass,
        hide_to_tray: app.config.hide_to_tray,
        receive_dir: app.config.receive_dir.clone(),
        auto_accept_cap_bytes: app.config.auto_accept_cap_bytes,
    });
}

fn poll_local_clipboard(app: &mut KonnextApp) {
    if !app.clip_sync.send || app.connected.is_empty() {
        return;
    }
    if let Ok(mut cb) = PlatformClipboard::new()
        && let Ok(text) = cb.get_text_guarded()
        && !text.is_empty()
    {
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        if app.last_local_clip_hash != Some(hash) {
            app.last_local_clip_hash = Some(hash);
            let _ = app.engine.send(EngineCommand::SendClipboardText { text });
        }
    }
}

fn drain_background(app: &mut KonnextApp) -> Task<Message> {
    let mut events = Vec::new();
    if let Some(rx) = &mut app.ev_rx {
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
    }
    for ev in events {
        apply_engine_event(app, ev);
    }

    let mut tray_cmds = Vec::new();
    if let Some(rx) = &mut app.tray_rx {
        while let Ok(cmd) = rx.try_recv() {
            tray_cmds.push(cmd);
        }
    }
    if let Some(cmd) = tray_cmds.into_iter().next() {
        return handle_tray_cmd(app, cmd);
    }

    if let Some(guard) = &mut app.single_instance_guard
        && guard.try_recv_wakeup().is_some()
    {
        return raise_main_window(app);
    }

    Task::none()
}

fn apply_engine_event(app: &mut KonnextApp, ev: EngineEvent) {
    match ev {
        EngineEvent::PairingHostReady { sas_code, qr_uri } => {
            app.host_sas = Some(sas_code);
            app.host_qr = qr_code::Data::new(&qr_uri).ok();
        }
        EngineEvent::PeerDiscovered(d) => {
            if !app
                .discovered
                .iter()
                .any(|x| x.fingerprint == d.fingerprint)
            {
                app.discovered.push(d);
            }
        }
        EngineEvent::PeerPaired(peer) => {
            app.host_sas = None;
            app.host_qr = None;
            app.selected_peer = Some(peer.fingerprint);
            app.banner = Some((false, format!("Paired with {}.", peer.device_name)));
            send_notification("Konnext", &format!("Paired with {}", peer.device_name));
        }
        EngineEvent::PeersUpdated(list) => app.peers = list,
        EngineEvent::SessionConnected(fp) => {
            app.connected.insert(fp);
        }
        EngineEvent::SessionDisconnected(fp) => {
            app.connected.remove(&fp);
        }
        EngineEvent::ClipboardUpdated(entry) => apply_remote_clipboard(app, entry),
        EngineEvent::IncomingFileOffer(offer) => {
            send_notification(
                "Konnext File Offer",
                &format!("{} wants to send files", offer.from_name),
            );
            app.shelf.pending_offers.push(offer);
            app.page = Page::Files;
        }
        EngineEvent::TransferUpdated(rec) => {
            app.transfers.retain(|t| t.transfer_id != rec.transfer_id);
            app.transfers.insert(0, rec);
        }
        EngineEvent::FileTransferCompleted { dest_path, .. } => {
            send_notification(
                "Konnext File Received",
                &format!("Saved to {}", dest_path.display()),
            );
            app.banner = Some((false, format!("Verified & saved {}", dest_path.display())));
        }
        EngineEvent::KvmReceived { event, .. } => {
            if !app.kvm_activity.is_paused()
                && let Ok(inj) = connect_default_injector()
            {
                let _ = inj.inject_reliable(&event);
            }
        }
        EngineEvent::KvmPointerReceived { dx, dy, .. } => {
            if !app.kvm_activity.is_paused()
                && let Ok(inj) = connect_default_injector()
            {
                let _ = inj.inject_relative_motion(dx, dy);
            }
        }
        EngineEvent::Notice(msg) => app.banner = Some((false, msg)),
        EngineEvent::Error(msg) => app.banner = Some((true, msg)),
    }
}

fn apply_remote_clipboard(app: &mut KonnextApp, entry: konnext_core::clipboard::ClipboardEntry) {
    if !app.clip_sync.recv {
        return;
    }
    app.last_local_clip_hash = Some(entry.blake3_hash);
    if let Ok(mut cb) = PlatformClipboard::new() {
        let _ = cb.set_text(&entry.text);
    }
    app.clip_history.push_front(entry);
    while app.clip_history.len() > 20 {
        app.clip_history.pop_back();
    }
}

fn view(app: &KonnextApp, _window: window::Id) -> Element<'_, Message> {
    let tokens = app.tokens();
    let page_body = match app.page {
        Page::Overview => views::overview::view(app, tokens),
        Page::Connection => views::connection::view(app, tokens),
        Page::KvmMap => views::kvm_map::view(app, tokens),
        Page::Clipboard => views::clipboard::view(app, tokens),
        Page::Files => views::files::view(app, tokens),
        Page::General => views::general::view(app, tokens),
    };

    let banner: Element<'_, Message> = if let Some((is_err, msg)) = &app.banner {
        let tint = if *is_err {
            tokens.danger
        } else {
            tokens.success
        };
        card(
            tokens,
            row![
                text(msg.as_str()).size(13).color(tint).width(Fill),
                secondary_btn(tokens, "Dismiss", Some(Message::DismissBanner)),
            ]
            .align_y(Alignment::Center),
        )
    } else {
        iced::widget::Space::new().height(0).into()
    };

    let content_col = if app.search_open {
        column![banner, views::search::view(app, tokens), page_body].spacing(12)
    } else {
        column![banner, page_body].spacing(12)
    };

    let main_area = container(content_col).padding(20).width(Fill).height(Fill);

    let bg = tokens.window_bg;
    let fg = tokens.text_primary;
    container(row![sidebar_view(app, tokens), main_area].height(Fill))
        .width(Fill)
        .height(Fill)
        .style(move |_: &Theme| container::Style {
            background: Some(iced::Background::Color(bg)),
            text_color: Some(fg),
            ..Default::default()
        })
        .into()
}

fn apply_platform_vibrancy(_id: window::Id) {
    // shortcut: native Windows Mica / macOS NSVisualEffectView attaches to window raw handle on those OSes.
}
