use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::PlatformError;

pub const DEFAULT_MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug)]
struct LogInner {
    dir: PathBuf,
    file: File,
    bytes_written: u64,
    max_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct RollingLogWriter {
    inner: Arc<Mutex<LogInner>>,
}

impl RollingLogWriter {
    pub fn new(logs_dir: &Path, max_bytes: u64) -> Result<Self, PlatformError> {
        fs::create_dir_all(logs_dir)?;
        let current = logs_dir.join("konnext.log");
        let file = open_log_file(&current)?;
        let bytes_written = file.metadata()?.len();
        Ok(Self {
            inner: Arc::new(Mutex::new(LogInner {
                dir: logs_dir.to_path_buf(),
                file,
                bytes_written,
                max_bytes: max_bytes.max(128),
            })),
        })
    }
}

impl Write for RollingLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("log mutex poisoned"))?;
        if inner.bytes_written.saturating_add(buf.len() as u64) > inner.max_bytes {
            rotate_logs(&mut inner)?;
        }
        let n = inner.file.write(buf)?;
        inner.bytes_written = inner.bytes_written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("log mutex poisoned"))?;
        inner.file.flush()
    }
}

fn rotate_logs(inner: &mut LogInner) -> io::Result<()> {
    inner.file.flush()?;
    let current = inner.dir.join("konnext.log");
    let backup = inner.dir.join("konnext.log.1");
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    if current.exists() {
        fs::rename(&current, &backup)?;
    }
    inner.file = open_log_file(&current)?;
    inner.bytes_written = 0;
    Ok(())
}

fn open_log_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}
