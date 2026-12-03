//! Real tests for the OS mount helpers: exact argument vectors, injection
//! rejection, real process execution, and (Tier 2) a real kernel FUSE mount.

use std::path::Path;

use konnext_platform::mount_fs::{
    MountCommand, fusermount_unmount, gio_mount_webdav, mount_webdav_macos, net_use_mount,
    net_use_unmount, run, sshfs_mount, umount_macos,
};

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn gio_webdav_exact_args() {
    let cmd = gio_mount_webdav("192.168.1.20", 8443, "photos/2026").unwrap();
    assert_eq!(cmd.program, "gio");
    assert_eq!(
        cmd.args,
        strings(&["mount", "dav://192.168.1.20:8443/photos/2026"])
    );
    assert_eq!(cmd.stdin, None);
    let root = gio_mount_webdav("peer.local", 80, "").unwrap();
    assert_eq!(root.args, strings(&["mount", "dav://peer.local:80/"]));
    let v6 = gio_mount_webdav("::1", 9, "").unwrap();
    assert_eq!(v6.args, strings(&["mount", "dav://[::1]:9/"]));
}

#[test]
fn sshfs_exact_args_and_password_goes_to_stdin() {
    let cmd = sshfs_mount(
        "konnext",
        "10.0.0.7",
        2222,
        Path::new("/run/user/1000/konnext/peer"),
        "s3cret-token",
    )
    .unwrap();
    assert_eq!(cmd.program, "sshfs");
    assert_eq!(
        cmd.args,
        strings(&[
            "konnext@10.0.0.7:/",
            "/run/user/1000/konnext/peer",
            "-p",
            "2222",
            "-o",
            "password_stdin",
        ])
    );
    assert_eq!(cmd.stdin.as_deref(), Some("s3cret-token\n"));
    assert!(!format!("{cmd:?}").contains("s3cret-token"));
    assert!(!cmd.args.iter().any(|a| a.contains("s3cret-token")));
}

#[test]
fn fusermount_unmount_exact_args() {
    let cmd = fusermount_unmount(Path::new("/mnt/konnext")).unwrap();
    assert_eq!(cmd.program, "fusermount3");
    assert_eq!(cmd.args, strings(&["-u", "/mnt/konnext"]));
}

#[test]
fn windows_net_use_exact_args() {
    let cmd = net_use_mount('z', "192.168.1.20", 8080, "tok-EN_1.2~x").unwrap();
    assert_eq!(cmd.program, "net");
    assert_eq!(
        cmd.args,
        strings(&[
            "use",
            "Z:",
            "http://192.168.1.20:8080/",
            "/user:konnext",
            "tok-EN_1.2~x"
        ])
    );
    let del = net_use_unmount('Z').unwrap();
    assert_eq!(del.program, "net");
    assert_eq!(del.args, strings(&["use", "Z:", "/delete"]));
}

#[test]
fn macos_mount_webdav_exact_args() {
    let cmd = mount_webdav_macos("peer.local", 8080, "Peer-Share").unwrap();
    assert_eq!(cmd.program, "mount_webdav");
    assert_eq!(
        cmd.args,
        strings(&["-S", "http://peer.local:8080/", "/Volumes/Peer-Share"])
    );
    let un = umount_macos("Peer-Share").unwrap();
    assert_eq!(un.program, "umount");
    assert_eq!(un.args, strings(&["/Volumes/Peer-Share"]));
}

#[test]
fn hostile_hosts_are_rejected_everywhere() {
    for bad in [
        "",
        "-oProxyCommand=evil",
        "host name",
        "host\tname",
        "host\nname",
        "ho\0st",
        "host/../x",
        "a@b",
        "host;rm",
        "ho$(id)st",
        "host:80",
        ".leading-dot",
        "[::1]",
    ] {
        assert!(
            gio_mount_webdav(bad, 80, "").is_err(),
            "gio accepted {bad:?}"
        );
        assert!(
            sshfs_mount("u", bad, 22, Path::new("/mnt/x"), "p").is_err(),
            "sshfs accepted {bad:?}"
        );
        assert!(
            net_use_mount('Z', bad, 80, "tok").is_err(),
            "net accepted {bad:?}"
        );
        assert!(
            mount_webdav_macos(bad, 80, "name").is_err(),
            "mac accepted {bad:?}"
        );
    }
}

#[test]
fn hostile_names_users_and_tokens_are_rejected() {
    for bad in [
        "",
        "-flag",
        "has space",
        "tab\tx",
        "nl\nx",
        "a/b",
        "a\\b",
        "..",
        ".",
        "q\"uote",
        "x;y",
        "x&y",
        "x|y",
        "x%y",
        "x\0y",
    ] {
        assert!(
            mount_webdav_macos("h", 80, bad).is_err(),
            "mac name accepted {bad:?}"
        );
        assert!(umount_macos(bad).is_err(), "umount accepted {bad:?}");
        assert!(
            sshfs_mount(bad, "h", 22, Path::new("/mnt/x"), "p").is_err(),
            "sshfs user accepted {bad:?}"
        );
        assert!(
            net_use_mount('Z', "h", 80, bad).is_err(),
            "net token accepted {bad:?}"
        );
    }
    for bad in [
        "../etc", "a/../b", "a//b", "-x/y", "a b", "a?b=1", "a#b", "/abs",
    ] {
        assert!(
            gio_mount_webdav("h", 80, bad).is_err(),
            "gio path accepted {bad:?}"
        );
    }
}

#[test]
fn hostile_mountpoints_drives_and_passwords_are_rejected() {
    for bad in [
        "relative/dir",
        "-oevil",
        "",
        "/mnt/../escape",
        "/mnt/with\nnewline",
        "/mnt/nul\0x",
    ] {
        assert!(
            sshfs_mount("u", "h", 22, Path::new(bad), "p").is_err(),
            "sshfs mountpoint accepted {bad:?}"
        );
        assert!(
            fusermount_unmount(Path::new(bad)).is_err(),
            "fusermount accepted {bad:?}"
        );
    }
    for bad in ['1', '/', '-', ' ', ':', '\n'] {
        assert!(net_use_mount(bad, "h", 80, "tok").is_err());
        assert!(net_use_unmount(bad).is_err());
    }
    for bad in ["", "pw\nsecond-line", "pw\0"] {
        assert!(
            sshfs_mount("u", "h", 22, Path::new("/mnt/x"), bad).is_err(),
            "sshfs password accepted {bad:?}"
        );
    }
    assert!(net_use_mount('Z', "h", 80, "-leading").is_err());
    assert!(net_use_mount('Z', "h", 80, "/leading").is_err());
}

fn cmd(program: &str, args: &[&str]) -> MountCommand {
    MountCommand {
        program: program.to_string(),
        args: strings(args),
        stdin: None,
    }
}

#[cfg(unix)]
#[test]
fn run_returns_stdout_of_a_real_binary() {
    let out = run(&cmd("echo", &["konnext-mounted"])).unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "konnext-mounted"
    );
}

#[cfg(windows)]
#[test]
fn run_returns_stdout_of_a_real_binary() {
    let out = run(&cmd("cmd", &["/C", "echo", "konnext-mounted"])).unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "konnext-mounted"
    );
}

#[cfg(unix)]
#[test]
fn run_fails_on_nonzero_exit_and_includes_stderr() {
    let err = run(&cmd("sh", &["-c", "echo boom-detail >&2; exit 3"])).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("boom-detail"), "stderr missing: {text}");
    assert!(text.contains('3'), "exit status missing: {text}");
    let err = run(&cmd("false", &[])).unwrap_err();
    assert!(err.to_string().contains("false"));
}

#[cfg(windows)]
#[test]
fn run_fails_on_nonzero_exit_and_includes_stderr() {
    let err = run(&cmd("cmd", &["/C", "echo boom-detail 1>&2 & exit 3"])).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("boom-detail"), "stderr missing: {text}");
    assert!(text.contains('3'), "exit status missing: {text}");
}

#[test]
fn run_fails_when_binary_is_missing() {
    let err = run(&cmd("konnext-definitely-not-a-binary-9f3a", &[])).unwrap_err();
    assert!(
        err.to_string()
            .contains("konnext-definitely-not-a-binary-9f3a")
    );
}

#[cfg(unix)]
#[test]
fn run_feeds_stdin_to_the_child() {
    let piped = MountCommand {
        program: "cat".to_string(),
        args: Vec::new(),
        stdin: Some("line-from-stdin\n".to_string()),
    };
    let out = run(&piped).unwrap();
    assert_eq!(out.stdout, b"line-from-stdin\n");
}

#[cfg(all(target_os = "linux", feature = "tier-privileged"))]
mod kernel {
    use std::fs;
    use std::io::Write as _;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use konnext_platform::mount_fs::{MountGuard, mount};
    use konnext_platform::shared_root::SharedRoot;
    use tempfile::TempDir;

    const EROFS: i32 = 30;
    const ENOTEMPTY: i32 = 39;

    fn blocked(reason: &str) -> ! {
        panic!("BLOCKED/NOT EXECUTED: {reason}");
    }

    fn require_fuse() {
        if let Err(e) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/fuse")
        {
            blocked(&format!("/dev/fuse is missing or unopenable: {e}"));
        }
        let found = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("fusermount3").is_file()));
        if !found {
            blocked("fusermount3 is not in PATH");
        }
    }

    fn unique(prefix: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{prefix}-{}-{nanos}", std::process::id())
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    struct Fixture {
        guard: MountGuard,
        mountpoint: TempDir,
        backing: TempDir,
    }

    impl Fixture {
        fn new(read_only: bool) -> Self {
            require_fuse();
            let backing = TempDir::new().unwrap();
            fs::write(backing.path().join("a.txt"), b"alpha").unwrap();
            fs::create_dir(backing.path().join("sub")).unwrap();
            fs::write(backing.path().join("sub").join("b.txt"), b"beta").unwrap();
            let mountpoint = TempDir::new().unwrap();
            let root = SharedRoot::open(backing.path(), read_only).unwrap();
            let guard = mount(root, mountpoint.path()).unwrap();
            Self {
                guard,
                mountpoint,
                backing,
            }
        }

        fn m(&self, rel: &str) -> PathBuf {
            self.mountpoint.path().join(rel)
        }

        fn b(&self, rel: &str) -> PathBuf {
            self.backing.path().join(rel)
        }
    }

    /// Find (and purge, so the user's Trash stays clean) items named `name`.
    fn purge_from_trash(name: &str) -> usize {
        let items: Vec<_> = trash::os_limited::list()
            .unwrap()
            .into_iter()
            .filter(|i| i.name == name)
            .collect();
        let n = items.len();
        trash::os_limited::purge_all(items).unwrap();
        n
    }

    #[test]
    fn read_write_mkdir_rename_unlink_through_the_kernel() {
        let fx = Fixture::new(false);

        assert_eq!(names(fx.mountpoint.path()), ["a.txt", "sub"]);
        assert_eq!(fs::read(fx.m("a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(fx.m("sub/b.txt")).unwrap(), b"beta");
        assert_eq!(fs::metadata(fx.m("a.txt")).unwrap().len(), 5);

        // create + write lands in the backing dir
        let mut f = fs::File::create(fx.m("new.txt")).unwrap();
        f.write_all(b"hello fuse").unwrap();
        drop(f);
        assert_eq!(fs::read(fx.b("new.txt")).unwrap(), b"hello fuse");

        // truncate-on-open overwrite
        fs::write(fx.m("a.txt"), b"z").unwrap();
        assert_eq!(fs::read(fx.b("a.txt")).unwrap(), b"z");

        // mkdir + rename
        fs::create_dir(fx.m("d")).unwrap();
        assert!(fx.b("d").is_dir());
        fs::rename(fx.m("new.txt"), fx.m("d/new2.txt")).unwrap();
        assert_eq!(fs::read(fx.b("d/new2.txt")).unwrap(), b"hello fuse");
        assert!(!fx.b("new.txt").exists());
        assert!(!fx.m("new.txt").exists());
        assert_eq!(fs::read(fx.m("d/new2.txt")).unwrap(), b"hello fuse");

        // rename over an existing file trashes the loser instead of destroying it
        let loser = unique("loser");
        fs::write(fx.m(&loser), b"old").unwrap();
        fs::write(fx.m("winner"), b"new").unwrap();
        fs::rename(fx.m("winner"), fx.m(&loser)).unwrap();
        assert_eq!(fs::read(fx.b(&loser)).unwrap(), b"new");
        assert_eq!(purge_from_trash(&loser), 1, "overwritten file not in Trash");

        // unlink => gone from mount and backing dir, present in the OS Trash
        let victim = unique("victim");
        fs::write(fx.m(&victim), b"bye").unwrap();
        assert!(fx.b(&victim).exists());
        fs::remove_file(fx.m(&victim)).unwrap();
        assert!(!fx.m(&victim).exists());
        assert!(!fx.b(&victim).exists());
        assert_eq!(purge_from_trash(&victim), 1, "unlinked file not in Trash");

        // rmdir: refuses non-empty, trashes empty
        let err = fs::remove_dir(fx.m("sub")).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(ENOTEMPTY));
        assert!(fx.b("sub/b.txt").exists());
        let empty = unique("emptydir");
        fs::create_dir(fx.m(&empty)).unwrap();
        fs::remove_dir(fx.m(&empty)).unwrap();
        assert!(!fx.m(&empty).exists());
        assert!(!fx.b(&empty).exists());
        assert_eq!(purge_from_trash(&empty), 1, "removed dir not in Trash");

        fx.guard.unmount().unwrap();
        assert!(names(fx.mountpoint.path()).is_empty(), "still mounted");
    }

    #[test]
    fn symlinks_cannot_escape_the_sandbox() {
        let fx = Fixture::new(false);
        let outside = TempDir::new().unwrap();
        fs::write(outside.path().join("secret.txt"), b"top secret").unwrap();
        symlink(outside.path(), fx.b("escape")).unwrap();
        symlink(outside.path().join("secret.txt"), fx.b("leak.txt")).unwrap();

        assert_eq!(names(fx.mountpoint.path()), ["a.txt", "sub"]);
        assert!(fs::read(fx.m("leak.txt")).is_err());
        assert!(fs::read_dir(fx.m("escape")).is_err());
        assert!(fs::write(fx.m("escape/planted.txt"), b"x").is_err());
        assert!(!outside.path().join("planted.txt").exists());
        assert!(outside.path().join("secret.txt").exists());
        fx.guard.unmount().unwrap();
    }

    #[test]
    fn read_only_mount_returns_erofs_on_every_mutation() {
        let fx = Fixture::new(true);
        assert_eq!(fs::read(fx.m("a.txt")).unwrap(), b"alpha");

        let e = fs::write(fx.m("x.txt"), b"nope").unwrap_err();
        assert_eq!(e.raw_os_error(), Some(EROFS));
        let e = fs::write(fx.m("a.txt"), b"nope").unwrap_err();
        assert_eq!(e.raw_os_error(), Some(EROFS));
        let e = fs::create_dir(fx.m("nd")).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(EROFS));
        let e = fs::remove_file(fx.m("a.txt")).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(EROFS));
        let e = fs::rename(fx.m("a.txt"), fx.m("c.txt")).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(EROFS));

        assert_eq!(fs::read(fx.b("a.txt")).unwrap(), b"alpha");
        assert!(!fx.b("x.txt").exists());
        fx.guard.unmount().unwrap();
    }

    #[test]
    fn dropping_the_guard_unmounts() {
        let fx = Fixture::new(false);
        let Fixture {
            backing: _backing,
            mountpoint,
            guard,
        } = fx;
        assert_eq!(names(mountpoint.path()), ["a.txt", "sub"]);
        drop(guard);
        assert!(names(mountpoint.path()).is_empty(), "still mounted");
    }
}
