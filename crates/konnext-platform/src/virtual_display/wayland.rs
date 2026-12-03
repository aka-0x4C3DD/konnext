//! Wayland virtual displays via GNOME Mutter (`org.gnome.Mutter.ScreenCast` `RecordVirtual`)
//! or `org.freedesktop.portal.ScreenCast` `SourceType::VIRTUAL`.
//!
//! Compositors that expose neither interface (such as Sway/wlroots or sessions without virtual
//! output support) fail with an explicit [`PlatformError`] — success is never faked.
//!
//! # Build Requirements (Linux CI / dev hosts)
//! Requires `libpipewire-0.3-dev`, `libclang-dev`, and `pkg-config` so the `PipeWire` consumer
//! stream that drives each virtual monitor's mode and lifetime can compile.

use std::collections::{BTreeMap, HashMap};
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::Session;
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions,
};
use konnext_proto::screen::VirtualDisplayConfig;
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::pod::Pod;
use pw::spa::utils::Direction;
use zbus::export::futures_core::Stream as _;
use zbus::{OwnedObjectPath, Variant};

use super::display_err;
use crate::error::PlatformError;
use crate::screen_capture::wayland::{
    ensure_pipewire_init, is_wayland_session, serialize_video_format_pod,
};

const MUTTER_DEST: &str = "org.gnome.Mutter.ScreenCast";
const MUTTER_PATH: &str = "/org/gnome/Mutter/ScreenCast";
const MUTTER_IFACE: &str = "org.gnome.Mutter.ScreenCast";
const MUTTER_SESSION_IFACE: &str = "org.gnome.Mutter.ScreenCast.Session";
const MUTTER_STREAM_IFACE: &str = "org.gnome.Mutter.ScreenCast.Stream";
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);

enum BackendKind {
    Mutter,
    Portal(Screencast),
}

enum SessionOwner {
    Mutter(OwnedObjectPath),
    Portal(Session<Screencast>),
}

type ReadySlot = Option<mpsc::SyncSender<Result<(), String>>>;

struct VirtualSinkHandle {
    quit_tx: pw::channel::Sender<()>,
    join: Option<JoinHandle<()>>,
}

impl VirtualSinkHandle {
    fn start(
        remote_fd: Option<OwnedFd>,
        node_id: u32,
        width: u32,
        height: u32,
        refresh_hz: u16,
    ) -> Result<Self, PlatformError> {
        let format_bytes = serialize_video_format_pod((width, height), u32::from(refresh_hz))
            .map_err(|e| display_err(e.to_string()))?;
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name(format!("konnext-vdisplay-{node_id}"))
            .spawn(move || {
                run_virtual_sink_loop(remote_fd, node_id, &format_bytes, quit_rx, &ready_tx);
            })
            .map_err(|e| display_err(format!("failed to spawn PipeWire sink thread: {e}")))?;

        match ready_rx.recv_timeout(SETUP_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                quit_tx,
                join: Some(join),
            }),
            Ok(Err(err)) => {
                let _ = quit_tx.send(());
                let _ = join.join();
                Err(display_err(err))
            }
            Err(_) => {
                let _ = quit_tx.send(());
                let _ = join.join();
                Err(display_err(format!(
                    "timed out waiting for PipeWire virtual display node {node_id} to activate"
                )))
            }
        }
    }

    fn stop(&mut self) {
        let _ = self.quit_tx.send(());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for VirtualSinkHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_virtual_sink_loop(
    remote_fd: Option<OwnedFd>,
    node_id: u32,
    format_bytes: &[u8],
    quit_rx: pw::channel::Receiver<()>,
    ready_tx: &mpsc::SyncSender<Result<(), String>>,
) {
    ensure_pipewire_init();
    let Ok(mainloop) = pw::main_loop::MainLoopRc::new(None) else {
        let _ = ready_tx.send(Err("PipeWire MainLoop creation failed".to_string()));
        return;
    };
    let _quit_guard = quit_rx.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        move |()| mainloop.quit()
    });
    let Ok(context) = pw::context::ContextRc::new(&mainloop, None) else {
        let _ = ready_tx.send(Err("PipeWire Context creation failed".to_string()));
        return;
    };
    let core_res = match remote_fd {
        Some(fd) => context.connect_fd_rc(fd, None),
        None => context.connect_rc(None),
    };
    let Ok(core) = core_res else {
        let _ = ready_tx.send(Err("PipeWire daemon connection failed".to_string()));
        return;
    };
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let Ok(stream) = pw::stream::StreamBox::new(&core, "konnext-virtual-display", props) else {
        let _ = ready_tx.send(Err("PipeWire virtual display stream failed".to_string()));
        return;
    };
    let Ok(_listener) = register_virtual_sink_listener(&stream, ready_tx.clone(), &mainloop) else {
        let _ = ready_tx.send(Err("PipeWire listener registration failed".to_string()));
        return;
    };
    let Some(pod) = Pod::from_bytes(format_bytes) else {
        let _ = ready_tx.send(Err("invalid PipeWire format pod".to_string()));
        return;
    };
    let mut params = [pod];
    if let Err(err) = stream.connect(
        Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    ) {
        let _ = ready_tx.send(Err(format!(
            "PipeWire virtual display connect failed: {err}"
        )));
        return;
    }
    mainloop.run();
    let _ = stream.disconnect();
}

fn register_virtual_sink_listener<'a>(
    stream: &'a pw::stream::StreamBox<'a>,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
    mainloop: &pw::main_loop::MainLoopRc,
) -> Result<pw::stream::StreamListener<ReadySlot>, pw::Error> {
    let weak = mainloop.downgrade();
    stream
        .add_local_listener_with_user_data(Some(ready_tx))
        .state_changed(move |_stream, tx_slot, _old, new| match new {
            pw::stream::StreamState::Streaming => {
                if let Some(tx) = tx_slot.take() {
                    let _ = tx.send(Ok(()));
                }
            }
            pw::stream::StreamState::Error(err) => {
                if let Some(tx) = tx_slot.take() {
                    let _ = tx.send(Err(format!("PipeWire virtual display stream error: {err}")));
                }
                if let Some(lp) = weak.upgrade() {
                    lp.quit();
                }
            }
            _ => {}
        })
        .param_changed(|_stream, tx_slot, id, param| {
            if id == ParamType::Format.as_raw()
                && param.is_some()
                && let Some(tx) = tx_slot.take()
            {
                let _ = tx.send(Ok(()));
            }
        })
        .process(
            |stream, _tx_slot| {
                while stream.dequeue_buffer().is_some() {}
            },
        )
        .register()
}

struct ActiveVirtualDisplay {
    owner: SessionOwner,
    sink: VirtualSinkHandle,
}

impl ActiveVirtualDisplay {
    async fn teardown(mut self, conn: &zbus::Connection) -> Result<(), PlatformError> {
        self.sink.stop();
        match self.owner {
            SessionOwner::Mutter(path) => conn
                .call_method(
                    Some(MUTTER_DEST),
                    path.as_ref(),
                    Some(MUTTER_SESSION_IFACE),
                    "Stop",
                    &(),
                )
                .await
                .map(|_| ())
                .map_err(|e| display_err(format!("Mutter ScreenCast Session.Stop failed: {e}"))),
            SessionOwner::Portal(session) => session
                .close()
                .await
                .map_err(|e| display_err(format!("portal virtual display close failed: {e}"))),
        }
    }
}

/// Manages live Wayland virtual monitors keyed by [`VirtualDisplayConfig::id`].
pub struct WaylandVirtualDisplays {
    conn: zbus::Connection,
    kind: BackendKind,
    displays: BTreeMap<u8, ActiveVirtualDisplay>,
}

impl WaylandVirtualDisplays {
    /// Connect to the running Wayland session's virtual-display provider.
    pub async fn connect() -> Result<Self, PlatformError> {
        if !is_wayland_session() {
            return Err(display_err("XDG_SESSION_TYPE is not 'wayland'"));
        }
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| display_err(format!("D-Bus session bus unavailable: {e}")))?;

        if has_mutter_screencast(&conn).await {
            return Ok(Self {
                conn,
                kind: BackendKind::Mutter,
                displays: BTreeMap::new(),
            });
        }

        let portal = Screencast::with_connection(conn.clone())
            .await
            .map_err(|e| display_err(format!("Wayland ScreenCast portal unavailable: {e}")))?;
        let sources = portal.available_source_types().await.map_err(|e| {
            display_err(format!("cannot query ScreenCast AvailableSourceTypes: {e}"))
        })?;
        if !sources.contains(SourceType::VIRTUAL) {
            return Err(display_err(
                "Wayland compositor supports neither org.gnome.Mutter.ScreenCast nor portal SourceType::VIRTUAL",
            ));
        }

        Ok(Self {
            conn,
            kind: BackendKind::Portal(portal),
            displays: BTreeMap::new(),
        })
    }

    /// Create or replace the virtual display identified by `cfg.id`.
    pub async fn create(&mut self, cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        cfg.validate().map_err(|e| display_err(e.to_string()))?;
        if let Some(existing) = self.displays.remove(&cfg.id) {
            let _ = existing.teardown(&self.conn).await;
        }
        let active = match &self.kind {
            BackendKind::Mutter => create_mutter_virtual_display(&self.conn, cfg).await?,
            BackendKind::Portal(portal) => create_portal_virtual_display(portal, cfg).await?,
        };
        self.displays.insert(cfg.id, active);
        Ok(())
    }

    /// Tear down the virtual display `id`; removing an inactive `id` is a no-op.
    pub async fn remove(&mut self, id: u8) -> Result<(), PlatformError> {
        let Some(active) = self.displays.remove(&id) else {
            return Ok(());
        };
        active.teardown(&self.conn).await
    }
}

impl Drop for WaylandVirtualDisplays {
    fn drop(&mut self) {
        for (_, mut active) in std::mem::take(&mut self.displays) {
            active.sink.stop();
        }
    }
}

async fn has_mutter_screencast(conn: &zbus::Connection) -> bool {
    let Ok(proxy) = zbus::Proxy::new(conn, MUTTER_DEST, MUTTER_PATH, MUTTER_IFACE).await else {
        return false;
    };
    proxy
        .get_property::<i32>("Version")
        .await
        .is_ok_and(|v| v >= 1)
}

async fn create_mutter_virtual_display(
    conn: &zbus::Connection,
    cfg: &VirtualDisplayConfig,
) -> Result<ActiveVirtualDisplay, PlatformError> {
    let empty_opts: HashMap<&str, Variant<'_>> = HashMap::new();
    let reply = conn
        .call_method(
            Some(MUTTER_DEST),
            MUTTER_PATH,
            Some(MUTTER_IFACE),
            "CreateSession",
            &(empty_opts,),
        )
        .await
        .map_err(|e| display_err(format!("Mutter ScreenCast CreateSession failed: {e}")))?;
    let session_path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|e| display_err(format!("invalid Mutter session path: {e}")))?;

    match start_mutter_session(conn, &session_path, cfg).await {
        Ok(sink) => Ok(ActiveVirtualDisplay {
            owner: SessionOwner::Mutter(session_path),
            sink,
        }),
        Err(err) => {
            let _ = conn
                .call_method(
                    Some(MUTTER_DEST),
                    session_path.as_ref(),
                    Some(MUTTER_SESSION_IFACE),
                    "Stop",
                    &(),
                )
                .await;
            Err(err)
        }
    }
}

async fn start_mutter_session(
    conn: &zbus::Connection,
    session_path: &OwnedObjectPath,
    cfg: &VirtualDisplayConfig,
) -> Result<VirtualSinkHandle, PlatformError> {
    let mut record_opts: HashMap<&str, Variant<'_>> = HashMap::new();
    record_opts.insert("is-platform", Variant::from(true));
    record_opts.insert("cursor-mode", Variant::from(1_u32));

    let stream_reply = conn
        .call_method(
            Some(MUTTER_DEST),
            session_path.as_ref(),
            Some(MUTTER_SESSION_IFACE),
            "RecordVirtual",
            &(record_opts,),
        )
        .await
        .map_err(|e| display_err(format!("Mutter RecordVirtual failed: {e}")))?;
    let stream_path: OwnedObjectPath = stream_reply
        .body()
        .deserialize()
        .map_err(|e| display_err(format!("invalid Mutter stream path: {e}")))?;

    let stream_proxy = zbus::Proxy::new(conn, MUTTER_DEST, stream_path, MUTTER_STREAM_IFACE)
        .await
        .map_err(|e| display_err(format!("Mutter stream proxy failed: {e}")))?;
    let mut signals = stream_proxy
        .receive_signal("PipeWireStreamAdded")
        .await
        .map_err(|e| display_err(format!("PipeWireStreamAdded subscribe failed: {e}")))?;

    conn.call_method(
        Some(MUTTER_DEST),
        session_path.as_ref(),
        Some(MUTTER_SESSION_IFACE),
        "Start",
        &(),
    )
    .await
    .map_err(|e| display_err(format!("Mutter ScreenCast Session.Start failed: {e}")))?;

    let msg = tokio::time::timeout(
        SETUP_TIMEOUT,
        std::future::poll_fn(|cx| Pin::new(&mut signals).poll_next(cx)),
    )
    .await
    .map_err(|_| display_err("timed out waiting for Mutter PipeWireStreamAdded"))?
    .ok_or_else(|| display_err("Mutter stream signal stream ended before PipeWireStreamAdded"))?;

    let node_id: u32 = msg
        .body()
        .deserialize()
        .map_err(|e| display_err(format!("invalid PipeWireStreamAdded payload: {e}")))?;

    VirtualSinkHandle::start(None, node_id, cfg.width, cfg.height, cfg.refresh_hz)
}

async fn create_portal_virtual_display(
    portal: &Screencast,
    cfg: &VirtualDisplayConfig,
) -> Result<ActiveVirtualDisplay, PlatformError> {
    let session = portal
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|e| display_err(format!("portal CreateSession failed: {e}")))?;

    let setup: Result<(u32, OwnedFd), PlatformError> = async {
        let mut opts = SelectSourcesOptions::default()
            .set_sources(SourceType::VIRTUAL)
            .set_multiple(false);
        if let Ok(modes) = portal.available_cursor_modes().await
            && modes.contains(CursorMode::HIDDEN)
        {
            opts = opts.set_cursor_mode(CursorMode::HIDDEN);
        }
        portal
            .select_sources(&session, opts)
            .await
            .map_err(|e| display_err(format!("portal SelectSources(VIRTUAL) failed: {e}")))?
            .response()
            .map_err(|e| display_err(format!("portal SelectSources(VIRTUAL) rejected: {e}")))?;
        let started = portal
            .start(&session, None, StartCastOptions::default())
            .await
            .map_err(|e| display_err(format!("portal Start(VIRTUAL) failed: {e}")))?
            .response()
            .map_err(|e| display_err(format!("portal Start(VIRTUAL) rejected: {e}")))?;
        let node_id = started
            .streams()
            .first()
            .ok_or_else(|| display_err("portal Start(VIRTUAL) returned zero streams"))?
            .pipe_wire_node_id();
        let fd = portal
            .open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default())
            .await
            .map_err(|e| display_err(format!("portal OpenPipeWireRemote failed: {e}")))?;
        Ok((node_id, fd))
    }
    .await;

    let (node_id, fd) = match setup {
        Ok(pair) => pair,
        Err(err) => {
            let _ = session.close().await;
            return Err(err);
        }
    };
    match VirtualSinkHandle::start(Some(fd), node_id, cfg.width, cfg.height, cfg.refresh_hz) {
        Ok(sink) => Ok(ActiveVirtualDisplay {
            owner: SessionOwner::Portal(session),
            sink,
        }),
        Err(err) => {
            let _ = session.close().await;
            Err(err)
        }
    }
}
