//! Mounting shared folders: a Linux FUSE passthrough over the
//! [`crate::shared_root::SharedRoot`] sandbox, plus pure builders (and one real
//! executor) for the OS mount commands used to attach a peer's `WebDAV`/`SFTP`
//! share on every platform.

use std::io::{self, Write as _};
use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use crate::error::PlatformError;

#[cfg(target_os = "linux")]
pub use linux::{MountGuard, SandboxFuse, mount};

fn invalid(msg: impl Into<String>) -> PlatformError {
    PlatformError::Io(io::Error::new(io::ErrorKind::InvalidInput, msg.into()))
}

/// A program plus its arguments; never passes through a shell.
#[derive(Clone, PartialEq, Eq)]
pub struct MountCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Secret fed to the child's stdin (`sshfs` `password_stdin`).
    pub stdin: Option<String>,
}

impl std::fmt::Debug for MountCommand {
    /// Arguments may carry a token (`net use`), so only their count is shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MountCommand")
            .field("program", &self.program)
            .field("args", &format_args!("<{} redacted>", self.args.len()))
            .field("stdin", &self.stdin.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl MountCommand {
    fn new(program: &str, args: Vec<String>) -> Self {
        Self {
            program: program.to_string(),
            args,
            stdin: None,
        }
    }
}

/// Host name or IP literal; returned in URL form (IPv6 bracketed).
fn url_host(host: &str) -> Result<String, PlatformError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(match ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        });
    }
    let ok = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['-', '.'])
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if ok {
        Ok(host.to_string())
    } else {
        Err(invalid(format!("unsafe host {host:?}")))
    }
}

/// One path segment, user name, share name or token: `[A-Za-z0-9._~-]`, no
/// leading `-`, never `.`/`..`.
fn label<'a>(what: &str, value: &'a str) -> Result<&'a str, PlatformError> {
    let ok = !value.is_empty()
        && value.len() <= 255
        && value != "."
        && value != ".."
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-'));
    if ok {
        Ok(value)
    } else {
        Err(invalid(format!("unsafe {what} {value:?}")))
    }
}

/// Unix mountpoint path (`/run/...`, `/mnt/...`) without `..` or control chars,
/// checked lexically so pure builders behave identically on Linux, macOS, and Windows.
fn mountpoint_arg(mountpoint: &Path) -> Result<String, PlatformError> {
    let text = mountpoint
        .to_str()
        .filter(|s| {
            s.starts_with('/')
                && !s.split('/').any(|seg| seg == "..")
                && !s.chars().any(char::is_control)
        })
        .ok_or_else(|| invalid(format!("unsafe mountpoint {}", mountpoint.display())))?;
    Ok(text.to_string())
}

fn drive_arg(drive: char) -> Result<String, PlatformError> {
    if drive.is_ascii_alphabetic() {
        Ok(format!("{}:", drive.to_ascii_uppercase()))
    } else {
        Err(invalid(format!("unsafe drive letter {drive:?}")))
    }
}

/// Linux: `gio mount dav://host:port/path`.
pub fn gio_mount_webdav(host: &str, port: u16, path: &str) -> Result<MountCommand, PlatformError> {
    let host = url_host(host)?;
    let segments: Vec<&str> = if path.is_empty() {
        Vec::new()
    } else {
        path.split('/')
            .map(|s| label("path segment", s))
            .collect::<Result<_, _>>()?
    };
    Ok(MountCommand::new(
        "gio",
        vec![
            "mount".into(),
            format!("dav://{host}:{port}/{}", segments.join("/")),
        ],
    ))
}

/// Linux: `sshfs user@host:/ mountpoint -p port -o password_stdin`.
pub fn sshfs_mount(
    user: &str,
    host: &str,
    port: u16,
    mountpoint: &Path,
    password: &str,
) -> Result<MountCommand, PlatformError> {
    let user = label("user", user)?;
    let host = url_host(host)?;
    let mountpoint = mountpoint_arg(mountpoint)?;
    if password.is_empty() || password.chars().any(char::is_control) {
        return Err(invalid("unsafe sshfs password"));
    }
    let mut cmd = MountCommand::new(
        "sshfs",
        vec![
            format!("{user}@{host}:/"),
            mountpoint,
            "-p".into(),
            port.to_string(),
            "-o".into(),
            "password_stdin".into(),
        ],
    );
    cmd.stdin = Some(format!("{password}\n"));
    Ok(cmd)
}

/// Linux: `fusermount3 -u mountpoint`.
pub fn fusermount_unmount(mountpoint: &Path) -> Result<MountCommand, PlatformError> {
    Ok(MountCommand::new(
        "fusermount3",
        vec!["-u".into(), mountpoint_arg(mountpoint)?],
    ))
}

/// Windows: `net use X: http://host:port/ /user:konnext token`.
pub fn net_use_mount(
    drive: char,
    host: &str,
    port: u16,
    token: &str,
) -> Result<MountCommand, PlatformError> {
    let drive = drive_arg(drive)?;
    let host = url_host(host)?;
    let token = label("token", token)?;
    Ok(MountCommand::new(
        "net",
        vec![
            "use".into(),
            drive,
            format!("http://{host}:{port}/"),
            "/user:konnext".into(),
            token.into(),
        ],
    ))
}

/// Windows: `net use X: /delete`.
pub fn net_use_unmount(drive: char) -> Result<MountCommand, PlatformError> {
    Ok(MountCommand::new(
        "net",
        vec!["use".into(), drive_arg(drive)?, "/delete".into()],
    ))
}

/// macOS: `mount_webdav -S http://host:port/ /Volumes/name`.
pub fn mount_webdav_macos(
    host: &str,
    port: u16,
    name: &str,
) -> Result<MountCommand, PlatformError> {
    let host = url_host(host)?;
    let name = label("share name", name)?;
    Ok(MountCommand::new(
        "mount_webdav",
        vec![
            "-S".into(),
            format!("http://{host}:{port}/"),
            format!("/Volumes/{name}"),
        ],
    ))
}

/// macOS: `umount /Volumes/name`.
pub fn umount_macos(name: &str) -> Result<MountCommand, PlatformError> {
    let name = label("share name", name)?;
    Ok(MountCommand::new(
        "umount",
        vec![format!("/Volumes/{name}")],
    ))
}

/// Really execute `cmd`. A missing binary or a non-zero exit is an error that
/// carries stderr; the arguments (which may hold a token) are never echoed.
pub fn run(cmd: &MountCommand) -> Result<Output, PlatformError> {
    let fail = |what: String| PlatformError::Io(io::Error::other(what));
    let mut child = Command::new(&cmd.program)
        .args(&cmd.args)
        .stdin(if cmd.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(format!("cannot start {}: {e}", cmd.program)))?;
    if let (Some(input), Some(mut pipe)) = (&cmd.stdin, child.stdin.take()) {
        match pipe.write_all(input.as_bytes()) {
            Ok(()) => {}
            // The child exited early; its exit status and stderr explain why.
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
            Err(e) => return Err(fail(format!("cannot feed {}: {e}", cmd.program))),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| fail(format!("cannot wait for {}: {e}", cmd.program)))?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(fail(format!(
            "{} failed ({}): {}",
            cmd.program,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::fs::{self, DirBuilder, File, FileTimes, OpenOptions, Permissions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, SystemTime};

    use fuser::{
        BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
        Generation, INodeNo, LockOwner, MountOption, OpenAccMode, OpenFlags, Owner, RenameFlags,
        ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen,
        ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
    };

    use crate::error::PlatformError;
    use crate::shared_root::{SandboxError, SharedRoot};

    /// Kept short: peers may change the backing folder behind the mount.
    const TTL: Duration = Duration::from_secs(1);

    fn errno_of(err: SandboxError) -> Errno {
        match err {
            SandboxError::Unsafe(_) => Errno::EACCES,
            SandboxError::ReadOnly => Errno::EROFS,
            SandboxError::Io(e) => Errno::from(e),
            SandboxError::Trash(_) => Errno::EIO,
        }
    }

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct AttrChanges {
        mode: Option<u32>,
        size: Option<u64>,
        atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        fh: Option<FileHandle>,
    }

    /// Bijection between kernel inode numbers and sandbox-relative paths.
    struct Inodes {
        paths: HashMap<u64, String>,
        ids: HashMap<String, u64>,
        next: u64,
    }

    impl Inodes {
        fn new() -> Self {
            Self {
                paths: HashMap::from([(INodeNo::ROOT.0, String::new())]),
                ids: HashMap::from([(String::new(), INodeNo::ROOT.0)]),
                next: INodeNo::ROOT.0 + 1,
            }
        }

        fn id_for(&mut self, rel: &str) -> u64 {
            if let Some(id) = self.ids.get(rel) {
                return *id;
            }
            let id = self.next;
            self.next += 1;
            self.paths.insert(id, rel.to_string());
            self.ids.insert(rel.to_string(), id);
            id
        }

        fn in_tree(key: &str, root: &str) -> bool {
            key == root || key.strip_prefix(root).is_some_and(|r| r.starts_with('/'))
        }

        fn remove_tree(&mut self, rel: &str) {
            let doomed: Vec<String> = self
                .ids
                .keys()
                .filter(|k| Self::in_tree(k, rel))
                .cloned()
                .collect();
            for key in doomed {
                if let Some(id) = self.ids.remove(&key) {
                    self.paths.remove(&id);
                }
            }
        }

        fn move_tree(&mut self, old: &str, new: &str) {
            self.remove_tree(new);
            let moved: Vec<String> = self
                .ids
                .keys()
                .filter(|k| Self::in_tree(k, old))
                .cloned()
                .collect();
            for key in moved {
                if let Some(id) = self.ids.remove(&key) {
                    let renamed = format!("{new}{}", &key[old.len()..]);
                    self.paths.insert(id, renamed.clone());
                    self.ids.insert(renamed, id);
                }
            }
        }
    }

    /// FUSE passthrough over a [`SharedRoot`]: every path goes through
    /// [`SharedRoot::resolve`], deletes go to the OS Trash.
    pub struct SandboxFuse {
        root: SharedRoot,
        inodes: Mutex<Inodes>,
        handles: Mutex<HashMap<u64, Arc<File>>>,
        next_fh: AtomicU64,
    }

    impl std::fmt::Debug for SandboxFuse {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SandboxFuse")
                .field("root", &self.root)
                .finish_non_exhaustive()
        }
    }

    impl SandboxFuse {
        #[must_use]
        pub fn new(root: SharedRoot) -> Self {
            Self {
                root,
                inodes: Mutex::new(Inodes::new()),
                handles: Mutex::new(HashMap::new()),
                next_fh: AtomicU64::new(1),
            }
        }

        fn rel_of(&self, ino: INodeNo) -> Result<String, Errno> {
            lock(&self.inodes)
                .paths
                .get(&ino.0)
                .cloned()
                .ok_or(Errno::ENOENT)
        }

        fn child_rel(&self, parent: INodeNo, name: &OsStr) -> Result<String, Errno> {
            let name = name.to_str().ok_or(Errno::EINVAL)?;
            let parent = self.rel_of(parent)?;
            Ok(if parent.is_empty() {
                name.to_string()
            } else {
                format!("{parent}/{name}")
            })
        }

        fn real(&self, rel: &str) -> Result<PathBuf, Errno> {
            self.root.resolve(rel).map_err(errno_of)
        }

        fn writable(&self) -> Result<(), Errno> {
            self.root.ensure_writable().map_err(errno_of)
        }

        fn id_for(&self, rel: &str) -> u64 {
            lock(&self.inodes).id_for(rel)
        }

        fn attr(&self, rel: &str) -> Result<FileAttr, Errno> {
            let meta = fs::symlink_metadata(self.real(rel)?).map_err(Errno::from)?;
            let mut attr = FileAttr::try_from(&meta).map_err(Errno::from)?;
            attr.ino = INodeNo(self.id_for(rel));
            Ok(attr)
        }

        fn add_handle(&self, file: File) -> FileHandle {
            let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
            lock(&self.handles).insert(fh, Arc::new(file));
            FileHandle(fh)
        }

        fn handle(&self, fh: FileHandle) -> Result<Arc<File>, Errno> {
            lock(&self.handles).get(&fh.0).cloned().ok_or(Errno::EBADF)
        }

        fn open_file(&self, ino: INodeNo, flags: OpenFlags) -> Result<FileHandle, Errno> {
            let path = self.real(&self.rel_of(ino)?)?;
            let acc = flags.acc_mode();
            let mut options = OpenOptions::new();
            options.read(acc != OpenAccMode::O_WRONLY);
            if acc != OpenAccMode::O_RDONLY {
                self.writable()?;
                options.write(true);
            }
            let file = options.open(path).map_err(Errno::from)?;
            Ok(self.add_handle(file))
        }

        fn read_at(&self, fh: FileHandle, offset: u64, size: u32) -> Result<Vec<u8>, Errno> {
            let file = self.handle(fh)?;
            let cap = usize::try_from(size).unwrap_or(usize::MAX);
            let mut buf = vec![0_u8; cap];
            let mut filled = 0_usize;
            while filled < buf.len() {
                let pos = offset.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
                match file.read_at(&mut buf[filled..], pos) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e.into()),
                }
            }
            buf.truncate(filled);
            Ok(buf)
        }

        fn write_at(&self, fh: FileHandle, offset: u64, data: &[u8]) -> Result<u32, Errno> {
            self.writable()?;
            self.handle(fh)?
                .write_all_at(data, offset)
                .map_err(Errno::from)?;
            u32::try_from(data.len()).map_err(|_| Errno::EINVAL)
        }

        fn create_file(
            &self,
            parent: INodeNo,
            name: &OsStr,
            mode: u32,
        ) -> Result<(FileAttr, FileHandle), Errno> {
            self.writable()?;
            let rel = self.child_rel(parent, name)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(self.real(&rel)?)
                .map_err(Errno::from)?;
            let attr = self.attr(&rel)?;
            Ok((attr, self.add_handle(file)))
        }

        fn make_dir(&self, parent: INodeNo, name: &OsStr, mode: u32) -> Result<FileAttr, Errno> {
            self.writable()?;
            let rel = self.child_rel(parent, name)?;
            DirBuilder::new()
                .mode(mode)
                .create(self.real(&rel)?)
                .map_err(Errno::from)?;
            self.attr(&rel)
        }

        fn trash_entry(&self, parent: INodeNo, name: &OsStr, want_dir: bool) -> Result<(), Errno> {
            self.writable()?;
            let rel = self.child_rel(parent, name)?;
            let path = self.real(&rel)?;
            let meta = fs::symlink_metadata(&path).map_err(Errno::from)?;
            if want_dir {
                if !meta.is_dir() {
                    return Err(Errno::ENOTDIR);
                }
                if fs::read_dir(&path).map_err(Errno::from)?.next().is_some() {
                    return Err(Errno::ENOTEMPTY);
                }
            } else if meta.is_dir() {
                return Err(Errno::EISDIR);
            }
            self.root.trash(&rel).map_err(errno_of)?;
            lock(&self.inodes).remove_tree(&rel);
            Ok(())
        }

        fn move_entry(
            &self,
            parent: INodeNo,
            name: &OsStr,
            newparent: INodeNo,
            newname: &OsStr,
            flags: RenameFlags,
        ) -> Result<(), Errno> {
            if !flags.is_empty() {
                return Err(Errno::EINVAL);
            }
            self.writable()?;
            let old = self.child_rel(parent, name)?;
            let new = self.child_rel(newparent, newname)?;
            let (from, to) = (self.real(&old)?, self.real(&new)?);
            if old == new {
                return Ok(());
            }
            fs::symlink_metadata(&from).map_err(Errno::from)?;
            if fs::symlink_metadata(&to).is_ok() {
                // POSIX rename would destroy the target: Trash it instead.
                self.root.trash(&new).map_err(errno_of)?;
            }
            fs::rename(from, to).map_err(Errno::from)?;
            lock(&self.inodes).move_tree(&old, &new);
            Ok(())
        }

        fn change_attr(&self, ino: INodeNo, changes: &AttrChanges) -> Result<FileAttr, Errno> {
            let rel = self.rel_of(ino)?;
            let path = self.real(&rel)?;
            if changes.mode.is_some()
                || changes.size.is_some()
                || changes.atime.is_some()
                || changes.mtime.is_some()
            {
                self.writable()?;
            }
            if let Some(size) = changes.size {
                let open = changes.fh.and_then(|h| self.handle(h).ok());
                match open {
                    Some(file) => file.set_len(size),
                    None => OpenOptions::new()
                        .write(true)
                        .open(&path)
                        .and_then(|f| f.set_len(size)),
                }
                .map_err(Errno::from)?;
            }
            if let Some(mode) = changes.mode {
                fs::set_permissions(&path, Permissions::from_mode(mode & 0o7777))
                    .map_err(Errno::from)?;
            }
            if changes.atime.is_some() || changes.mtime.is_some() {
                let concrete = |t: TimeOrNow| match t {
                    TimeOrNow::SpecificTime(t) => t,
                    TimeOrNow::Now => SystemTime::now(),
                };
                let mut stamps = FileTimes::new();
                if let Some(t) = changes.atime {
                    stamps = stamps.set_accessed(concrete(t));
                }
                if let Some(t) = changes.mtime {
                    stamps = stamps.set_modified(concrete(t));
                }
                File::open(&path)
                    .and_then(|f| f.set_times(stamps))
                    .map_err(Errno::from)?;
            }
            self.attr(&rel)
        }

        fn list_dir(&self, ino: INodeNo) -> Result<Vec<(u64, FileType, String)>, Errno> {
            let rel = self.rel_of(ino)?;
            let parent_rel = rel.rsplit_once('/').map_or("", |(p, _)| p);
            let mut entries = vec![
                (ino.0, FileType::Directory, ".".to_string()),
                (
                    self.id_for(parent_rel),
                    FileType::Directory,
                    "..".to_string(),
                ),
            ];
            let mut found = Vec::new();
            for entry in fs::read_dir(self.real(&rel)?).map_err(Errno::from)? {
                let entry = entry.map_err(Errno::from)?;
                let kind = entry.file_type().ok().and_then(FileType::from_std);
                // Symlinks are invisible: following them could leave the sandbox.
                if let (Some(kind), Ok(name)) = (kind, entry.file_name().into_string())
                    && kind != FileType::Symlink
                {
                    found.push((kind, name));
                }
            }
            found.sort_by(|a, b| a.1.cmp(&b.1));
            for (kind, name) in found {
                let child = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                entries.push((self.id_for(&child), kind, name));
            }
            Ok(entries)
        }
    }

    impl Filesystem for SandboxFuse {
        fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
            match self.child_rel(parent, name).and_then(|rel| self.attr(&rel)) {
                Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
                Err(e) => reply.error(e),
            }
        }

        fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
            match self.rel_of(ino).and_then(|rel| self.attr(&rel)) {
                Ok(attr) => reply.attr(&TTL, &attr),
                Err(e) => reply.error(e),
            }
        }

        fn setattr(
            &self,
            _req: &Request,
            ino: INodeNo,
            mode: Option<u32>,
            _uid: Option<u32>,
            _gid: Option<u32>,
            size: Option<u64>,
            atime: Option<TimeOrNow>,
            mtime: Option<TimeOrNow>,
            _ctime: Option<SystemTime>,
            fh: Option<FileHandle>,
            _crtime: Option<SystemTime>,
            _chgtime: Option<SystemTime>,
            _bkuptime: Option<SystemTime>,
            _flags: Option<fuser::BsdFileFlags>,
            _kill_suid_gid: bool,
            reply: ReplyAttr,
        ) {
            let changes = AttrChanges {
                mode,
                size,
                atime,
                mtime,
                fh,
            };
            match self.change_attr(ino, &changes) {
                Ok(attr) => reply.attr(&TTL, &attr),
                Err(e) => reply.error(e),
            }
        }

        fn mkdir(
            &self,
            _req: &Request,
            parent: INodeNo,
            name: &OsStr,
            mode: u32,
            umask: u32,
            _owner: Owner,
            reply: ReplyEntry,
        ) {
            match self.make_dir(parent, name, mode & !umask) {
                Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
                Err(e) => reply.error(e),
            }
        }

        fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
            match self.trash_entry(parent, name, false) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            }
        }

        fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
            match self.trash_entry(parent, name, true) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            }
        }

        fn rename(
            &self,
            _req: &Request,
            parent: INodeNo,
            name: &OsStr,
            newparent: INodeNo,
            newname: &OsStr,
            flags: RenameFlags,
            _owner: Option<Owner>,
            reply: ReplyEmpty,
        ) {
            match self.move_entry(parent, name, newparent, newname, flags) {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            }
        }

        fn open(
            &self,
            _req: &Request,
            ino: INodeNo,
            flags: OpenFlags,
            _kill_suid_gid: bool,
            reply: ReplyOpen,
        ) {
            match self.open_file(ino, flags) {
                Ok(fh) => reply.opened(fh, FopenFlags::empty()),
                Err(e) => reply.error(e),
            }
        }

        fn read(
            &self,
            _req: &Request,
            _ino: INodeNo,
            fh: FileHandle,
            offset: u64,
            size: u32,
            _flags: OpenFlags,
            _lock_owner: Option<LockOwner>,
            reply: ReplyData,
        ) {
            match self.read_at(fh, offset, size) {
                Ok(data) => reply.data(&data),
                Err(e) => reply.error(e),
            }
        }

        fn write(
            &self,
            _req: &Request,
            _ino: INodeNo,
            fh: FileHandle,
            offset: u64,
            data: &[u8],
            _write_flags: WriteFlags,
            _flags: OpenFlags,
            _lock_owner: Option<LockOwner>,
            reply: ReplyWrite,
        ) {
            match self.write_at(fh, offset, data) {
                Ok(n) => reply.written(n),
                Err(e) => reply.error(e),
            }
        }

        fn create(
            &self,
            _req: &Request,
            parent: INodeNo,
            name: &OsStr,
            mode: u32,
            umask: u32,
            _flags: i32,
            _kill_suid_gid: bool,
            _owner: Owner,
            reply: ReplyCreate,
        ) {
            match self.create_file(parent, name, mode & !umask) {
                Ok((attr, fh)) => {
                    reply.created(&TTL, &attr, Generation(0), fh, FopenFlags::empty());
                }
                Err(e) => reply.error(e),
            }
        }

        fn flush(
            &self,
            _req: &Request,
            _ino: INodeNo,
            fh: FileHandle,
            _lock_owner: LockOwner,
            reply: ReplyEmpty,
        ) {
            match self.handle(fh) {
                Ok(_) => reply.ok(),
                Err(e) => reply.error(e),
            }
        }

        fn fsync(
            &self,
            _req: &Request,
            _ino: INodeNo,
            fh: FileHandle,
            datasync: bool,
            reply: ReplyEmpty,
        ) {
            let synced = self.handle(fh).and_then(|file| {
                if datasync {
                    file.sync_data()
                } else {
                    file.sync_all()
                }
                .map_err(Errno::from)
            });
            match synced {
                Ok(()) => reply.ok(),
                Err(e) => reply.error(e),
            }
        }

        fn release(
            &self,
            _req: &Request,
            _ino: INodeNo,
            fh: FileHandle,
            _flags: OpenFlags,
            _lock_owner: Option<LockOwner>,
            _flush: bool,
            reply: ReplyEmpty,
        ) {
            lock(&self.handles).remove(&fh.0);
            reply.ok();
        }

        fn readdir(
            &self,
            _req: &Request,
            ino: INodeNo,
            _fh: FileHandle,
            offset: u64,
            mut reply: ReplyDirectory,
        ) {
            let entries = match self.list_dir(ino) {
                Ok(entries) => entries,
                Err(e) => return reply.error(e),
            };
            let skip = usize::try_from(offset).unwrap_or(usize::MAX);
            for (next_offset, (id, kind, name)) in (1_u64..).zip(entries).skip(skip) {
                if reply.add(INodeNo(id), next_offset, kind, name) {
                    break;
                }
            }
            reply.ok();
        }

        fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
            reply.statfs(0, 0, 0, 0, 0, 4096, 255, 4096);
        }
    }

    /// A live mount; dropping it (or [`unmount`](Self::unmount)) unmounts.
    #[derive(Debug)]
    pub struct MountGuard {
        session: BackgroundSession,
        mountpoint: PathBuf,
    }

    impl MountGuard {
        #[must_use]
        pub fn mountpoint(&self) -> &Path {
            &self.mountpoint
        }

        /// Unmount and wait for the FUSE session to end.
        pub fn unmount(self) -> Result<(), PlatformError> {
            self.session.umount_and_join().map_err(PlatformError::Io)
        }
    }

    /// Mount `root` at `mountpoint` through the kernel FUSE driver. A read-only
    /// root is mounted read-only (and refuses mutations itself with `EROFS`).
    #[allow(clippy::field_reassign_with_default)] // `Config` is non_exhaustive: no struct-update syntax.
    pub fn mount(root: SharedRoot, mountpoint: &Path) -> Result<MountGuard, PlatformError> {
        let mut options = vec![
            MountOption::FSName("konnext".into()),
            MountOption::Subtype("konnext".into()),
            MountOption::NoAtime,
            MountOption::DefaultPermissions,
        ];
        if root.read_only() {
            options.push(MountOption::RO);
        }
        let mut config = Config::default();
        config.mount_options = options;
        let session = fuser::spawn_mount(SandboxFuse::new(root), mountpoint, &config)
            .map_err(PlatformError::Io)?;
        Ok(MountGuard {
            session,
            mountpoint: mountpoint.to_path_buf(),
        })
    }
}
