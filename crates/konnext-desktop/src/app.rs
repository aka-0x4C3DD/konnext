use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use iced::widget::{column, container, qr_code, row, text};
use iced::{Alignment, Element, Fill, Size, Subscription, Task, Theme, keyboard, time, window};
use konnext_core::activity::{ActivityCategory, ActivityItem};
use konnext_core::clipboard::{decode_and_verify_png, encode_rgba_to_png};
use konnext_core::engine::{EngineCommand, EngineEvent, KonnextEngine, now_millis};
use konnext_core::i18n::{TextKey, t};
use konnext_core::kvm::PeerDockPlacement;
use konnext_core::kvm_deep::EmergencyReturnShortcut;
use konnext_core::modmap::LogicalMod;
use konnext_core::notifications::{MirroredNotification, normalize_app_key};
use konnext_core::otp::extract_otp;
use konnext_platform::battery_power::probe_battery_status;
use konnext_platform::clipboard::PlatformClipboard;
use konnext_platform::display_kvm::connect_default_injector;
use konnext_platform::os_open::{open_dir_in_os, open_konnext_github_url};
use konnext_platform::single_instance::{AcquireOutcome, InstanceSignal, SingleInstanceGuard};
use konnext_platform::theme::detect_desktop_theme;
use konnext_platform::tray_notify::{TrayCommand, is_tray_available, send_notification};
use konnext_platform::updater::check_github_latest_release;
use konnext_proto::message::{KvmReliableEvent, MAX_DROP_FILE_BYTES, MouseButton};
use konnext_proto::screen::AppWindowInfo;
use uuid::Uuid;

use crate::app_phase2::{apply_phase2_engine_event, sync_phase2_peer_context, update_phase2};
use crate::cli_send::SendIpcServer;
use crate::state::{
    DropTargetScope, KonnextApp, KvmActivity, Message, ModSlot, Page, TroubleshooterView,
    UpdateCheckState, WindowKind,
};
use crate::views::{self, card, secondary_btn, sidebar_view};

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub config_dir: PathBuf,
    pub port_override: Option<u16>,
}

type GuiBootstrapPayload = (
    konnext_core::engine::EngineHandle,
    tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    Option<tokio::sync::mpsc::UnboundedReceiver<TrayCommand>>,
    Option<SingleInstanceGuard>,
    Option<SendIpcServer>,
    bool,
    konnext_platform::theme::DetectedTheme,
    konnext_core::engine::EngineSnapshot,
    bool,
);

async fn bootstrap_gui_async(
    opts: LaunchOptions,
) -> Result<Option<GuiBootstrapPayload>, iced::Error> {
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
    let send_ipc = SendIpcServer::bind(&opts.config_dir).ok();
    let port_override = opts.port_override;
    let (engine, ev_rx, snap) = KonnextEngine::spawn(opts.config_dir, port_override)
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

    Ok(Some((
        engine,
        ev_rx,
        tray_rx,
        guard,
        send_ipc,
        tray_ok,
        detected,
        snap,
        port_override.is_none(),
    )))
}

pub fn run_gui(opts: LaunchOptions) -> iced::Result {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let Some((
        engine,
        ev_rx,
        tray_rx,
        guard,
        send_ipc,
        tray_ok,
        detected,
        snap,
        use_real_user_drivers,
    )) = rt.block_on(bootstrap_gui_async(opts))?
    else {
        return Ok(());
    };

    let _guard = rt.enter();
    let boot_cell = std::sync::Mutex::new(Some((ev_rx, tray_rx, guard, send_ipc)));
    iced::daemon(
        move || {
            let (ev_rx, tray_rx_opt, guard, send_ipc) = boot_cell
                .lock()
                .expect("boot lock")
                .take()
                .expect("boot called once");
            #[cfg(not(target_os = "linux"))]
            let tray_rx = if tray_ok {
                tray_rx_opt.or_else(|| {
                    konnext_platform::tray_notify::spawn_desktop_tray()
                        .ok()
                        .map(|(_, rx)| rx)
                })
            } else {
                tray_rx_opt
            };
            #[cfg(target_os = "linux")]
            let tray_rx = tray_rx_opt;
            let mut app = KonnextApp::from_bootstrap(
                engine.clone(),
                ev_rx,
                tray_rx,
                guard,
                tray_ok,
                detected,
                snap.clone(),
            );
            if use_real_user_drivers {
                app.use_platform_user_drivers();
            }
            app.send_ipc = send_ipc;
            app.windows.clear();
            let (id, open_task) = window::open(window::Settings {
                size: Size::new(1080.0, 740.0),
                min_size: Some(Size::new(820.0, 540.0)),
                exit_on_close_request: false,
                ..Default::default()
            });
            app.main_window = Some(id);
            app.main_window_id = Some(id);
            app.windows.insert(id, WindowKind::Main);
            (app, open_task.map(Message::WindowOpened))
        },
        update,
        view,
    )
    .title(window_title)
    .theme(|app: &KonnextApp, _| app.tokens().to_iced_theme())
    .subscription(subscription)
    .run()
}

#[must_use]
pub fn window_title(app: &KonnextApp, id: window::Id) -> String {
    let locale = app.locale();
    match app.windows.get(&id) {
        Some(WindowKind::Main) | None => format!("Konnext — {}", app.config.device_name),
        Some(WindowKind::MirrorViewer) => {
            format!("Konnext — {}", t(locale, TextKey::MirrorViewerTitle))
        }
        Some(WindowKind::RemoteApp { title, .. }) => {
            format!("{} — {}", title, t(locale, TextKey::RemoteAppTitle))
        }
        Some(WindowKind::PhoneApp { title, .. }) => {
            format!("{} — {}", title, t(locale, TextKey::NavPhoneApps))
        }
        Some(WindowKind::FloatingFileShelf) => t(locale, TextKey::FloatingShelfTitle).to_string(),
    }
}

fn subscription(app: &KonnextApp) -> Subscription<Message> {
    let mut subs = vec![
        time::every(Duration::from_millis(80)).map(|_| Message::EngineTick),
        time::every(Duration::from_millis(900)).map(|_| Message::ClipboardPollTick),
        window::close_requests().map(Message::WindowCloseRequested),
        iced::event::listen_with(|event, _, _| match event {
            iced::Event::Keyboard(kb) => Some(Message::KeyShortcut(kb)),
            iced::Event::Window(window::Event::FileDropped(path)) => {
                Some(Message::FileDropped(path))
            }
            _ => None,
        }),
    ];
    if !app.phase2.shared_gamepads.is_empty() {
        subs.push(time::every(Duration::from_millis(50)).map(|_| Message::GamepadPollTick));
    }
    if app.config.auto_check_updates {
        subs.push(time::every(Duration::from_hours(6)).map(|_| Message::AutoUpdateTick));
    }
    Subscription::batch(subs)
}

pub fn update_app(app: &mut KonnextApp, message: Message) -> Task<Message> {
    update(app, message)
}

fn update(app: &mut KonnextApp, message: Message) -> Task<Message> {
    match message {
        Message::WindowOpened(id) => {
            if matches!(app.windows.get(&id), Some(WindowKind::Main)) || app.main_window.is_none() {
                app.main_window = Some(id);
                app.main_window_id = Some(id);
                app.windows.entry(id).or_insert(WindowKind::Main);
            }
            let dark = app.tokens().mode == konnext_platform::theme::ColorMode::Dark;
            apply_platform_vibrancy(id, dark, app.config.subtle_glass)
        }
        Message::WindowClosed(id) => cleanup_closed_window(app, id),
        Message::WindowCloseRequested(id) => handle_close_request(app, id),
        Message::CloseFloatingWindow(id) => close_secondary_window(app, id),
        Message::OpenMirrorPopOut => open_mirror_popout_window(app),
        Message::OpenAppPopOut(wid) => {
            if let Some(info) = app
                .phase2
                .apps
                .windows
                .iter()
                .find(|w| w.window_id == wid)
                .cloned()
            {
                app.phase2.apps.popped_windows.insert(wid);
                open_remote_app_window(app, &info)
            } else {
                Task::none()
            }
        }
        Message::OpenFloatingFileShelf => open_floating_file_shelf(app),
        Message::Navigate(page) => {
            if app.is_page_enabled(page) {
                app.page = page;
                if page == Page::Mount {
                    crate::app_phase2::arm_selected_mount_offer(app);
                }
            }
            app.search_open = false;
            Task::none()
        }
        Message::SelectPeer(fp) => {
            app.selected_peer = Some(fp);
            app.search_open = false;
            sync_phase2_peer_context(app);
            if !app.is_page_enabled(app.page) {
                app.page = Page::Overview;
            }
            Task::none()
        }
        Message::EngineTick => drain_background(app),
        Message::ClipboardPollTick => {
            poll_local_clipboard(app);
            app.battery_poll_ticks = app.battery_poll_ticks.wrapping_add(1);
            if app.battery_poll_ticks.is_multiple_of(34) && !app.connected.is_empty() {
                let bat = probe_battery_status();
                app.local_battery = Some(bat);
                let _ = app.engine.send(EngineCommand::BroadcastBattery(bat));
            }
            Task::none()
        }
        Message::AutoUpdateTick => trigger_update_check(app),
        Message::TrayEvent(cmd) => handle_tray_cmd(app, cmd),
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
    if !matches!(app.windows.get(&id), Some(WindowKind::Main) | None) {
        return close_secondary_window(app, id);
    }
    if app.config.hide_to_tray && app.tray_status.is_available() {
        app.main_window = None;
        app.main_window_id = None;
        app.windows.remove(&id);
        window::close(id)
    } else {
        let _ = app.engine.send(EngineCommand::Shutdown);
        iced::exit()
    }
}

fn cleanup_closed_window(app: &mut KonnextApp, id: window::Id) -> Task<Message> {
    if let Some(kind) = app.windows.remove(&id) {
        match kind {
            WindowKind::Main => {
                app.main_window = None;
                app.main_window_id = None;
            }
            WindowKind::MirrorViewer => {
                app.phase2.mirroring.popped_out = false;
            }
            WindowKind::RemoteApp { window_id, .. } => {
                app.phase2.apps.popped_windows.remove(&window_id);
            }
            WindowKind::PhoneApp { app_id, .. } => {
                if let Some(peer_fp) = app.active_peer().map(|p| p.fingerprint)
                    && let Some(st) = app.phone.sessions.get_mut(&peer_fp)
                {
                    st.launched_app_windows.remove(&app_id);
                }
            }
            WindowKind::FloatingFileShelf => {}
        }
    }
    Task::none()
}

fn close_secondary_window(app: &mut KonnextApp, id: window::Id) -> Task<Message> {
    let _ = cleanup_closed_window(app, id);
    window::close(id)
}

pub(crate) fn close_matching_windows(
    app: &mut KonnextApp,
    pred: impl Fn(&WindowKind) -> bool,
) -> Task<Message> {
    let ids: Vec<window::Id> = app
        .windows
        .iter()
        .filter(|(_, k)| pred(k))
        .map(|(id, _)| *id)
        .collect();
    if ids.is_empty() {
        return Task::none();
    }
    let mut tasks = Vec::with_capacity(ids.len());
    for id in ids {
        tasks.push(close_secondary_window(app, id));
    }
    Task::batch(tasks)
}

pub(crate) fn open_mirror_popout_window(app: &mut KonnextApp) -> Task<Message> {
    if let Some((&id, _)) = app
        .windows
        .iter()
        .find(|(_, k)| matches!(k, WindowKind::MirrorViewer))
    {
        return window::gain_focus(id);
    }
    app.phase2.mirroring.popped_out = true;
    let (id, task) = window::open(window::Settings {
        size: Size::new(980.0, 620.0),
        min_size: Some(Size::new(540.0, 360.0)),
        ..Default::default()
    });
    app.windows.insert(id, WindowKind::MirrorViewer);
    task.map(Message::WindowOpened)
}

pub(crate) fn open_remote_app_window(app: &mut KonnextApp, win: &AppWindowInfo) -> Task<Message> {
    let target_wid = win.window_id;
    if let Some((&id, _)) = app.windows.iter().find(
        |(_, k)| matches!(k, WindowKind::RemoteApp { window_id, .. } if *window_id == target_wid),
    ) {
        return window::gain_focus(id);
    }
    app.phase2.apps.popped_windows.insert(target_wid);
    let (id, task) = window::open(window::Settings {
        size: Size::new(880.0, 580.0),
        min_size: Some(Size::new(420.0, 300.0)),
        ..Default::default()
    });
    app.windows.insert(
        id,
        WindowKind::RemoteApp {
            window_id: target_wid,
            title: format!("{} — {}", win.app_name, win.title),
        },
    );
    task.map(Message::WindowOpened)
}

pub(crate) fn open_floating_file_shelf(app: &mut KonnextApp) -> Task<Message> {
    if let Some((&id, _)) = app
        .windows
        .iter()
        .find(|(_, k)| matches!(k, WindowKind::FloatingFileShelf))
    {
        return window::gain_focus(id);
    }
    let (id, task) = window::open(window::Settings {
        size: Size::new(460.0, 380.0),
        min_size: Some(Size::new(360.0, 260.0)),
        ..Default::default()
    });
    app.windows.insert(id, WindowKind::FloatingFileShelf);
    task.map(Message::WindowOpened)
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
            size: Size::new(1080.0, 740.0),
            min_size: Some(Size::new(820.0, 540.0)),
            exit_on_close_request: false,
            ..Default::default()
        });
        app.main_window = Some(id);
        app.main_window_id = Some(id);
        app.windows.insert(id, WindowKind::Main);
        open_task.map(Message::WindowOpened)
    }
}

fn handle_shortcut(app: &mut KonnextApp, kb: &keyboard::Event) -> Task<Message> {
    if let keyboard::Event::KeyPressed { key, modifiers, .. } = kb {
        let mut tokens_pressed = Vec::new();
        if modifiers.control() {
            tokens_pressed.push("Ctrl".to_string());
        }
        if modifiers.alt() {
            tokens_pressed.push("Alt".to_string());
        }
        if modifiers.shift() {
            tokens_pressed.push("Shift".to_string());
        }
        if modifiers.logo() {
            tokens_pressed.push("Cmd".to_string());
        }
        let key_token = match key.as_ref() {
            keyboard::Key::Named(keyboard::key::Named::Escape) => Some("Esc".to_string()),
            keyboard::Key::Character(s) => Some(s.to_uppercase()),
            _ => None,
        };
        if let Some(tok) = key_token {
            tokens_pressed.push(tok.clone());
            if app.jump_recorder.is_recording() {
                for p in &tokens_pressed {
                    app.jump_recorder.record_key(p);
                }
                return Task::none();
            }
        }

        if let Ok(emergency) =
            EmergencyReturnShortcut::parse(&app.config.keyboard.emergency_return_hotkey)
            && emergency.matches(&tokens_pressed)
        {
            release_all_remote_modifiers(app);
            app.page = Page::Overview;
            app.banner = Some((
                false,
                format!(
                    "{}: {}",
                    t(app.locale(), TextKey::EmergencyReturnAction),
                    emergency.label()
                ),
            ));
            return Task::none();
        }

        if modifiers.control()
            && modifiers.alt()
            && matches!(key.as_ref(), keyboard::Key::Character("c" | "C"))
        {
            let copied = app.shelf.copy_selection(&app.selected_file_candidates);
            app.banner = Some((false, format!("Copied {copied} selected file(s).")));
            return Task::none();
        }
        if modifiers.control()
            && modifiers.alt()
            && matches!(key.as_ref(), keyboard::Key::Character("v" | "V"))
        {
            let pasted = app.shelf.paste_selection_to_shelf();
            app.banner = Some((false, format!("Pasted {} file(s) to shelf.", pasted.len())));
            return open_floating_file_shelf(app);
        }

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
    if handle_peer_action(app, &msg)
        || handle_kvm_remote_action(app, &msg)
        || handle_comms_action(app, &msg)
    {
        return Task::none();
    }
    if let Message::Phone(phone_msg) = msg {
        return crate::app_phone::handle_phone_message(app, phone_msg);
    }
    if let Message::Phase4(phase4_msg) = msg {
        return crate::app_phase4::update_phase4(app, phase4_msg);
    }
    if let Some(task) = update_phase2(app, msg.clone()) {
        return task;
    }
    handle_files_settings_about(app, msg)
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
        Message::ConnectPeer(fp) => connect_saved_peer(app, *fp),
        Message::DisconnectPeer(fp) => {
            let _ = app
                .engine
                .send(EngineCommand::DisconnectPeer { peer_fp: *fp });
        }
        Message::TogglePeerCap(fp, cap, on) => {
            toggle_peer_cap(app, *fp, *cap, *on);
            sync_phase2_peer_context(app);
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
        Message::ToggleTroubleshooter => {
            app.troubleshooter = if app.troubleshooter.is_expanded() {
                TroubleshooterView::Collapsed
            } else {
                app.lan_ips = konnext_net::discovery::local_lan_ips();
                TroubleshooterView::Expanded
            };
        }
        Message::RefreshDiagnostics => {
            app.lan_ips = konnext_net::discovery::local_lan_ips();
            let _ = app.engine.send(EngineCommand::BroadcastDiscovery);
            app.banner = Some((false, "Diagnostics & LAN discovery refreshed.".into()));
        }
        _ => return false,
    }
    true
}

fn connect_saved_peer(app: &mut KonnextApp, fp: konnext_proto::identity::CertFingerprint) {
    if let Some(addr) = app
        .peers
        .iter()
        .find(|p| p.fingerprint == fp)
        .and_then(|p| p.last_addr)
    {
        let _ = app
            .engine
            .send(EngineCommand::ConnectPeer { peer_fp: fp, addr });
    } else {
        app.banner = Some((
            true,
            "No saved address for peer; wait for discovery or re-pair.".into(),
        ));
    }
}

fn toggle_peer_cap(
    app: &mut KonnextApp,
    fp: konnext_proto::identity::CertFingerprint,
    cap: konnext_proto::Capability,
    on: bool,
) {
    if let Some(peer) = app.peers.iter_mut().find(|p| p.fingerprint == fp) {
        if on {
            peer.granted_caps.grant(cap);
        } else {
            peer.granted_caps.revoke(cap);
        }
        let _ = app.engine.send(EngineCommand::UpdatePeerCaps {
            peer_fp: fp,
            caps: peer.granted_caps,
        });
    }
}

fn handle_kvm_remote_action(app: &mut KonnextApp, msg: &Message) -> bool {
    match msg {
        Message::DockPeerEdge(fp, edge) => dock_peer(app, *fp, *edge),
        Message::PortalMinChanged(s) => app.portal_min.clone_from(s),
        Message::PortalMaxChanged(s) => app.portal_max.clone_from(s),
        Message::ToggleKvmPaused(p) => app.kvm_activity = KvmActivity::from_paused(*p),
        Message::EdgeGateChanged(gate) => {
            app.config.mouse.edge_gate = *gate;
            save_config(app);
        }
        Message::WheelScaleChanged(scale) => {
            app.config.mouse.wheel_scale_percent = *scale;
            save_config(app);
        }
        Message::ToggleLockCursor(lock) => {
            app.config.mouse.lock_cursor = *lock;
            save_config(app);
        }
        Message::ToggleSwapCtrlSuper(swap) => {
            app.config.keyboard.swap_ctrl_super = *swap;
            save_config(app);
        }
        Message::ModSlotChanged(slot, target) => {
            set_mod_slot(&mut app.config.keyboard, *slot, *target);
            save_config(app);
        }
        Message::ToggleShortcutsFollow(v) => {
            app.config.keyboard.shortcuts_follow_pointer = *v;
            save_config(app);
        }
        Message::JumpHotkeyChanged(s) => {
            app.jump_hotkey.clone_from(s);
            app.config.keyboard.jump_hotkey.clone_from(s);
            save_config(app);
        }
        Message::ReleaseStuckModifiers => release_all_remote_modifiers(app),
        Message::RemotePointerDelta(dx, dy) => send_remote_pointer_delta(app, *dx, *dy),
        Message::RemoteMouseClick(btn) => send_remote_click(app, *btn),
        Message::RemoteKeyPress(scancode) => send_remote_key(app, *scancode),
        Message::RemoteTextDraftChanged(s) => app.remote_text_draft.clone_from(s),
        Message::SendRemoteTextKeys => {
            let txt = app.remote_text_draft.trim().to_string();
            if !txt.is_empty() {
                app.last_local_clip_hash = Some(*blake3::hash(txt.as_bytes()).as_bytes());
                let _ = app
                    .engine
                    .send(EngineCommand::SendClipboardText { text: txt });
                app.remote_text_draft.clear();
                app.banner = Some((false, "Sent text to connected peer clipboard.".into()));
            }
        }
        Message::PortalReturnModeChanged(_)
        | Message::ToggleReturnThroughAnyPortal(_)
        | Message::ToggleShakeFindPointer(_)
        | Message::TriggerShakeFindPointerTest
        | Message::ToggleShakeFileShelf(_)
        | Message::ToggleEdgeDragFiles(_)
        | Message::ToggleEdgeDragWindows(_)
        | Message::EdgeDragKeyChanged(_)
        | Message::ToggleTrackpadGestures(_)
        | Message::SendTrackpadGestureTest(_)
        | Message::EmergencyReturnDraftChanged(_)
        | Message::SaveEmergencyReturn
        | Message::StartJumpRecord(_)
        | Message::StopJumpRecord
        | Message::ClearJumpChord(_)
        | Message::ToggleMediaKeys(_)
        | Message::SendMediaKeyTest(_) => return handle_kvm_deep_action(app, msg),
        _ => return false,
    }
    true
}

fn handle_kvm_deep_action(app: &mut KonnextApp, msg: &Message) -> bool {
    match msg {
        Message::PortalReturnModeChanged(mode) => {
            app.config.mouse.portal_return_mode = *mode;
            save_config(app);
            if let Some(peer) = app.active_peer()
                && app.connected.contains(&peer.fingerprint)
            {
                let _ = app.engine.send(EngineCommand::SendPortalReturnPolicy {
                    peer_fp: peer.fingerprint,
                    mode: *mode,
                });
            }
        }
        Message::ToggleReturnThroughAnyPortal(on) => {
            app.config.mouse.return_through_any_portal = *on;
            save_config(app);
        }
        Message::ToggleShakeFindPointer(on) => {
            app.config.mouse.shake_to_find_pointer = *on;
            save_config(app);
        }
        Message::TriggerShakeFindPointerTest => {
            for (idx, x) in [100.0, 220.0, 90.0, 230.0, 85.0, 240.0]
                .into_iter()
                .enumerate()
            {
                if app
                    .shake_pointer_detector
                    .observe(x, 200.0, 1000 + (idx as u64) * 35)
                    == Some(konnext_core::kvm_deep::ShakeTrigger::FindPointer)
                {
                    app.pointer_highlight_until_ms = Some(now_millis() + 1500);
                    app.banner = Some((
                        false,
                        t(app.locale(), TextKey::PointerHighlighted).to_string(),
                    ));
                }
            }
        }
        Message::ToggleShakeFileShelf(on) => {
            app.config.mouse.shake_to_open_shelf = *on;
            save_config(app);
        }
        Message::ToggleEdgeDragFiles(on) => {
            app.config.mouse.edge_drag_files = *on;
            save_config(app);
        }
        Message::ToggleEdgeDragWindows(on) => {
            app.config.mouse.edge_drag_windows = *on;
            save_config(app);
        }
        Message::EdgeDragKeyChanged(k) => {
            app.config.mouse.edge_drag_key = *k;
            save_config(app);
        }
        Message::ToggleTrackpadGestures(on) => {
            app.config.mouse.trackpad_gestures_enabled = *on;
            save_config(app);
        }
        Message::SendTrackpadGestureTest(gesture) => {
            if let Some(peer) = app.active_peer()
                && app.connected.contains(&peer.fingerprint)
            {
                let _ = app.engine.send(EngineCommand::SendTrackpadGesture {
                    peer_fp: peer.fingerprint,
                    gesture: *gesture,
                });
            }
        }
        other => return handle_keyboard_deep_action(app, other),
    }
    true
}

fn handle_keyboard_deep_action(app: &mut KonnextApp, msg: &Message) -> bool {
    match msg {
        Message::EmergencyReturnDraftChanged(s) => app.emergency_return_draft.clone_from(s),
        Message::SaveEmergencyReturn => {
            match EmergencyReturnShortcut::parse(&app.emergency_return_draft) {
                Ok(parsed) => {
                    let norm = parsed.label();
                    app.config.keyboard.emergency_return_hotkey = norm.clone();
                    app.emergency_return_draft = norm;
                    save_config(app);
                    app.banner = Some((false, "Saved Emergency Return shortcut.".into()));
                }
                Err(err) => app.banner = Some((true, err.to_string())),
            }
        }
        Message::StartJumpRecord(dev) => {
            app.jump_device_target.clone_from(dev);
            app.jump_recorder.start(dev);
        }
        Message::StopJumpRecord => match app.jump_recorder.finish() {
            Ok(chord) => {
                app.config
                    .keyboard
                    .jump_chords
                    .insert(app.jump_device_target.clone(), chord.keys().to_vec());
                save_config(app);
                app.banner = Some((
                    false,
                    format!(
                        "Saved Jump chord {} for {}",
                        chord.format_label(),
                        app.jump_device_target
                    ),
                ));
            }
            Err(err) => app.banner = Some((true, err.to_string())),
        },
        Message::ClearJumpChord(dev) => {
            app.jump_recorder.cancel();
            app.config.keyboard.jump_chords.remove(dev);
            save_config(app);
        }
        Message::ToggleMediaKeys(on) => {
            app.config.keyboard.forward_media_keys = *on;
            save_config(app);
        }
        Message::SendMediaKeyTest(action) => {
            if let Some(peer) = app.active_peer()
                && app.connected.contains(&peer.fingerprint)
            {
                let _ = app.engine.send(EngineCommand::SendMediaKey {
                    peer_fp: peer.fingerprint,
                    action: *action,
                });
            }
        }
        _ => return false,
    }
    true
}

fn set_mod_slot(kb: &mut konnext_core::modmap::KeyboardConfig, slot: ModSlot, target: LogicalMod) {
    match slot {
        ModSlot::Ctrl => kb.ctrl_to = target,
        ModSlot::Super => kb.super_to = target,
        ModSlot::Alt => kb.alt_to = target,
        ModSlot::Shift => kb.shift_to = target,
    }
}

fn release_all_remote_modifiers(app: &mut KonnextApp) {
    for fp in &app.connected {
        let _ = app.engine.send(EngineCommand::SendKvmReliable {
            peer_fp: *fp,
            event: KvmReliableEvent::ReleaseAllModifiers,
        });
    }
    app.banner = Some((false, "Sent ReleaseAllModifiers to connected peers.".into()));
}

fn send_remote_pointer_delta(app: &mut KonnextApp, dx: i64, dy: i64) {
    let Some(fp) = app
        .active_peer()
        .map(|p| p.fingerprint)
        .filter(|fp| app.connected.contains(fp))
    else {
        return;
    };
    app.remote_pointer_seq = app.remote_pointer_seq.saturating_add(1);
    app.remote_total_dx = app.remote_total_dx.saturating_add(dx);
    app.remote_total_dy = app.remote_total_dy.saturating_add(dy);
    let _ = app.engine.send(EngineCommand::SendKvmPointerDelta {
        peer_fp: fp,
        session_epoch: 1,
        seq: app.remote_pointer_seq,
        total_dx: app.remote_total_dx,
        total_dy: app.remote_total_dy,
    });
}

fn send_remote_click(app: &KonnextApp, button: MouseButton) {
    let Some(fp) = app
        .active_peer()
        .map(|p| p.fingerprint)
        .filter(|fp| app.connected.contains(fp))
    else {
        return;
    };
    let _ = app.engine.send(EngineCommand::SendKvmReliable {
        peer_fp: fp,
        event: KvmReliableEvent::Button {
            button,
            pressed: true,
        },
    });
    let _ = app.engine.send(EngineCommand::SendKvmReliable {
        peer_fp: fp,
        event: KvmReliableEvent::Button {
            button,
            pressed: false,
        },
    });
}

fn send_remote_key(app: &KonnextApp, scancode: u32) {
    let Some(fp) = app
        .active_peer()
        .map(|p| p.fingerprint)
        .filter(|fp| app.connected.contains(fp))
    else {
        return;
    };
    let _ = app.engine.send(EngineCommand::SendKvmReliable {
        peer_fp: fp,
        event: KvmReliableEvent::Key {
            scancode,
            pressed: true,
            modifiers: 0,
        },
    });
    let _ = app.engine.send(EngineCommand::SendKvmReliable {
        peer_fp: fp,
        event: KvmReliableEvent::Key {
            scancode,
            pressed: false,
            modifiers: 0,
        },
    });
}

fn handle_comms_action(app: &mut KonnextApp, msg: &Message) -> bool {
    match msg {
        Message::ActivityFilterChanged(cat) => app.activity_filter = *cat,
        Message::ClearActivity => app.activity.clear(),
        Message::CopyTextSilent(txt) => copy_without_rebroadcast(app, txt),
        Message::ToggleClipSend(v) => app.clip_sync.send = *v,
        Message::ToggleClipRecv(v) => app.clip_sync.recv = *v,
        Message::ClipDraftChanged(s) => app.clip_draft.clone_from(s),
        Message::SendClipDraft => send_clip_draft(app),
        Message::CopyHistoryItem(txt) => {
            if let Ok(mut cb) = PlatformClipboard::new() {
                let _ = cb.set_text(txt);
                app.last_local_clip_hash = Some(*blake3::hash(txt.as_bytes()).as_bytes());
            }
        }
        Message::ToggleQuietHours(on) => {
            app.config.quiet_hours.enabled = *on;
            save_config(app);
        }
        Message::NotifRuleAppDraftChanged(s) => app.notif_app_draft.clone_from(s),
        Message::NotifRuleModeDraftChanged(m) => app.notif_rule_draft = *m,
        Message::SaveNotifRule => {
            let key = normalize_app_key(&app.notif_app_draft);
            if !key.is_empty() {
                app.config.notif_rules.insert(key, app.notif_rule_draft);
                app.notif_app_draft.clear();
                save_config(app);
            }
        }
        Message::SetAppNotifRule(name, mode) => {
            app.config
                .notif_rules
                .insert(normalize_app_key(name), *mode);
            save_config(app);
        }
        Message::RemoveNotifRule(name) => {
            app.config.notif_rules.remove(name);
            save_config(app);
        }
        Message::TaskAlertTitleChanged(s) => app.task_alert_title.clone_from(s),
        Message::TaskAlertBodyChanged(s) => app.task_alert_body.clone_from(s),
        Message::SendTaskAlert => send_ui_task_alert(app),
        Message::CopyOtpSecret(otp) => {
            copy_without_rebroadcast(app, otp);
            app.banner = Some((
                false,
                "Copied 2FA OTP locally (not broadcast to peers).".into(),
            ));
        }
        Message::DropDraftChanged(s) => app.drop_draft.clone_from(s),
        Message::ToggleDropTargetOnlyActive(v) => {
            app.drop_scope = if *v {
                DropTargetScope::ActivePeerOnly
            } else {
                DropTargetScope::AllPeers
            };
        }
        Message::PostDropNote => post_drop_note(app),
        Message::DeleteDropEntry(id) => {
            let _ = app.engine.send(EngineCommand::DeleteDropItem { id: *id });
        }
        Message::TriggerOverviewAction(_)
        | Message::CopySelectedFilesShortcut
        | Message::PasteSelectedFilesShortcut
        | Message::TogglePersistentClipboard(_)
        | Message::ClipboardTtlChanged(_)
        | Message::ClearPersistentClipboard
        | Message::SendClipboardSamplePng
        | Message::NotifReplyDraftChanged(_, _)
        | Message::SendNotifReply(_)
        | Message::InvokeNotifAction(_, _) => return handle_comms_deep_action(app, msg),
        _ => return false,
    }
    true
}

fn handle_comms_deep_action(app: &mut KonnextApp, msg: &Message) -> bool {
    match msg {
        Message::TriggerOverviewAction(action) => {
            if let Some(peer) = app.active_peer()
                && app.connected.contains(&peer.fingerprint)
            {
                let _ = app.engine.send(EngineCommand::SendOverviewAction {
                    peer_fp: peer.fingerprint,
                    action: *action,
                });
            } else {
                app.banner = Some((true, "Connect a paired peer first.".into()));
            }
        }
        Message::CopySelectedFilesShortcut => {
            let count = app.shelf.copy_selection(&app.selected_file_candidates);
            app.banner = Some((false, format!("Copied {count} selected file(s).")));
        }
        Message::PasteSelectedFilesShortcut => {
            let pasted = app.shelf.paste_selection_to_shelf();
            app.banner = Some((false, format!("Staged {} copied file(s).", pasted.len())));
        }
        Message::TogglePersistentClipboard(on) => {
            app.config.persistent_clipboard_enabled = *on;
            save_config(app);
        }
        Message::ClipboardTtlChanged(ttl) => {
            app.config.clipboard_ttl = *ttl;
            save_config(app);
        }
        Message::ClearPersistentClipboard => {
            let _ = app
                .engine
                .send(EngineCommand::ClearPersistentClipboardHistory);
        }
        Message::SendClipboardSamplePng => {
            let mut rgba = Vec::with_capacity(8 * 8 * 4);
            for i in 0..64u8 {
                rgba.extend_from_slice(&[i.saturating_mul(3), 140, 230, 255]);
            }
            if let Ok(png_bytes) = encode_rgba_to_png(8, 8, &rgba) {
                let _ = app
                    .engine
                    .send(EngineCommand::SendClipboardPng { png_bytes });
                app.banner = Some((false, "Broadcasted sample 8×8 PNG clipboard frame.".into()));
            }
        }
        Message::NotifReplyDraftChanged(id, val) => {
            app.notif_reply_drafts.insert(*id, val.clone());
        }
        Message::SendNotifReply(id) => {
            let reply_text = app
                .notif_reply_drafts
                .remove(id)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !reply_text.is_empty()
                && let Some(notif) = app.notifications.iter_mut().find(|n| n.id == *id)
            {
                notif.last_reply = Some(reply_text.clone());
                let fp = notif.from_peer;
                let _ = app.engine.send(EngineCommand::SendNotificationInlineReply {
                    peer_fp: fp,
                    notification_id: *id,
                    action_id: "reply".to_string(),
                    reply_text,
                });
            }
        }
        Message::InvokeNotifAction(id, action_id) => {
            if let Some(notif) = app.notifications.iter().find(|n| n.id == *id) {
                let _ = app.engine.send(EngineCommand::InvokeNotificationAction {
                    peer_fp: notif.from_peer,
                    notification_id: *id,
                    action_id: action_id.clone(),
                });
            }
        }
        _ => return false,
    }
    true
}

pub(crate) fn copy_without_rebroadcast(app: &mut KonnextApp, text: &str) {
    app.last_local_clip_hash = Some(*blake3::hash(text.as_bytes()).as_bytes());
    if let Ok(mut cb) = PlatformClipboard::new() {
        let _ = cb.set_text(text);
    }
}

fn send_ui_task_alert(app: &mut KonnextApp) {
    let title = app.task_alert_title.trim().to_string();
    if title.is_empty() {
        return;
    }
    let body = app.task_alert_body.trim().to_string();
    let otp = extract_otp(&format!("{title} {body}"));
    let _ = app.engine.send(EngineCommand::SendNotification {
        app_name: "Konnext".to_string(),
        title: title.clone(),
        body: body.clone(),
    });
    record_notification(
        app,
        MirroredNotification {
            id: Uuid::new_v4(),
            from_peer: app.identity_fp,
            from_device: app.config.device_name.clone(),
            app_name: "Konnext".to_string(),
            title,
            body,
            otp,
            timestamp_ms: now_millis(),
            quiet: true,
            actions: Vec::new(),
            supports_inline_reply: true,
            progress: None,
            last_reply: None,
        },
    );
    app.task_alert_title.clear();
    app.task_alert_body.clear();
}

fn post_drop_note(app: &mut KonnextApp) {
    let text = app.drop_draft.trim().to_string();
    if text.is_empty() {
        return;
    }
    let target_peer = if app.drop_scope.is_active_only() {
        app.active_peer().map(|p| p.fingerprint)
    } else {
        None
    };
    let _ = app
        .engine
        .send(EngineCommand::SendDropText { target_peer, text });
    app.drop_draft.clear();
}

fn handle_files_settings_about(app: &mut KonnextApp, msg: Message) -> Task<Message> {
    match msg {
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
            save_config(app);
        }
        Message::PickDropFileRequested => {
            return Task::perform(konnext_platform::pick_files(), Message::DropFilesPicked);
        }
        Message::DropFilesPicked(paths) => send_drop_files(app, paths),
        other => return handle_settings_action(app, other),
    }
    Task::none()
}

fn handle_settings_action(app: &mut KonnextApp, msg: Message) -> Task<Message> {
    match msg {
        Message::ThemePrefChanged(pref) => {
            app.config.theme_preference = pref;
            save_config(app);
        }
        Message::ColorModeChanged(mode) => {
            app.config.color_mode = mode;
            save_config(app);
            if let Some(id) = app.main_window {
                let dark = app.tokens().mode == konnext_platform::theme::ColorMode::Dark;
                return apply_platform_vibrancy(id, dark, app.config.subtle_glass);
            }
        }
        Message::ToggleSubtleGlass(v) => {
            app.config.subtle_glass = v;
            save_config(app);
            if let Some(id) = app.main_window {
                let dark = app.tokens().mode == konnext_platform::theme::ColorMode::Dark;
                return apply_platform_vibrancy(id, dark, app.config.subtle_glass);
            }
        }
        Message::ToggleHideToTray(v) => {
            app.config.hide_to_tray = v;
            save_config(app);
        }
        Message::DeviceNameChanged(s) => app.device_name_draft = s,
        Message::SaveSettings => {
            if !app.device_name_draft.trim().is_empty() {
                app.config.device_name = app.device_name_draft.trim().to_string();
            }
            save_config(app);
            app.banner = Some((false, "Settings saved.".into()));
        }
        Message::ToggleModule(module, enabled) => {
            if enabled {
                app.config.disabled_modules.remove(&module);
            } else {
                app.config.disabled_modules.insert(module);
            }
            if !app.is_page_enabled(app.page) {
                app.page = Page::Overview;
            }
            save_config(app);
        }
        Message::LanguageChanged(lang) => {
            app.config.language = lang;
            let resolved = app.locale();
            app.phase2.mirroring.locale = resolved;
            app.phase2.share_screen.locale = resolved;
            app.phase2.apps.locale = resolved;
            app.phase2.mount.locale = resolved;
            app.phase2.audio.locale = resolved;
            app.phase2.camera.locale = resolved;
            app.phase2.terminal.locale = resolved;
            save_config(app);
        }
        Message::ToggleSendContextHook(on) => match app.shell_hook_driver.set_enabled(on) {
            Ok(status) => {
                app.shell_hook_status = status;
                app.config.send_context_hook_enabled = on;
                save_config(app);
            }
            Err(err) => app.banner = Some((true, err.to_string())),
        },
        other => return handle_about_search_action(app, other),
    }
    Task::none()
}

fn handle_about_search_action(app: &mut KonnextApp, msg: Message) -> Task<Message> {
    match msg {
        Message::CheckUpdatesNow => return trigger_update_check(app),
        Message::UpdateCheckFinished(res) => apply_update_result(app, res),
        Message::ToggleAutoCheckUpdates(on) => {
            app.config.auto_check_updates = on;
            save_config(app);
        }
        Message::OpenKonnextUrl(url) => {
            if let Err(err) = open_konnext_github_url(&url) {
                app.banner = Some((true, format!("Could not open browser: {err}")));
            }
        }
        Message::OpenLogFolder => {
            let logs_dir = app.config_dir.join("logs");
            let _ = std::fs::create_dir_all(&logs_dir);
            if let Err(err) = open_dir_in_os(&logs_dir) {
                app.banner = Some((true, format!("Could not open log folder: {err}")));
            }
        }
        Message::OpenSearch => app.search_open = true,
        Message::CloseSearch => app.search_open = false,
        Message::SearchQueryChanged(q) => app.search_query = q,
        Message::DismissBanner => app.banner = None,
        _ => {}
    }
    Task::none()
}

fn trigger_update_check(app: &mut KonnextApp) -> Task<Message> {
    if app.update_state.is_checking() {
        return Task::none();
    }
    app.update_state = UpdateCheckState::Checking;
    app.update_status = "Checking GitHub…".to_string();
    Task::perform(
        async {
            check_github_latest_release(env!("CARGO_PKG_VERSION"))
                .await
                .map_err(|e| e.to_string())
        },
        Message::UpdateCheckFinished,
    )
}

fn apply_update_result(
    app: &mut KonnextApp,
    res: Result<konnext_platform::updater::ReleaseCheckResult, String>,
) {
    app.update_state = UpdateCheckState::Idle;
    match res {
        Ok(info) if info.update_available => {
            app.update_status = format!("v{} available", info.latest_version);
            app.latest_release_url = Some(info.html_url);
        }
        Ok(_) => {
            app.update_status = "Up to date".to_string();
            app.latest_release_url = None;
        }
        Err(err) => {
            app.update_status = format!("Check failed: {err}");
        }
    }
}

fn send_drop_files(app: &mut KonnextApp, paths: Vec<PathBuf>) {
    let Some(peer) = app.active_peer().cloned() else {
        app.banner = Some((
            true,
            "Pair and connect a peer before dropping files.".into(),
        ));
        return;
    };
    let mut small = Vec::new();
    for path in paths {
        let size = std::fs::metadata(&path).map_or(u64::MAX, |m| m.len());
        if size <= MAX_DROP_FILE_BYTES {
            small.push(path);
        }
    }
    if small.is_empty() {
        app.banner = Some((
            true,
            "Drop quick files are capped at 5 MiB; use File Sharing for larger files.".into(),
        ));
        return;
    }
    let count = small.len();
    let _ = app.engine.send(EngineCommand::SendFiles {
        peer_fp: peer.fingerprint,
        paths: small,
        shelf_only: true,
    });
    app.banner = Some((
        false,
        format!("Sent {count} quick Drop file(s) to {}.", peer.device_name),
    ));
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
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        app.config.mouse.portal_min_milli = (min_norm * 1000.0).round() as u16;
        app.config.mouse.portal_max_milli = (max_norm * 1000.0).round() as u16;
    }
    save_config(app);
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

fn save_config(app: &KonnextApp) {
    let _ = app
        .engine
        .send(EngineCommand::SaveConfig(Box::new(app.config.clone())));
}

fn poll_local_clipboard(app: &mut KonnextApp) {
    if !app.clip_sync.send || app.connected.is_empty() {
        return;
    }
    let Ok(mut cb) = PlatformClipboard::new() else {
        return;
    };
    if let Ok(text) = cb.get_text_guarded()
        && !text.is_empty()
    {
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        if app.last_local_clip_hash != Some(hash) {
            app.last_local_clip_hash = Some(hash);
            let _ = app.engine.send(EngineCommand::SendClipboardText { text });
        }
        return;
    }
    if let Ok((w, h, rgba)) = cb.get_image_rgba()
        && let (Ok(w_u32), Ok(h_u32)) = (u32::try_from(w), u32::try_from(h))
        && w_u32 > 0
        && h_u32 > 0
        && let Ok(png_bytes) = encode_rgba_to_png(w_u32, h_u32, &rgba)
    {
        let hash = *blake3::hash(&png_bytes).as_bytes();
        if app.last_local_clip_hash != Some(hash) {
            app.last_local_clip_hash = Some(hash);
            let _ = app
                .engine
                .send(EngineCommand::SendClipboardPng { png_bytes });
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
    let mut event_tasks = Vec::new();
    for ev in events {
        event_tasks.push(apply_engine_event(app, ev));
    }

    let mut tray_cmds = Vec::new();
    if let Some(rx) = &mut app.tray_rx {
        while let Ok(cmd) = rx.try_recv() {
            tray_cmds.push(cmd);
        }
    }
    if let Some(cmd) = tray_cmds.into_iter().next() {
        event_tasks.push(handle_tray_cmd(app, cmd));
        return Task::batch(event_tasks);
    }

    if let Some(guard) = &mut app.single_instance_guard
        && let Some(signal) = guard.try_recv_wakeup()
    {
        match signal {
            InstanceSignal::RaiseWindow => {
                event_tasks.push(raise_main_window(app));
                return Task::batch(event_tasks);
            }
            InstanceSignal::Notify { title, body } => {
                send_notification(&title, &body);
                let _ = app.engine.send(EngineCommand::SendNotification {
                    app_name: "Konnext CLI".to_string(),
                    title: title.clone(),
                    body: body.clone(),
                });
                let otp = extract_otp(&format!("{title} {body}"));
                record_notification(
                    app,
                    MirroredNotification {
                        id: Uuid::new_v4(),
                        from_peer: app.identity_fp,
                        from_device: app.config.device_name.clone(),
                        app_name: "Konnext CLI".to_string(),
                        title,
                        body,
                        otp,
                        timestamp_ms: now_millis(),
                        quiet: true,
                        actions: Vec::new(),
                        supports_inline_reply: true,
                        progress: None,
                        last_reply: None,
                    },
                );
            }
        }
    }

    if let Some(ipc) = &mut app.send_ipc
        && let Some(req) = ipc.try_recv()
    {
        if let Some(fp) = req.fingerprint() {
            app.selected_peer = Some(fp);
        }
        let target_fp = req
            .fingerprint()
            .or(app.selected_peer)
            .filter(|fp| app.connected.contains(fp))
            .or_else(|| {
                (app.connected.len() == 1)
                    .then(|| app.connected.iter().next().copied())
                    .flatten()
            });
        let count = req.paths.len();
        app.page = Page::Files;
        if let Some(peer_fp) = target_fp
            && !req.paths.is_empty()
        {
            let _ = app.engine.send(EngineCommand::SendFiles {
                peer_fp,
                paths: req.paths,
                shelf_only: false,
            });
            app.banner = Some((
                false,
                format!("Sending {count} file(s) from CLI --send to connected peer."),
            ));
        } else {
            app.shelf.stage_paths(&req.paths);
            app.banner = Some((
                false,
                format!("Staged {count} file(s) from CLI --send onto File Shelf."),
            ));
        }
        return Task::batch(std::iter::once(raise_main_window(app)).chain(event_tasks));
    }

    Task::batch(event_tasks)
}

fn apply_engine_event(app: &mut KonnextApp, ev: EngineEvent) -> Task<Message> {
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
        EngineEvent::PeerPaired(peer) => record_paired_peer_event(app, &peer),
        EngineEvent::PeersUpdated(list) => {
            app.peers = list;
            sync_phase2_peer_context(app);
        }
        EngineEvent::SessionConnected(fp) => {
            app.connected.insert(fp);
            if app.peers.iter().any(|p| p.fingerprint == fp) {
                let _ = app
                    .engine
                    .send(EngineCommand::MountExpectOffer { peer_fp: fp });
                let bat = probe_battery_status();
                app.local_battery = Some(bat);
                let _ = app.engine.send(EngineCommand::BroadcastBattery(bat));
            }
            sync_phase2_peer_context(app);
        }
        EngineEvent::SessionDisconnected(fp) => {
            app.connected.remove(&fp);
            app.phase2.peer_mount_offers.remove(&fp);
            if app.phase2.shared_monitor_peer == Some(fp) {
                app.phase2.shared_monitor_peer = None;
                app.phase2.share_screen.active_shared_monitor = None;
            }
            app.phone
                .session_mut(fp)
                .teardown_caps(konnext_proto::CapabilitySet::empty());
            sync_phase2_peer_context(app);
            if app.active_peer().is_some_and(|p| p.fingerprint == fp) {
                return close_matching_windows(app, |k| matches!(k, WindowKind::PhoneApp { .. }));
            }
        }
        EngineEvent::ClipboardUpdated(entry) => apply_remote_clipboard(app, entry),
        EngineEvent::NotificationReceived(notif) => {
            if !notif.quiet {
                send_notification(&notif.title, &notif.body);
            }
            record_notification(app, notif);
        }
        EngineEvent::DropUpdated(items) => apply_drop_updated(app, items),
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
            record_completed_transfer(app, &dest_path);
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
        other => match crate::app_phone::apply_phone_engine_event(app, other) {
            Ok(task) => return task,
            Err(rem) => {
                if let Err(rem2) = crate::app_phase4::apply_phase4_engine_event(app, *rem) {
                    let _ = apply_phase2_engine_event(app, *rem2);
                }
            }
        },
    }
    Task::none()
}

fn record_paired_peer_event(app: &mut KonnextApp, peer: &konnext_core::store::PairedPeer) {
    app.host_sas = None;
    app.host_qr = None;
    app.selected_peer = Some(peer.fingerprint);
    let msg = format!("Paired with {}", peer.device_name);
    app.banner = Some((false, msg.clone()));
    send_notification("Konnext", &msg);
    app.activity.push(ActivityItem {
        id: Uuid::new_v4(),
        category: ActivityCategory::Security,
        title: "Device paired".to_string(),
        detail: msg,
        copy_payload: None,
        timestamp_ms: now_millis(),
    });
    sync_phase2_peer_context(app);
}

fn apply_drop_updated(app: &mut KonnextApp, items: Vec<konnext_core::drop_room::DropItem>) {
    if let Some(newest) = items.first() {
        app.activity.push(ActivityItem {
            id: Uuid::new_v4(),
            category: ActivityCategory::Drop,
            title: format!("Drop note from {}", newest.from_name),
            detail: newest.text.chars().take(90).collect(),
            copy_payload: Some(newest.text.clone()),
            timestamp_ms: newest.timestamp_ms,
        });
    }
    app.drop_items = items;
}

fn record_completed_transfer(app: &mut KonnextApp, dest_path: &std::path::Path) {
    let detail = format!("Saved to {}", dest_path.display());
    send_notification("Konnext File Received", &detail);
    app.banner = Some((false, format!("Verified & saved {}", dest_path.display())));
    app.activity.push(ActivityItem {
        id: Uuid::new_v4(),
        category: ActivityCategory::Files,
        title: "File transfer verified".to_string(),
        detail,
        copy_payload: None,
        timestamp_ms: now_millis(),
    });
}

fn record_notification(app: &mut KonnextApp, notif: MirroredNotification) {
    app.activity.push(ActivityItem {
        id: notif.id,
        category: ActivityCategory::Notifications,
        title: format!("{} — {}", notif.app_name, notif.title),
        detail: notif.body.clone(),
        copy_payload: notif.otp.clone(),
        timestamp_ms: notif.timestamp_ms,
    });
    app.notifications.push_front(notif);
    while app.notifications.len() > 60 {
        app.notifications.pop_back();
    }
}

fn apply_remote_clipboard(app: &mut KonnextApp, entry: konnext_core::clipboard::ClipboardEntry) {
    if !app.clip_sync.recv {
        return;
    }
    app.last_local_clip_hash = Some(entry.blake3_hash);
    if let Ok(mut cb) = PlatformClipboard::new() {
        if let Some(img) = &entry.image_png {
            if let Ok((w, h, rgba)) = decode_and_verify_png(&img.png_bytes) {
                let _ = cb.set_image_rgba(w as usize, h as usize, rgba);
            }
        } else {
            let _ = cb.set_text(&entry.text);
        }
    }
    app.activity.push(ActivityItem {
        id: Uuid::new_v4(),
        category: ActivityCategory::Clipboard,
        title: "Clipboard synced".to_string(),
        detail: entry.text.chars().take(90).collect(),
        copy_payload: Some(entry.text.clone()),
        timestamp_ms: now_millis(),
    });
    app.clip_history.push_front(entry);
    while app.clip_history.len() > 20 {
        app.clip_history.pop_back();
    }
}

fn view(app: &KonnextApp, window: window::Id) -> Element<'_, Message> {
    view_window(app, window)
}

#[must_use]
pub fn view_window(app: &KonnextApp, id: window::Id) -> Element<'_, Message> {
    let tokens = app.tokens();
    match app.windows.get(&id) {
        Some(WindowKind::Main) | None => view_root(app),
        Some(WindowKind::MirrorViewer) => {
            views::floating_windows::view_mirror_popout(app, tokens, id)
        }
        Some(WindowKind::RemoteApp { window_id, title }) => {
            views::floating_windows::view_remote_app_window(app, tokens, id, *window_id, title)
        }
        Some(WindowKind::PhoneApp { app_id, title }) => {
            views::floating_windows::view_phone_app_window(app, tokens, id, app_id, title)
        }
        Some(WindowKind::FloatingFileShelf) => {
            views::floating_windows::view_floating_file_shelf(app, tokens, id)
        }
    }
}

#[must_use]
pub fn view_root(app: &KonnextApp) -> Element<'_, Message> {
    let tokens = app.tokens();
    let locale = app.locale();
    let page_body = match app.page {
        Page::Overview => views::overview::view(app, tokens),
        Page::Connection => views::connection::view(app, tokens),
        Page::Mouse => views::mouse::view(app, tokens),
        Page::Keyboard => views::keyboard::view(app, tokens),
        Page::Remote => views::remote::view(app, tokens),
        Page::Mirroring => app.phase2.mirroring.view(tokens).map(Message::Mirroring),
        Page::ShareScreen => app
            .phase2
            .share_screen
            .view(tokens)
            .map(Message::ShareScreen),
        Page::Apps => app.phase2.apps.view(tokens).map(Message::Apps),
        Page::Messages => views::messages::view(app, tokens),
        Page::Calls => views::calls::view(app, tokens),
        Page::Photos => views::photos::view(app, tokens),
        Page::PhoneFiles => views::phone_files::view(app, tokens),
        Page::PhoneScreen => views::phone_screen::view(app, tokens),
        Page::PhoneApps => views::phone_apps::view(app, tokens),
        Page::Activity => views::activity::view(app, tokens),
        Page::Clipboard => views::clipboard::view(app, tokens),
        Page::Notifications => views::notifications::view(app, tokens),
        Page::Files => views::files::view(app, tokens),
        Page::Mount => views::mount::view(tokens, &app.phase2.mount).map(Message::Mount),
        Page::Drop => views::drop::view(app, tokens),
        Page::Audio => views::audio::view(tokens, &app.phase2.audio, Message::Audio),
        Page::CameraController => {
            views::camera_controller::view(&app.phase2.camera, tokens, Message::Camera)
        }
        Page::Terminal => {
            views::terminal::view(tokens, &app.phase2.terminal).map(Message::Terminal)
        }
        Page::Debug => views::debug::view(tokens, &app.phase2.debug, locale, Message::Debug),
        Page::MultiDevice
        | Page::Deck
        | Page::ReZume
        | Page::LoginAdmin
        | Page::PhoneUnlock
        | Page::AirPlaySmb
        | Page::KonnextIphone => crate::app_phase4::render_phase4_page(app, tokens, app.page),
        Page::General => views::general::view(app, tokens),
        Page::About => views::about::view(app, tokens),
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
                secondary_btn(
                    tokens,
                    t(locale, TextKey::Dismiss),
                    Some(Message::DismissBanner),
                ),
            ]
            .align_y(Alignment::Center),
        )
    } else {
        iced::widget::Space::new().height(0).into()
    };

    let call_banner = crate::app_phone::incoming_call_banner(app, tokens);
    let mut stack = column![banner].spacing(12);
    if let Some(cb) = call_banner {
        stack = stack.push(cb);
    }
    if app.search_open {
        stack = stack.push(views::search::view(app, tokens));
    }
    let content_col = stack.push(page_body);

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

fn apply_platform_vibrancy(id: window::Id, dark: bool, subtle_glass: bool) -> Task<Message> {
    #[cfg(target_os = "windows")]
    {
        window::run(id, move |win| {
            if subtle_glass {
                let _ = window_vibrancy::apply_mica(win, Some(dark));
            } else {
                let _ = window_vibrancy::clear_mica(win);
            }
        })
        .discard()
    }

    #[cfg(target_os = "macos")]
    {
        let _ = dark;
        window::run(id, move |win| {
            if subtle_glass {
                let _ = window_vibrancy::apply_vibrancy(
                    win,
                    window_vibrancy::NSVisualEffectMaterial::Sidebar,
                    None,
                    None,
                );
            } else {
                let _ = window_vibrancy::clear_vibrancy(win);
            }
        })
        .discard()
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (id, dark, subtle_glass);
        Task::none()
    }
}
