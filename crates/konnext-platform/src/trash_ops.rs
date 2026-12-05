//! Deletions of user-synced files go to the OS Trash, never to `unlink`.

use std::path::Path;

use crate::error::PlatformError;

/// Move `path` (file or directory) to the OS Trash.
///
/// On Linux, when the `trash` crate cannot place the item (e.g. no per-volume
/// trash is usable on a headless box), the `FreeDesktop` Trash spec fallback
/// into `$XDG_DATA_HOME/Trash` is used.
pub fn move_to_trash(path: &Path) -> Result<(), PlatformError> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        match trash::delete(path) {
            Ok(()) => Ok(()),
            #[cfg(target_os = "linux")]
            Err(first) => freedesktop::trash_into_home(path)
                .map(|_| ())
                .map_err(|fallback| {
                    PlatformError::Io(std::io::Error::other(format!(
                        "OS trash failed ({first}); FreeDesktop fallback failed ({fallback})"
                    )))
                }),
            #[cfg(not(target_os = "linux"))]
            Err(err) => Err(PlatformError::Io(std::io::Error::other(format!(
                "OS trash failed: {err}"
            )))),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = path;
        Err(PlatformError::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "OS trash on mobile requires Android/iOS platform bridge",
        )))
    }
}

/// `FreeDesktop` Trash spec 1.0 (`files/` + `info/*.trashinfo`) written directly.
#[cfg(target_os = "linux")]
pub mod freedesktop {
    use std::ffi::OsString;
    use std::fmt::Write as _;
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write as _};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use time::OffsetDateTime;

    static NAME_LOCK: Mutex<()> = Mutex::new(());

    /// Trash into `$XDG_DATA_HOME/Trash` (or `$HOME/.local/share/Trash`).
    pub fn trash_into_home(path: &Path) -> io::Result<PathBuf> {
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
            })
            .ok_or_else(|| io::Error::other("neither XDG_DATA_HOME nor HOME is set"))?;
        trash_into(path, &data_home.join("Trash"))
    }

    /// Move `path` into `trash_dir` (`files/` + `info/`); returns the new location.
    pub fn trash_into(path: &Path, trash_dir: &Path) -> io::Result<PathBuf> {
        let abs = fs::canonicalize(path.parent().unwrap_or_else(|| Path::new(".")))?.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("no file name"))?,
        );
        fs::symlink_metadata(&abs)?;
        let files = trash_dir.join("files");
        let info = trash_dir.join("info");
        fs::create_dir_all(&files)?;
        fs::create_dir_all(&info)?;

        let _guard = NAME_LOCK
            .lock()
            .map_err(|_| io::Error::other("trash lock poisoned"))?;
        let base = abs.file_name().map_or_default(OsStrExt::as_bytes).to_vec();
        let mut n = 1u32;
        let (dest, info_path) = loop {
            let mut name = base.clone();
            if n > 1 {
                name.extend_from_slice(format!(".{n}").as_bytes());
            }
            let name = OsString::from_vec(name);
            let mut info_name = name.clone();
            info_name.push(".trashinfo");
            let (d, i) = (files.join(&name), info.join(info_name));
            if fs::symlink_metadata(&d).is_err() && fs::symlink_metadata(&i).is_err() {
                break (d, i);
            }
            n += 1;
        };
        // Rename first: a cross-device failure then leaves nothing behind.
        fs::rename(&abs, &dest)?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)?;
        f.write_all(trashinfo(&abs, OffsetDateTime::now_utc()).as_bytes())?;
        Ok(dest)
    }

    fn trashinfo(original: &Path, when: OffsetDateTime) -> String {
        let stamp = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            when.year(),
            u8::from(when.month()),
            when.day(),
            when.hour(),
            when.minute(),
            when.second()
        );
        format!(
            "[Trash Info]\nPath={}\nDeletionDate={stamp}\n",
            percent_encode(original.as_os_str().as_bytes())
        )
    }

    fn percent_encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(b));
            } else {
                let _ = write!(out, "%{b:02X}");
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn percent_encoding_keeps_slashes_and_escapes_the_rest() {
            assert_eq!(percent_encode(b"/a b/\xc3\xa9%"), "/a%20b/%C3%A9%25");
        }
    }
}
