use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use tokio::sync::mpsc;

use crate::error::PlatformError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceSignal {
    RaiseWindow,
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
                let mut buf = [0u8; 32];
                if let Ok(n) = conn.read(&mut buf).await
                    && std::str::from_utf8(&buf[..n]).is_ok_and(|s| s.trim() == "RAISE")
                {
                    let _ = tx.send(InstanceSignal::RaiseWindow);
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

    pub async fn recv_wakeup(&mut self) -> Option<InstanceSignal> {
        self.rx.recv().await
    }

    pub fn try_recv_wakeup(&mut self) -> Option<InstanceSignal> {
        self.rx.try_recv().ok()
    }
}

#[cfg(unix)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}
