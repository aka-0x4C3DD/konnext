use tokio::sync::mpsc;

use crate::error::PlatformError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    TogglePauseKvm,
    Quit,
}

#[cfg_attr(not(target_os = "linux"), allow(clippy::unused_async))]
pub async fn is_tray_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(conn) = zbus::Connection::session().await else {
            return false;
        };
        let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await else {
            return false;
        };
        let Ok(name) = zbus::names::BusName::try_from("org.kde.StatusNotifierWatcher") else {
            return false;
        };
        proxy.name_has_owner(name).await.unwrap_or(false)
    }

    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

pub fn send_notification(summary: &str, body: &str) {
    if let Err(err) = notify_rust::Notification::new()
        .appname("Konnext")
        .summary(summary)
        .body(body)
        .show()
    {
        tracing::debug!("desktop notification skipped: {err}");
    }
}

#[cfg(target_os = "linux")]
pub struct KonnextTrayHandle {
    _handle: ksni::Handle<KonnextTray>,
}

#[cfg(target_os = "linux")]
struct KonnextTray {
    tx: mpsc::UnboundedSender<TrayCommand>,
    paused: bool,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for KonnextTray {
    fn id(&self) -> String {
        konnext_proto::APP_ID.to_string()
    }

    fn icon_name(&self) -> String {
        "input-mouse".to_string()
    }

    fn title(&self) -> String {
        "Konnext".to_string()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCommand::ShowWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
        vec![
            StandardItem {
                label: "Show Konnext".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ShowWindow);
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Pause KVM".to_string(),
                checked: self.paused,
                activate: Box::new(|this: &mut Self| {
                    this.paused = !this.paused;
                    let _ = this.tx.send(TrayCommand::TogglePauseKvm);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".to_string(),
                icon_name: "application-exit".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(target_os = "linux")]
pub async fn spawn_tray()
-> Result<(KonnextTrayHandle, mpsc::UnboundedReceiver<TrayCommand>), PlatformError> {
    use ksni::TrayMethods as _;
    let (tx, rx) = mpsc::unbounded_channel();
    let tray = KonnextTray { tx, paused: false };
    let handle = tray
        .spawn()
        .await
        .map_err(|e| PlatformError::Tray(e.to_string()))?;
    Ok((KonnextTrayHandle { _handle: handle }, rx))
}

#[cfg(not(target_os = "linux"))]
#[derive(Debug, Default)]
pub struct KonnextTrayHandle;

#[cfg(not(target_os = "linux"))]
pub fn spawn_desktop_tray()
-> Result<(KonnextTrayHandle, mpsc::UnboundedReceiver<TrayCommand>), PlatformError> {
    use std::cell::RefCell;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    thread_local! {
        static DESKTOP_TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    let show_item = MenuItem::with_id("show", "Show Konnext", true, None);
    let pause_item = MenuItem::with_id("pause", "Pause / Resume KVM", true, None);
    let quit_item = MenuItem::with_id("quit", "Quit Konnext", true, None);
    let menu = Menu::with_items(&[
        &show_item,
        &pause_item,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ])
    .map_err(|e| PlatformError::Tray(e.to_string()))?;

    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u8 {
        for x in 0..16u8 {
            let border = !(2..14).contains(&x) || !(2..14).contains(&y);
            let dot = (6..=9).contains(&x) && (6..=9).contains(&y);
            if border || dot {
                rgba.extend_from_slice(&[28, 113, 216, 255]);
            } else {
                rgba.extend_from_slice(&[245, 245, 247, 255]);
            }
        }
    }
    let icon = Icon::from_rgba(rgba, 16, 16).map_err(|e| PlatformError::Tray(e.to_string()))?;

    let (tx, rx) = mpsc::unbounded_channel();
    let tx_click = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = ev
        {
            let _ = tx_click.send(TrayCommand::ShowWindow);
        }
    }));

    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |ev: MenuEvent| {
        match ev.id().0.as_str() {
            "show" => {
                let _ = tx.send(TrayCommand::ShowWindow);
            }
            "pause" => {
                let _ = tx.send(TrayCommand::TogglePauseKvm);
            }
            "quit" => {
                let _ = tx.send(TrayCommand::Quit);
            }
            _ => {}
        }
    })));

    let tray = TrayIconBuilder::new()
        .with_tooltip("Konnext")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()
        .map_err(|e| PlatformError::Tray(e.to_string()))?;

    DESKTOP_TRAY.with(|cell| {
        *cell.borrow_mut() = Some(tray);
    });

    Ok((KonnextTrayHandle, rx))
}
