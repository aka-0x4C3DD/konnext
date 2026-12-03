//! Canonical sandbox for shared folders: every path a peer, WebDAV/SFTP client or
//! FUSE caller names is validated lexically and again at the filesystem layer.

use std::io;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use crate::error::PlatformError;
use crate::trash_ops;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("path escapes the shared folder or is unsafe: {0}")]
    Unsafe(String),
    #[error("shared folder is read-only")]
    ReadOnly,
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("trash error: {0}")]
    Trash(#[from] PlatformError),
}

#[derive(Debug, Clone)]
pub struct SharedRoot {
    root: PathBuf,
    read_only: bool,
}

impl SharedRoot {
    /// Open an existing directory as a sandbox root.
    pub fn open(root: &Path, read_only: bool) -> Result<Self, SandboxError> {
        let root = std::fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(SandboxError::Unsafe(format!(
                "{} is not a directory",
                root.display()
            )));
        }
        Ok(Self { root, read_only })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub const fn read_only(&self) -> bool {
        self.read_only
    }

    pub const fn ensure_writable(&self) -> Result<(), SandboxError> {
        if self.read_only {
            Err(SandboxError::ReadOnly)
        } else {
            Ok(())
        }
    }

    /// Resolve a `/`-separated relative path (`""` is the root) to a real path inside
    /// the root. Rejects `..`, `.`, empty parts, absolute paths, drive prefixes, `:`
    /// (NTFS streams / `C:foo`), backslashes, NUL and symlink escapes.
    pub fn resolve(&self, relative: &str) -> Result<PathBuf, SandboxError> {
        let unsafe_path = || SandboxError::Unsafe(relative.to_string());
        if relative.is_empty() {
            return Ok(self.root.clone());
        }
        if relative.contains(['\0', '\\', ':']) {
            return Err(unsafe_path());
        }
        let mut cursor = self.root.clone();
        for part in relative.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err(unsafe_path());
            }
            let mut comps = Path::new(part).components();
            if !matches!(
                (comps.next(), comps.next()),
                (Some(Component::Normal(_)), None)
            ) {
                return Err(unsafe_path());
            }
            cursor.push(part);
            match std::fs::symlink_metadata(&cursor) {
                Ok(meta) if meta.file_type().is_symlink() => return Err(unsafe_path()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.confirm_inside(&cursor).map_err(|_| unsafe_path())?;
        Ok(cursor)
    }

    /// Canonicalize the deepest existing ancestor and require it to stay under the root.
    fn confirm_inside(&self, path: &Path) -> Result<(), SandboxError> {
        let mut probe = path;
        loop {
            match std::fs::canonicalize(probe) {
                Ok(real) if real.starts_with(&self.root) => return Ok(()),
                Ok(real) => return Err(SandboxError::Unsafe(real.display().to_string())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    probe = probe
                        .parent()
                        .ok_or_else(|| SandboxError::Unsafe(path.display().to_string()))?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Inverse of [`resolve`](Self::resolve) for paths already inside the root.
    #[must_use]
    pub fn relative(&self, absolute: &Path) -> Option<String> {
        let rel = absolute.strip_prefix(&self.root).ok()?;
        let parts: Option<Vec<&str>> = rel
            .components()
            .map(|c| match c {
                Component::Normal(p) => p.to_str(),
                _ => None,
            })
            .collect();
        Some(parts?.join("/"))
    }

    /// Delete = move to the OS Trash. Refuses the root itself and read-only roots.
    pub fn trash(&self, relative: &str) -> Result<(), SandboxError> {
        self.ensure_writable()?;
        if relative.is_empty() {
            return Err(SandboxError::Unsafe("cannot trash the shared root".into()));
        }
        let path = self.resolve(relative)?;
        trash_ops::move_to_trash(&path)?;
        Ok(())
    }
}
