use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use tokio::sync::mpsc;

use crate::error::PlatformError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceSignal {
    RaiseWindow,
    Notify { title: String, body: String },
}

pub enum AcquireOutcome {
    Primary(SingleInstanceGuard),
    SecondaryNotifiedPrimary,
}

pub struct SingleInstanceGuard {
    rx: mpsc::UnboundedReceiver<InstanceSignal>,
    #[cfg(unix)]
    socket_path: PathBuf,
}

impl SingleInstanceGuard {
    #[cfg(unix)]
    pub async fn acquire(socket_path: &Path) -> Result<AcquireOutcome, PlatformError> {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::{UnixListener, UnixStream};

        if socket_path.exists() {
            match UnixStream::connect(socket_path).await {
                Ok(mut stream) => {
                    stream
                        .write_all(b"RAISE\n")
                        .await
                        .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
                    return Ok(AcquireOutcome::SecondaryNotifiedPrimary);
                }
                Err(_) => {
                    let _ = std::fs::remove_file(socket_path);
                }
            }
        }

        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(socket_path)
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        let (tx, rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            while let Ok((mut conn, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                if let Ok(n) = conn.read(&mut buf).await
                    && let Ok(text) = std::str::from_utf8(&buf[..n])
                {
                    let trimmed = text.trim();
                    if trimmed == "RAISE" {
                        let _ = tx.send(InstanceSignal::RaiseWindow);
                    } else if let Some(rest) = trimmed.strip_prefix("NOTIFY\t") {
                        let (title, body) = rest.split_once('\t').unwrap_or((rest, ""));
                        let _ = tx.send(InstanceSignal::Notify {
                            title: title.to_string(),
                            body: body.to_string(),
                        });
                    }
                }
            }
        });

        Ok(AcquireOutcome::Primary(Self {
            rx,
            socket_path: socket_path.to_path_buf(),
        }))
    }

    #[cfg(not(unix))]
    #[allow(clippy::unused_async, clippy::unnecessary_wraps)]
    pub async fn acquire(_socket_path: &Path) -> Result<AcquireOutcome, PlatformError> {
        let (_tx, rx) = mpsc::unbounded_channel();
        Ok(AcquireOutcome::Primary(Self { rx }))
    }

    #[cfg(unix)]
    pub async fn send_task_alert(
        socket_path: &Path,
        title: &str,
        body: &str,
    ) -> Result<(), PlatformError> {
        use tokio::io::AsyncWriteExt as _;
        use tokio::net::UnixStream;

        let clean_title = sanitize_ipc_field(title);
        let clean_body = sanitize_ipc_field(body);
        let payload = format!("NOTIFY\t{clean_title}\t{clean_body}\n");
        let mut stream = UnixStream::connect(socket_path)
            .await
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        stream
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        Ok(())
    }

    #[cfg(not(unix))]
    #[allow(clippy::unused_async)]
    pub async fn send_task_alert(
        _socket_path: &Path,
        _title: &str,
        _body: &str,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::SingleInstance(
            "CLI --notify IPC requires Unix domain socket support".into(),
        ))
    }

    pub async fn recv_wakeup(&mut self) -> Option<InstanceSignal> {
        self.rx.recv().await
    }

    pub fn try_recv_wakeup(&mut self) -> Option<InstanceSignal> {
        self.rx.try_recv().ok()
    }
}

#[cfg(unix)]
fn sanitize_ipc_field(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => ' ',
            other => other,
        })
        .take(512)
        .collect()
}

#[cfg(unix)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}
