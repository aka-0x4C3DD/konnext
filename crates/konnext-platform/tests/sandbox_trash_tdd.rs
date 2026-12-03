use std::fs;

use konnext_platform::shared_root::{SandboxError, SharedRoot};
use konnext_platform::trash_ops;

fn root() -> (tempfile::TempDir, SharedRoot) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("share");
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/a.txt"), b"a").unwrap();
    let root = SharedRoot::open(&dir, false).unwrap();
    (tmp, root)
}

#[test]
fn resolve_accepts_nested_and_new_paths_inside_root() {
    let (_tmp, root) = root();
    assert_eq!(root.resolve("").unwrap(), root.root());
    let existing = root.resolve("sub/a.txt").unwrap();
    assert!(existing.starts_with(root.root()) && existing.is_file());
    let fresh = root.resolve("sub/new/deeper.bin").unwrap();
    assert!(fresh.starts_with(root.root()) && !fresh.exists());
    assert_eq!(root.relative(&existing).as_deref(), Some("sub/a.txt"));
}

#[test]
fn resolve_rejects_traversal_absolute_drive_streams_and_nul() {
    let (_tmp, root) = root();
    for bad in [
        "../x",
        "sub/../../x",
        "/etc/passwd",
        "a//b",
        "./a",
        "C:foo",
        "report.txt:secret",
        "a\\b",
        "a\0b",
        "sub/..",
    ] {
        assert!(
            matches!(root.resolve(bad), Err(SandboxError::Unsafe(_))),
            "{bad:?} must be rejected"
        );
    }
}

#[cfg(unix)]
#[test]
fn resolve_rejects_symlink_escape_even_to_new_children() {
    let (tmp, root) = root();
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret"), b"s").unwrap();
    std::os::unix::fs::symlink(&outside, root.root().join("link")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret"), root.root().join("sub/file-link")).unwrap();
    assert!(root.resolve("link").is_err());
    assert!(root.resolve("link/secret").is_err());
    assert!(root.resolve("link/new-file").is_err());
    assert!(root.resolve("sub/file-link").is_err());
}

#[test]
fn read_only_root_refuses_trash() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("f"), b"x").unwrap();
    let ro = SharedRoot::open(tmp.path(), true).unwrap();
    assert!(matches!(ro.trash("f"), Err(SandboxError::ReadOnly)));
    assert!(tmp.path().join("f").exists());
}

#[test]
fn trash_removes_file_from_root_and_refuses_the_root() {
    let (_tmp, root) = root();
    root.trash("sub/a.txt").unwrap();
    assert!(!root.root().join("sub/a.txt").exists());
    assert!(root.trash("").is_err());
}

#[test]
fn move_to_trash_takes_a_real_file_away() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("gone.txt");
    fs::write(&f, b"bye").unwrap();
    trash_ops::move_to_trash(&f).unwrap();
    assert!(!f.exists());
    assert!(trash_ops::move_to_trash(&f).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn freedesktop_fallback_writes_files_and_info_per_spec() {
    let tmp = tempfile::tempdir().unwrap();
    let trash = tmp.path().join("Trash");
    let f = tmp.path().join("my file %1.txt");
    fs::write(&f, b"data").unwrap();
    let dest = trash_ops::freedesktop::trash_into(&f, &trash).unwrap();
    assert!(!f.exists());
    assert_eq!(fs::read(&dest).unwrap(), b"data");

    let info = fs::read_to_string(trash.join("info/my file %1.txt.trashinfo")).unwrap();
    assert!(info.starts_with("[Trash Info]\nPath="));
    assert!(info.contains("my%20file%20%251.txt"));
    let date = info
        .lines()
        .find_map(|l| l.strip_prefix("DeletionDate="))
        .unwrap();
    assert_eq!(date.len(), 19);

    // Name collision gets a numeric suffix instead of overwriting.
    fs::write(&f, b"second").unwrap();
    let dest2 = trash_ops::freedesktop::trash_into(&f, &trash).unwrap();
    assert_ne!(dest, dest2);
    assert_eq!(fs::read(&dest).unwrap(), b"data");
    assert_eq!(fs::read(&dest2).unwrap(), b"second");
    assert!(trash.join("info/my file %1.txt.2.trashinfo").exists());
}
