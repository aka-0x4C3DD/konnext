use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use quinn::Connection;
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::error::NetError;

const CHUNK_SIZE: usize = 256 * 1024;
const STREAM_HEADER_LEN: usize = 32;

#[derive(Debug, Clone)]
pub struct ReceiveSandbox {
    canonical_root: PathBuf,
}

impl ReceiveSandbox {
    pub fn new(root: &Path) -> Result<Self, NetError> {
        std::fs::create_dir_all(root)?;
        let canonical_root = std::fs::canonicalize(root)?;
        Ok(Self { canonical_root })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    pub fn resolve_safe_dest(&self, relative_path: &str) -> Result<PathBuf, NetError> {
        if relative_path.is_empty()
            || relative_path.contains('\0')
            || relative_path.starts_with('\\')
        {
            return Err(NetError::UnsafePath(relative_path.to_string()));
        }

        let rel = Path::new(relative_path);
        let mut clean = PathBuf::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(part) => clean.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(NetError::UnsafePath(relative_path.to_string()));
                }
            }
        }

        if clean.as_os_str().is_empty() {
            return Err(NetError::UnsafePath(relative_path.to_string()));
        }

        let mut cursor = self.canonical_root.clone();
        for comp in clean.components() {
            cursor.push(comp);
            if let Ok(meta) = std::fs::symlink_metadata(&cursor)
                && meta.file_type().is_symlink()
            {
                return Err(NetError::UnsafePath(format!(
                    "symlink component rejected: {relative_path}"
                )));
            }
        }

        Ok(self.canonical_root.join(clean))
    }
}

pub async fn send_file_over_connection(
    conn: &Connection,
    transfer_id: Uuid,
    src_path: &Path,
    parallel_streams: usize,
) -> Result<(), NetError> {
    let meta = fs::metadata(src_path).await?;
    let total_size = meta.len();
    let streams = parallel_streams.clamp(1, 8);

    if total_size == 0 {
        let mut send = conn
            .open_uni()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        write_stream_header(&mut send, transfer_id, 0, 0).await?;
        send.finish()
            .map_err(|e| NetError::Connection(e.to_string()))?;
        return Ok(());
    }

    let range_size = total_size.div_ceil(streams as u64);
    let mut handles = Vec::with_capacity(streams);

    for idx in 0..streams {
        let start = (idx as u64) * range_size;
        if start >= total_size {
            break;
        }
        let end = ((idx as u64 + 1) * range_size).min(total_size);
        let len = end - start;
        let conn = conn.clone();
        let path = src_path.to_path_buf();

        handles.push(tokio::spawn(async move {
            let mut file = fs::File::open(&path).await?;
            file.seek(SeekFrom::Start(start)).await?;
            let mut send = conn
                .open_uni()
                .await
                .map_err(|e| NetError::Connection(e.to_string()))?;
            write_stream_header(&mut send, transfer_id, start, len).await?;

            let mut remaining = len;
            let mut buf = vec![0u8; CHUNK_SIZE];
            while remaining > 0 {
                let to_read = usize::try_from(remaining)
                    .unwrap_or(CHUNK_SIZE)
                    .min(CHUNK_SIZE);
                let n = file.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    return Err(NetError::Connection("unexpected EOF on source file".into()));
                }
                send.write_all(&buf[..n])
                    .await
                    .map_err(|e| NetError::Connection(e.to_string()))?;
                remaining -= n as u64;
            }
            send.finish()
                .map_err(|e| NetError::Connection(e.to_string()))?;
            Ok::<(), NetError>(())
        }));
    }

    for handle in handles {
        handle
            .await
            .map_err(|e| NetError::Connection(e.to_string()))??;
    }

    Ok(())
}

pub async fn receive_file_from_connection(
    conn: &Connection,
    sandbox: &ReceiveSandbox,
    expected_transfer_id: Uuid,
    relative_path: &str,
    expected_size: u64,
    expected_blake3: [u8; 32],
) -> Result<PathBuf, NetError> {
    let dest = sandbox.resolve_safe_dest(relative_path)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).await?;
    }

    let part_path = PathBuf::from(format!("{}.konnext.part", dest.display()));
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .truncate(true)
        .open(&part_path)
        .await?;
    file.set_len(expected_size).await?;
    let shared_file = Arc::new(Mutex::new(file));

    let res = receive_streams_into_part(
        conn,
        &shared_file,
        expected_transfer_id,
        expected_size,
        expected_blake3,
    )
    .await;

    drop(shared_file);
    match res {
        Ok(()) => {
            fs::rename(&part_path, &dest).await?;
            Ok(dest)
        }
        Err(err) => {
            let _ = fs::remove_file(&part_path).await;
            Err(err)
        }
    }
}

async fn receive_streams_into_part(
    conn: &Connection,
    shared_file: &Arc<Mutex<fs::File>>,
    expected_transfer_id: Uuid,
    expected_size: u64,
    expected_blake3: [u8; 32],
) -> Result<(), NetError> {
    let mut received_bytes = 0u64;
    let mut tasks = Vec::new();

    if expected_size == 0 {
        let mut recv = conn
            .accept_uni()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        let (tid, _off, len) = read_stream_header(&mut recv).await?;
        if tid != expected_transfer_id || len != 0 {
            return Err(NetError::Connection(
                "invalid zero-length stream header".into(),
            ));
        }
    } else {
        while received_bytes < expected_size {
            let mut recv = conn
                .accept_uni()
                .await
                .map_err(|e| NetError::Connection(e.to_string()))?;
            let (tid, offset, len) = read_stream_header(&mut recv).await?;
            if tid != expected_transfer_id {
                return Err(NetError::Connection("transfer id mismatch".into()));
            }
            let end = offset
                .checked_add(len)
                .ok_or_else(|| NetError::Connection("range overflow".into()))?;
            if end > expected_size {
                return Err(NetError::Connection(
                    "range exceeds declared file size".into(),
                ));
            }
            received_bytes = received_bytes
                .checked_add(len)
                .ok_or_else(|| NetError::Connection("total size overflow".into()))?;

            let file_ref = Arc::clone(shared_file);
            tasks.push(tokio::spawn(async move {
                let mut pos = offset;
                let mut rem = len;
                let mut buf = vec![0u8; CHUNK_SIZE];
                while rem > 0 {
                    let want = usize::try_from(rem).unwrap_or(CHUNK_SIZE).min(CHUNK_SIZE);
                    let chunk = recv
                        .read(&mut buf[..want])
                        .await
                        .map_err(|e| NetError::Connection(e.to_string()))?;
                    let Some(n) = chunk else {
                        return Err(NetError::Connection("truncated file stream".into()));
                    };
                    let mut guard = file_ref.lock().await;
                    guard.seek(SeekFrom::Start(pos)).await?;
                    guard.write_all(&buf[..n]).await?;
                    drop(guard);
                    pos += n as u64;
                    rem -= n as u64;
                }
                Ok::<(), NetError>(())
            }));
        }
    }

    for task in tasks {
        task.await
            .map_err(|e| NetError::Connection(e.to_string()))??;
    }

    let mut guard = shared_file.lock().await;
    guard.flush().await?;
    guard.seek(SeekFrom::Start(0)).await?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let n = guard.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = *hasher.finalize().as_bytes();
    if actual != expected_blake3 {
        return Err(NetError::IntegrityMismatch);
    }

    Ok(())
}

async fn write_stream_header(
    send: &mut quinn::SendStream,
    transfer_id: Uuid,
    offset: u64,
    len: u64,
) -> Result<(), NetError> {
    let mut hdr = [0u8; STREAM_HEADER_LEN];
    hdr[..16].copy_from_slice(transfer_id.as_bytes());
    hdr[16..24].copy_from_slice(&offset.to_be_bytes());
    hdr[24..32].copy_from_slice(&len.to_be_bytes());
    send.write_all(&hdr)
        .await
        .map_err(|e| NetError::Connection(e.to_string()))
}

async fn read_stream_header(recv: &mut quinn::RecvStream) -> Result<(Uuid, u64, u64), NetError> {
    let mut hdr = [0u8; STREAM_HEADER_LEN];
    recv.read_exact(&mut hdr)
        .await
        .map_err(|e| NetError::Connection(e.to_string()))?;
    let tid = Uuid::from_bytes(hdr[..16].try_into().expect("16 bytes"));
    let offset = u64::from_be_bytes(hdr[16..24].try_into().expect("8 bytes"));
    let len = u64::from_be_bytes(hdr[24..32].try_into().expect("8 bytes"));
    Ok((tid, offset, len))
}
