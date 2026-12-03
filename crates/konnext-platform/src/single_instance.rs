use std::path::{Path, PathBuf};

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
                if let Ok(n) = conn.read(&mut buf).await {
                    dispatch_ipc_bytes(&tx, &buf[..n]);
                }
            }
        });

        Ok(AcquireOutcome::Primary(Self {
            rx,
            socket_path: socket_path.to_path_buf(),
        }))
    }

    #[cfg(not(unix))]
    pub async fn acquire(socket_path: &Path) -> Result<AcquireOutcome, PlatformError> {
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::{TcpListener, TcpStream};

        if socket_path.exists()
            && let Ok(raw) = std::fs::read_to_string(socket_path)
            && let Ok(addr) = raw.trim().parse::<SocketAddr>()
            && addr.ip().is_loopback()
        {
            match TcpStream::connect(addr).await {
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
        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        std::fs::write(socket_path, local_addr.to_string())?;
        let (tx, rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            while let Ok((mut conn, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                if let Ok(n) = conn.read(&mut buf).await {
                    dispatch_ipc_bytes(&tx, &buf[..n]);
                }
            }
        });

        Ok(AcquireOutcome::Primary(Self {
            rx,
            socket_path: socket_path.to_path_buf(),
        }))
    }

    #[cfg(unix)]
    pub async fn send_task_alert(
        socket_path: &Path,
        title: &str,
        body: &str,
    ) -> Result<(), PlatformError> {
        use tokio::io::AsyncWriteExt as _;
        use tokio::net::UnixStream;

        let payload = format_task_alert_payload(title, body);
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
    pub async fn send_task_alert(
        socket_path: &Path,
        title: &str,
        body: &str,
    ) -> Result<(), PlatformError> {
        use std::net::SocketAddr;

        use tokio::io::AsyncWriteExt as _;
        use tokio::net::TcpStream;

        let raw = std::fs::read_to_string(socket_path)
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        let addr: SocketAddr = raw
            .trim()
            .parse()
            .map_err(|e: std::net::AddrParseError| PlatformError::SingleInstance(e.to_string()))?;
        if !addr.ip().is_loopback() {
            return Err(PlatformError::SingleInstance(
                "refusing non-loopback IPC endpoint".into(),
            ));
        }
        let payload = format_task_alert_payload(title, body);
        let mut stream = TcpStream::connect(addr)
            .await
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        stream
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| PlatformError::SingleInstance(e.to_string()))?;
        Ok(())
    }

    pub async fn recv_wakeup(&mut self) -> Option<InstanceSignal> {
        self.rx.recv().await
    }

    pub fn try_recv_wakeup(&mut self) -> Option<InstanceSignal> {
        self.rx.try_recv().ok()
    }
}

fn dispatch_ipc_bytes(tx: &mpsc::UnboundedSender<InstanceSignal>, bytes: &[u8]) {
    if let Ok(text) = std::str::from_utf8(bytes) {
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

fn format_task_alert_payload(title: &str, body: &str) -> String {
    let clean_title = sanitize_ipc_field(title);
    let clean_body = sanitize_ipc_field(body);
    format!("NOTIFY\t{clean_title}\t{clean_body}\n")
}

fn sanitize_ipc_field(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => ' ',
            other => other,
        })
        .take(512)
        .collect()
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}
