#[cfg(target_os = "linux")]
use tokio::sync::mpsc;

#[cfg(target_os = "linux")]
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
