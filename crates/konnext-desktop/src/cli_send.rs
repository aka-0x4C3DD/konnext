use std::io;
use std::path::{Path, PathBuf};

use konnext_platform::project_dirs;
use konnext_proto::identity::CertFingerprint;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;

const MAX_IPC_REQUEST_BYTES: u64 = 64 * 1024;
pub const PORTABLE_MARKER_FILENAME: &str = "konnext-portable.marker";
pub const PORTABLE_DATA_DIR_NAME: &str = "konnext-portable-data";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortableSource {
    CliFlag,
    ExecutableStem,
    MarkerFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfigResolution {
    pub config_dir: PathBuf,
    pub portable_active: bool,
    pub portable_source: Option<PortableSource>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Gui {
        config_dir: Option<PathBuf>,
        port_override: Option<u16>,
        portable: bool,
    },
    PrintVersion,
    PrintAppId,
    Notify {
        config_dir: Option<PathBuf>,
        portable: bool,
        title: String,
        body: String,
    },
    Send {
        config_dir: Option<PathBuf>,
        portable: bool,
        peer_fp: Option<CertFingerprint>,
        paths: Vec<PathBuf>,
    },
}

fn exe_dir_or_dot(exe_path: &Path) -> &Path {
    match exe_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

#[must_use]
pub fn detect_portable_source(exe_path: &Path, portable_flag: bool) -> Option<PortableSource> {
    if portable_flag {
        return Some(PortableSource::CliFlag);
    }
    if let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) {
        let lower = stem.to_ascii_lowercase();
        if lower.ends_with("-portable")
            || lower.contains("-portable-")
            || lower.contains("-portable ")
        {
            return Some(PortableSource::ExecutableStem);
        }
    }
    if exe_dir_or_dot(exe_path)
        .join(PORTABLE_MARKER_FILENAME)
        .is_file()
    {
        return Some(PortableSource::MarkerFile);
    }
    None
}

#[must_use]
pub fn default_standard_config_dir() -> PathBuf {
    project_dirs().map_or_else(
        || PathBuf::from(".konnext-state"),
        |d| d.config_dir().to_path_buf(),
    )
}

#[must_use]
pub fn resolve_launch_config_resolution(
    exe_path: &Path,
    custom_config_dir: Option<PathBuf>,
    portable_flag: bool,
    fallback_dir: PathBuf,
) -> LaunchConfigResolution {
    let portable_source = detect_portable_source(exe_path, portable_flag);
    let portable_active = portable_source.is_some();
    let config_dir = if let Some(custom) = custom_config_dir {
        custom
    } else if portable_active {
        exe_dir_or_dot(exe_path).join(PORTABLE_DATA_DIR_NAME)
    } else {
        fallback_dir
    };
    LaunchConfigResolution {
        config_dir,
        portable_active,
        portable_source,
    }
}

#[must_use]
pub fn resolve_launch_config_dir(
    exe_path: &Path,
    custom_config_dir: Option<PathBuf>,
    portable_flag: bool,
) -> PathBuf {
    resolve_launch_config_resolution(
        exe_path,
        custom_config_dir,
        portable_flag,
        default_standard_config_dir(),
    )
    .config_dir
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendIpcRequest {
    pub peer_fp: Option<[u8; 32]>,
    pub paths: Vec<PathBuf>,
}

impl SendIpcRequest {
    #[must_use]
    pub fn new(peer_fp: Option<CertFingerprint>, paths: Vec<PathBuf>) -> Self {
        Self {
            peer_fp: peer_fp.map(|fp| fp.0),
            paths,
        }
    }

    #[must_use]
    pub fn fingerprint(&self) -> Option<CertFingerprint> {
        self.peer_fp.map(CertFingerprint)
    }
}

pub fn parse_fingerprint(raw: &str) -> Result<CertFingerprint, String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-' && !c.is_whitespace())
        .collect();
    if cleaned.len() != 64 {
        return Err(format!(
            "invalid peer fingerprint `{raw}`: expected 64 hex chars"
        ));
    }
    let mut bytes = [0u8; 32];
    for (idx, chunk) in cleaned.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let hex_pair = std::str::from_utf8(chunk)
            .map_err(|_| format!("invalid UTF-8 in fingerprint `{raw}`"))?;
        bytes[idx] = u8::from_str_radix(hex_pair, 16)
            .map_err(|_| format!("invalid hex byte `{hex_pair}` in fingerprint"))?;
    }
    Ok(CertFingerprint(bytes))
}

pub fn validate_send_paths<S: AsRef<str>>(raw_paths: &[S]) -> Result<Vec<PathBuf>, String> {
    if raw_paths.is_empty() {
        return Err("--send requires at least one file path".to_string());
    }
    let mut out = Vec::with_capacity(raw_paths.len());
    for item in raw_paths {
        let raw = item.as_ref();
        if raw.is_empty() || raw.contains('\0') {
            return Err("file path must not be empty or contain NUL".to_string());
        }
        let canon = std::fs::canonicalize(raw)
            .map_err(|e| format!("failed to resolve path `{raw}`: {e}"))?;
        let meta = std::fs::metadata(&canon)
            .map_err(|e| format!("failed to inspect `{}`: {e}", canon.display()))?;
        if !meta.is_file() {
            return Err(format!("`{}` is not a regular file", canon.display()));
        }
        out.push(canon);
    }
    Ok(out)
}

pub fn parse_cli_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut config_dir: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut portable = false;
    let mut notify_args: Option<(String, String)> = None;
    let mut send_mode = false;
    let mut peer_fp: Option<CertFingerprint> = None;
    let mut raw_paths: Vec<String> = Vec::new();
    let mut end_of_options = false;

    while let Some(arg) = iter.next() {
        if end_of_options {
            raw_paths.push(arg);
            continue;
        }
        match arg.as_str() {
            "--" => end_of_options = true,
            "--version" => return Ok(CliCommand::PrintVersion),
            "--app-id" => return Ok(CliCommand::PrintAppId),
            "--portable" => portable = true,
            "--config-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--config-dir requires a path".to_string())?;
                config_dir = Some(PathBuf::from(val));
            }
            "--port" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--port requires a port number".to_string())?;
                port_override = Some(
                    val.parse::<u16>()
                        .map_err(|_| format!("invalid --port value `{val}`"))?,
                );
            }
            "--notify" => {
                let title = iter.next().unwrap_or_else(|| "Task completed".to_string());
                let body = iter.next().unwrap_or_default();
                notify_args = Some((title, body));
            }
            "--send" => send_mode = true,
            "--peer" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--peer requires a fingerprint".to_string())?;
                peer_fp = Some(parse_fingerprint(&val)?);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unrecognized option `{other}` (use `--` before filenames starting with `-`)"
                ));
            }
            positional => raw_paths.push(positional.to_string()),
        }
    }

    if send_mode {
        let paths = validate_send_paths(&raw_paths)?;
        return Ok(CliCommand::Send {
            config_dir,
            portable,
            peer_fp,
            paths,
        });
    }
    if peer_fp.is_some() {
        return Err("--peer is only valid alongside --send".to_string());
    }
    if let Some((title, body)) = notify_args {
        return Ok(CliCommand::Notify {
            config_dir,
            portable,
            title,
            body,
        });
    }
    Ok(CliCommand::Gui {
        config_dir,
        port_override,
        portable,
    })
}

pub struct SendIpcServer {
    rx: mpsc::UnboundedReceiver<SendIpcRequest>,
    endpoint_path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for SendIpcServer {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.endpoint_path);
    }
}

impl SendIpcServer {
    pub fn bind(config_dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(config_dir)?;
        let (tx, rx) = mpsc::unbounded_channel();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let sock_path = config_dir.join("konnext-send.sock");
            let _ = std::fs::remove_file(&sock_path);
            let listener = tokio::net::UnixListener::bind(&sock_path)?;
            let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
            let task = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    handle_ipc_stream(stream, &tx).await;
                }
            });
            Ok(Self {
                rx,
                endpoint_path: sock_path,
                task,
            })
        }

        #[cfg(not(unix))]
        {
            let port_file = config_dir.join("konnext-send.port");
            let std_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            std_listener.set_nonblocking(true)?;
            let listener = tokio::net::TcpListener::from_std(std_listener)?;
            let port = listener.local_addr()?.port();
            std::fs::write(&port_file, port.to_string())?;
            let task = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    handle_ipc_stream(stream, &tx).await;
                }
            });
            Ok(Self {
                rx,
                endpoint_path: port_file,
                task,
            })
        }
    }

    pub async fn recv(&mut self) -> Option<SendIpcRequest> {
        self.rx.recv().await
    }

    pub fn try_recv(&mut self) -> Option<SendIpcRequest> {
        self.rx.try_recv().ok()
    }
}

async fn handle_ipc_stream<S>(mut stream: S, tx: &mpsc::UnboundedSender<SendIpcRequest>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    if let Ok(req) = read_validated_request(&mut stream).await
        && tx.send(req).is_ok()
    {
        let _ = stream.write_all(&[1u8]).await;
        let _ = stream.flush().await;
    }
    let _ = stream.shutdown().await;
}

async fn write_ipc_request<S>(mut stream: S, bytes: &[u8]) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    stream
        .write_all(bytes)
        .await
        .map_err(|e| format!("failed writing send IPC payload: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("failed flushing send IPC payload: {e}"))?;
    stream
        .shutdown()
        .await
        .map_err(|e| format!("failed closing send IPC stream: {e}"))?;
    let mut ack = [0u8; 1];
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        stream.read_exact(&mut ack),
    )
    .await;
    Ok(())
}

async fn read_validated_request<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<SendIpcRequest> {
    let mut buf = Vec::new();
    let mut limited = reader.take(MAX_IPC_REQUEST_BYTES);
    limited.read_to_end(&mut buf).await?;
    let mut req: SendIpcRequest =
        serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let raw_strs: Vec<String> = req
        .paths
        .iter()
        .filter_map(|p| p.to_str().map(ToOwned::to_owned))
        .collect();
    if raw_strs.len() != req.paths.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "non-UTF-8 path in send IPC request",
        ));
    }
    req.paths = validate_send_paths(&raw_strs)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    Ok(req)
}

pub async fn send_over_ipc(config_dir: &Path, req: &SendIpcRequest) -> Result<(), String> {
    let bytes = serde_json::to_vec(req).map_err(|e| format!("encode request failed: {e}"))?;

    #[cfg(unix)]
    {
        let sock_path = config_dir.join("konnext-send.sock");
        let stream = tokio::net::UnixStream::connect(&sock_path)
            .await
            .map_err(|e| format!("Konnext send socket unavailable ({e})"))?;
        write_ipc_request(stream, &bytes).await
    }

    #[cfg(not(unix))]
    {
        let port_file = config_dir.join("konnext-send.port");
        let port_str = std::fs::read_to_string(&port_file)
            .map_err(|e| format!("Konnext send port file unavailable ({e})"))?;
        let port: u16 = port_str
            .trim()
            .parse()
            .map_err(|_| "corrupt Konnext send port file".to_string())?;
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| format!("Konnext send IPC connect failed ({e})"))?;
        write_ipc_request(stream, &bytes).await
    }
}
