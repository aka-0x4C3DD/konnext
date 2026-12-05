//! Real pseudo-terminal sessions (Unix PTY on Linux/macOS, `ConPTY` on Windows) via `portable-pty`.
//!
//! The host always runs the *user's login shell*; peers can never name an executable
//! (see `konnext_proto::terminal`). Output is chunked to `MAX_PTY_CHUNK_BYTES` and delivered
//! through a bounded channel so a slow consumer applies back-pressure to the child.

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::io::{Read, Write};
#[cfg(windows)]
use std::sync::Condvar;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::sync::{Arc, Mutex};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::time::Duration;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use konnext_proto::terminal::MAX_PTY_CHUNK_BYTES;
use konnext_proto::terminal::MAX_PTY_DIMENSION;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;
use tokio::sync::mpsc;

/// Bounded queue depth between the blocking PTY reader and the async consumer.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const OUTPUT_QUEUE_CHUNKS: usize = 64;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const CHILD_POLL: Duration = Duration::from_millis(20);
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const EXIT_DRAIN_GRACE: Duration = Duration::from_millis(500);
#[cfg(windows)]
const CONPTY_INIT_WAIT: Duration = Duration::from_millis(300);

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

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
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

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod desktop_pty {
    use super::{
        Arc, AtomicBool, CHILD_POLL, Child, CommandBuilder, Duration, EXIT_DRAIN_GRACE,
        MAX_PTY_CHUNK_BYTES, MAX_PTY_DIMENSION, MasterPty, Mutex, OUTPUT_QUEUE_CHUNKS, Ordering,
        PtyError, PtyEvent, PtyProgram, PtySize, Read, Write, backend, mpsc, native_pty_system,
    };
    #[cfg(windows)]
    use super::{CONPTY_INIT_WAIT, Condvar, DsrScanner};

    type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;
    #[cfg(windows)]
    type ConPtyGate = Arc<(Mutex<bool>, Condvar)>;

    pub struct PtySession {
        master: Mutex<Box<dyn MasterPty + Send>>,
        writer: SharedWriter,
        #[cfg(windows)]
        conpty_gate: ConPtyGate,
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
            let writer: SharedWriter =
                Arc::new(Mutex::new(pair.master.take_writer().map_err(backend)?));
            #[cfg(windows)]
            let conpty_gate: ConPtyGate = Arc::new((Mutex::new(false), Condvar::new()));
            let pid = child.process_id();

            let (tx, rx) = mpsc::channel(OUTPUT_QUEUE_CHUNKS);
            let kill = Arc::new(AtomicBool::new(false));
            let reader_done = Arc::new(AtomicBool::new(false));
            drop(tokio::task::spawn_blocking({
                let (tx, done) = (tx.clone(), Arc::clone(&reader_done));
                #[cfg(windows)]
                let (writer_for_pump, gate_for_pump) =
                    (Arc::clone(&writer), Arc::clone(&conpty_gate));
                move || {
                    #[cfg(windows)]
                    pump_output(reader, &tx, &done, &writer_for_pump, &gate_for_pump);
                    #[cfg(not(windows))]
                    pump_output(reader, &tx, &done);
                }
            }));
            drop(tokio::task::spawn_blocking({
                let (kill, done) = (Arc::clone(&kill), reader_done);
                move || reap_child(child, &kill, &done, &tx)
            }));
            Ok((
                Self {
                    master: Mutex::new(pair.master),
                    writer,
                    #[cfg(windows)]
                    conpty_gate,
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
            #[cfg(windows)]
            self.wait_conpty_ready();
            let mut w = self.writer.lock().map_err(|_| PtyError::Closed)?;
            w.write_all(data)?;
            w.flush()?;
            Ok(())
        }

        #[cfg(windows)]
        fn wait_conpty_ready(&self) {
            let (lock, cvar) = &*self.conpty_gate;
            if let Ok(guard) = lock.lock()
                && !*guard
                && let Ok((mut guard, _)) =
                    cvar.wait_timeout_while(guard, CONPTY_INIT_WAIT, |ready| !*ready)
            {
                *guard = true;
            }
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
    fn pump_output(
        mut reader: Box<dyn Read + Send>,
        tx: &mpsc::Sender<PtyEvent>,
        done: &AtomicBool,
        #[cfg(windows)] writer: &Mutex<Box<dyn Write + Send>>,
        #[cfg(windows)] gate: &(Mutex<bool>, Condvar),
    ) {
        let mut buf = vec![0u8; MAX_PTY_CHUNK_BYTES];
        #[cfg(windows)]
        let mut dsr = DsrScanner::default();
        // Linux reports EIO at hangup; any read error ends the stream like EOF.
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            #[cfg(windows)]
            answer_conpty_dsr(&mut dsr, &buf[..n], writer, gate);
            if tx
                .blocking_send(PtyEvent::Output(buf[..n].to_vec()))
                .is_err()
            {
                break;
            }
        }
        #[cfg(windows)]
        mark_conpty_ready(gate);
        done.store(true, Ordering::Release);
    }

    #[cfg(windows)]
    fn answer_conpty_dsr(
        dsr: &mut DsrScanner,
        chunk: &[u8],
        writer: &Mutex<Box<dyn Write + Send>>,
        gate: &(Mutex<bool>, Condvar),
    ) {
        let replies = dsr.feed(chunk);
        if replies.is_empty() {
            return;
        }
        if let Ok(mut w) = writer.lock() {
            for reply in replies {
                let _ = w.write_all(reply);
            }
            let _ = w.flush();
        }
        mark_conpty_ready(gate);
    }

    #[cfg(windows)]
    fn mark_conpty_ready(gate: &(Mutex<bool>, Condvar)) {
        if let Ok(mut ready) = gate.0.lock()
            && !*ready
        {
            *ready = true;
            gate.1.notify_all();
        }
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
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use desktop_pty::PtySession;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod mobile_pty {
    use super::{PtyError, PtyEvent, PtyProgram, mpsc};

    /// Placeholder PTY session on targets without a local pseudo-terminal daemon.
    pub struct PtySession(std::convert::Infallible);

    impl PtySession {
        /// PTY hosting is unavailable on Android and iOS targets.
        pub fn spawn(
            _program: &PtyProgram,
            _cols: u16,
            _rows: u16,
        ) -> Result<(Self, mpsc::Receiver<PtyEvent>), PtyError> {
            Err(PtyError::Backend(
                "local PTY shell hosting requires Linux, Windows, or macOS".into(),
            ))
        }

        #[must_use]
        pub const fn process_id(&self) -> Option<u32> {
            match self.0 {}
        }

        pub fn write_input(&self, _data: &[u8]) -> Result<(), PtyError> {
            match self.0 {}
        }

        pub fn resize(&self, _cols: u16, _rows: u16) -> Result<(), PtyError> {
            match self.0 {}
        }

        pub const fn close(&self) {
            match self.0 {}
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub use mobile_pty::PtySession;

#[cfg(any(windows, test))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum DsrState {
    #[default]
    Ground,
    Esc,
    Csi,
    CsiPrivate,
    Csi6,
    CsiPrivate6,
}

/// Streaming detector for `ConPTY` cursor-inheritance DSR queries (`ESC[6n` / `ESC[?6n`).
#[cfg(any(windows, test))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct DsrScanner {
    state: DsrState,
}

#[cfg(any(windows, test))]
impl DsrScanner {
    fn feed(&mut self, chunk: &[u8]) -> Vec<&'static [u8]> {
        let mut replies = Vec::new();
        for &byte in chunk {
            if byte == 0x1b {
                self.state = DsrState::Esc;
                continue;
            }
            self.state = match (self.state, byte) {
                (DsrState::Esc, b'[') => DsrState::Csi,
                (DsrState::Csi, b'?') => DsrState::CsiPrivate,
                (DsrState::Csi, b'6') => DsrState::Csi6,
                (DsrState::CsiPrivate, b'6') => DsrState::CsiPrivate6,
                (DsrState::Csi6, b'n') => {
                    replies.push(b"\x1b[1;1R".as_slice());
                    DsrState::Ground
                }
                (DsrState::CsiPrivate6, b'n') => {
                    replies.push(b"\x1b[?1;1R".as_slice());
                    DsrState::Ground
                }
                _ => DsrState::Ground,
            };
        }
        replies
    }
}

#[cfg(test)]
mod tests {
    use super::DsrScanner;

    #[test]
    fn dsr_scanner_detects_standard_and_private_cpr_across_splits() {
        const EMPTY: [&[u8]; 0] = [];
        let mut scanner = DsrScanner::default();
        assert_eq!(scanner.feed(b"\x1b[?9001h\x1b[31mhello\x1b[5n"), EMPTY);
        assert_eq!(scanner.feed(b"\x1b[6n"), vec![b"\x1b[1;1R".as_slice()]);

        // Split byte-by-byte across chunks, including aborted CSI before valid DSR.
        assert_eq!(scanner.feed(b"\x1b[\x1b"), EMPTY);
        assert_eq!(scanner.feed(b"["), EMPTY);
        assert_eq!(scanner.feed(b"6"), EMPTY);
        assert_eq!(scanner.feed(b"n"), vec![b"\x1b[1;1R".as_slice()]);

        // Private DECXCPR (`ESC [ ? 6 n`) split across chunks.
        assert_eq!(scanner.feed(b"\x1b[?"), EMPTY);
        assert_eq!(scanner.feed(b"6n"), vec![b"\x1b[?1;1R".as_slice()]);
    }
}
