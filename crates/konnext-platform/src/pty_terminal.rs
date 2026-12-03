//! Real pseudo-terminal sessions (Unix PTY on Linux/macOS, `ConPTY` on Windows) via `portable-pty`.
//!
//! The host always runs the *user's login shell*; peers can never name an executable
//! (see `konnext_proto::terminal`). Output is chunked to `MAX_PTY_CHUNK_BYTES` and delivered
//! through a bounded channel so a slow consumer applies back-pressure to the child.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use konnext_proto::terminal::{MAX_PTY_CHUNK_BYTES, MAX_PTY_DIMENSION};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;
use tokio::sync::mpsc;

/// Bounded queue depth between the blocking PTY reader and the async consumer.
const OUTPUT_QUEUE_CHUNKS: usize = 64;
const CHILD_POLL: Duration = Duration::from_millis(20);
const EXIT_DRAIN_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Error)]
pub enum PtyError {
    #[error("pty size {cols}x{rows} out of range 1..={MAX_PTY_DIMENSION}")]
    BadSize { cols: u16, rows: u16 },
    #[error("pty backend error: {0}")]
    Backend(String),
    #[error("pty io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("pty session already closed")]
    Closed,
}

fn backend(e: impl std::fmt::Display) -> PtyError {
    PtyError::Backend(e.to_string())
}

/// What to run inside the PTY.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyProgram {
    /// The user's login shell (host-chosen; the only variant reachable from the network).
    LoginShell,
    /// Local-only explicit program (`argv[0]` + args). Never constructed from peer input.
    Exec(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyEvent {
    /// Raw terminal bytes, at most `MAX_PTY_CHUNK_BYTES` each.
    Output(Vec<u8>),
    /// The child exited (`None` when killed by a signal / status unavailable).
    Exited(Option<i32>),
}

pub struct PtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    pid: Option<u32>,
    kill: Arc<AtomicBool>,
}

fn pty_size(cols: u16, rows: u16) -> Result<PtySize, PtyError> {
    let ok = (1..=MAX_PTY_DIMENSION).contains(&cols) && (1..=MAX_PTY_DIMENSION).contains(&rows);
    if ok {
        Ok(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    } else {
        Err(PtyError::BadSize { cols, rows })
    }
}

fn command_for(program: &PtyProgram) -> Result<CommandBuilder, PtyError> {
    let mut cmd = match program {
        PtyProgram::LoginShell => CommandBuilder::new_default_prog(),
        PtyProgram::Exec(argv) => {
            let (first, rest) = argv
                .split_first()
                .ok_or_else(|| PtyError::Backend("empty argv".into()))?;
            let mut c = CommandBuilder::new(first);
            c.args(rest);
            c
        }
    };
    cmd.env("TERM", "xterm-256color");
    Ok(cmd)
}

impl PtySession {
    /// Spawn `program` in a fresh PTY. Returns the session and its event stream.
    ///
    /// Must be called inside a tokio runtime (uses `spawn_blocking`).
    pub fn spawn(
        program: &PtyProgram,
        cols: u16,
        rows: u16,
    ) -> Result<(Self, mpsc::Receiver<PtyEvent>), PtyError> {
        let size = pty_size(cols, rows)?;
        let pair = native_pty_system().openpty(size).map_err(backend)?;
        let child = pair
            .slave
            .spawn_command(command_for(program)?)
            .map_err(backend)?;
        // Close our copy of the slave so EOF is observable when the child exits.
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(backend)?;
        let writer = pair.master.take_writer().map_err(backend)?;
        let pid = child.process_id();

        let (tx, rx) = mpsc::channel(OUTPUT_QUEUE_CHUNKS);
        let kill = Arc::new(AtomicBool::new(false));
        let reader_done = Arc::new(AtomicBool::new(false));
        drop(tokio::task::spawn_blocking({
            let (tx, done) = (tx.clone(), Arc::clone(&reader_done));
            move || pump_output(reader, &tx, &done)
        }));
        drop(tokio::task::spawn_blocking({
            let (kill, done) = (Arc::clone(&kill), reader_done);
            move || reap_child(child, &kill, &done, &tx)
        }));
        Ok((
            Self {
                master: Mutex::new(pair.master),
                writer: Mutex::new(writer),
                pid,
                kill,
            },
            rx,
        ))
    }

    #[must_use]
    pub const fn process_id(&self) -> Option<u32> {
        self.pid
    }

    /// Write keyboard bytes to the child (callers chunk to the protocol maximum).
    pub fn write_input(&self, data: &[u8]) -> Result<(), PtyError> {
        if self.kill.load(Ordering::Acquire) {
            return Err(PtyError::Closed);
        }
        let mut w = self.writer.lock().map_err(|_| PtyError::Closed)?;
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PtyError> {
        let size = pty_size(cols, rows)?;
        self.master
            .lock()
            .map_err(|_| PtyError::Closed)?
            .resize(size)
            .map_err(backend)
    }

    /// Ask the reaper to terminate the child (SIGHUP then SIGKILL / `TerminateProcess`).
    pub fn close(&self) {
        self.kill.store(true, Ordering::Release);
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Blocking reader: PTY master -> bounded channel, in protocol-sized chunks.
fn pump_output(mut reader: Box<dyn Read + Send>, tx: &mpsc::Sender<PtyEvent>, done: &AtomicBool) {
    let mut buf = vec![0u8; MAX_PTY_CHUNK_BYTES];
    // Linux reports EIO at hangup; any read error ends the stream like EOF.
    while let Ok(n) = reader.read(&mut buf) {
        if n == 0
            || tx
                .blocking_send(PtyEvent::Output(buf[..n].to_vec()))
                .is_err()
        {
            break;
        }
    }
    done.store(true, Ordering::Release);
}

/// Blocking reaper: polls the child, honours kill requests, and always reaps (no zombies).
fn reap_child(
    mut child: Box<dyn Child + Send + Sync>,
    kill: &AtomicBool,
    reader_done: &AtomicBool,
    tx: &mpsc::Sender<PtyEvent>,
) {
    let mut killed = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Err(_) => break None,
            Ok(None) => {}
        }
        if kill.load(Ordering::Acquire) && !killed {
            killed = true;
            let _ = child.kill();
        }
        std::thread::sleep(CHILD_POLL);
    };
    // Let the reader drain trailing output before announcing the exit.
    let mut waited = Duration::ZERO;
    while !reader_done.load(Ordering::Acquire) && waited < EXIT_DRAIN_GRACE {
        std::thread::sleep(CHILD_POLL);
        waited += CHILD_POLL;
    }
    let code = status
        .filter(|s| s.signal().is_none())
        .and_then(|s| i32::try_from(s.exit_code()).ok());
    let _ = tx.blocking_send(PtyEvent::Exited(code));
}
