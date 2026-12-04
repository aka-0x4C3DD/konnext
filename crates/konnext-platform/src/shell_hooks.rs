//! Strict-argv `"Send with Konnext"` file-manager and OS context-menu hooks.
//!
//! Generates, validates, installs, and removes user-space hooks for KDE Dolphin
//! (KIO `ServiceMenu` `.desktop`), GNOME Nautilus (`0700` POSIX script), macOS
//! Finder Quick Action (`.workflow` bundle with `inputMethod = 1` / `"$@"`),
//! and Windows Explorer (`HKCU\Software\Classes\*\shell\KonnextSend\command`).
//! Zero shell string interpolation is ever used when building commandlines.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::PlatformError;

const KDE_MENU_FILENAME: &str = "org.konnext.SendWithKonnext.desktop";
const NAUTILUS_SCRIPT_NAME: &str = "Send with Konnext";
const MACOS_WORKFLOW_DIRNAME: &str = "Send with Konnext.workflow";

/// User-space destinations for cross-platform `"Send with Konnext"` hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellHookPaths {
    pub kde_service_menu_file: PathBuf,
    pub nautilus_script_file: PathBuf,
    pub macos_workflow_dir: PathBuf,
}

impl ShellHookPaths {
    /// Builds deterministic hook paths rooted under `root` (used by tests and custom prefixes).
    #[must_use]
    pub fn in_root(root: &Path) -> Self {
        Self {
            kde_service_menu_file: root.join("kio/servicemenus").join(KDE_MENU_FILENAME),
            nautilus_script_file: root.join("nautilus/scripts").join(NAUTILUS_SCRIPT_NAME),
            macos_workflow_dir: root.join("Services").join(MACOS_WORKFLOW_DIRNAME),
        }
    }

    /// Resolves standard per-user hook paths without elevating privileges.
    pub fn for_current_user() -> Result<Self, PlatformError> {
        let home = user_home_dir()?;
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| home.join(".local/share"), PathBuf::from);

        Ok(Self {
            kde_service_menu_file: data_home.join("kio/servicemenus").join(KDE_MENU_FILENAME),
            nautilus_script_file: data_home
                .join("nautilus/scripts")
                .join(NAUTILUS_SCRIPT_NAME),
            macos_workflow_dir: home.join("Library/Services").join(MACOS_WORKFLOW_DIRNAME),
        })
    }
}

fn user_home_dir() -> Result<PathBuf, PlatformError> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            PlatformError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "HOME/USERPROFILE environment variable is not set",
            ))
        })
}

fn invalid_input(msg: impl Into<String>) -> PlatformError {
    PlatformError::Io(io::Error::new(io::ErrorKind::InvalidInput, msg.into()))
}

fn check_no_control_or_nul(bytes: &[u8], label: &str) -> Result<(), PlatformError> {
    if bytes.iter().any(|&b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(invalid_input(format!(
            "{label} contains forbidden NUL or newline control bytes"
        )));
    }
    Ok(())
}

const FORBIDDEN_EXE_CHARS: &[char] = &[
    '\0', '\n', '\r', ';', '&', '|', '$', '`', '\'', '"', '<', '>', '%',
];

/// Validates and canonicalizes an executable binary path used in shell hook definitions.
pub fn validate_executable_path(exe: &Path) -> Result<PathBuf, PlatformError> {
    check_no_control_or_nul(exe.as_os_str().as_encoded_bytes(), "executable path")?;
    let canon = fs::canonicalize(exe)?;
    if !canon.is_file() {
        return Err(invalid_input(format!(
            "executable path {} is not a regular file",
            canon.display()
        )));
    }
    let text = canon
        .to_str()
        .ok_or_else(|| invalid_input("executable path must be valid UTF-8"))?;

    // Reject shell metacharacters, quotes, and desktop field-code sigils in the binary path.
    if text.chars().any(|c| FORBIDDEN_EXE_CHARS.contains(&c)) {
        return Err(invalid_input(format!(
            "executable path `{text}` contains unsafe shell/hook metacharacters"
        )));
    }
    Ok(canon)
}

/// Validates and canonicalizes file or directory paths selected for sending.
///
/// Target filenames are allowed to contain arbitrary spaces or punctuation (e.g. `;` or `$`)
/// because Konnext passes them strictly as `argv` items, never via shell evaluation.
pub fn validate_send_paths(paths: &[PathBuf]) -> Result<Vec<PathBuf>, PlatformError> {
    if paths.is_empty() {
        return Err(invalid_input("at least one path is required for --send"));
    }
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        check_no_control_or_nul(p.as_os_str().as_encoded_bytes(), "send target path")?;
        let canon = fs::canonicalize(p)?;
        out.push(canon);
    }
    Ok(out)
}

/// Builds a shell-free `OsString` argument vector for `konnext --send`.
pub fn build_send_argv(
    exe: &Path,
    peer_fingerprint: Option<&str>,
    paths: &[PathBuf],
) -> Result<Vec<OsString>, PlatformError> {
    let canon_exe = validate_executable_path(exe)?;
    let canon_paths = validate_send_paths(paths)?;

    let mut argv = Vec::with_capacity(canon_paths.len() + 5);
    argv.push(canon_exe.into_os_string());
    argv.push(OsString::from("--send"));
    if let Some(fp) = peer_fingerprint {
        if fp.is_empty()
            || fp.len() > 128
            || !fp
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':')
        {
            return Err(invalid_input("invalid peer fingerprint for --peer"));
        }
        argv.push(OsString::from("--peer"));
        argv.push(OsString::from(fp));
    }
    argv.push(OsString::from("--"));
    argv.extend(canon_paths.into_iter().map(PathBuf::into_os_string));
    Ok(argv)
}

fn desktop_quote_arg(arg: &str) -> String {
    if arg.contains(' ') {
        let escaped = arg.replace('\\', "\\\\");
        format!("\"{escaped}\"")
    } else {
        arg.to_owned()
    }
}

fn xml_text_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// Renders the KDE Dolphin KIO `ServiceMenu` `.desktop` entry.
pub fn render_kde_service_menu(exe: &Path) -> Result<String, PlatformError> {
    let canon = validate_executable_path(exe)?;
    let exe_str = canon
        .to_str()
        .ok_or_else(|| invalid_input("executable path must be valid UTF-8"))?;
    let exec_arg = desktop_quote_arg(exe_str);
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Service\n\
         MimeType=application/octet-stream;inode/directory;\n\
         Actions=sendWithKonnext;\n\
         X-KDE-Priority=TopLevel\n\
         \n\
         [Desktop Action sendWithKonnext]\n\
         Name=Send with Konnext\n\
         Icon=org.konnext.Konnext\n\
         Exec={exec_arg} --send -- %F\n"
    ))
}

/// Renders the GNOME Nautilus script passing selected paths via strictly quoted `"$@"`.
pub fn render_nautilus_script(exe: &Path) -> Result<String, PlatformError> {
    let canon = validate_executable_path(exe)?;
    let exe_str = canon
        .to_str()
        .ok_or_else(|| invalid_input("executable path must be valid UTF-8"))?;
    Ok(format!(
        "#!/bin/sh\nset -eu\nexec '{exe_str}' --send -- \"$@\"\n"
    ))
}

/// Renders `(Info.plist, document.wflow)` for a macOS Finder Quick Action `.workflow`.
pub fn render_macos_workflow_plists(exe: &Path) -> Result<(String, String), PlatformError> {
    let canon = validate_executable_path(exe)?;
    let exe_str = canon
        .to_str()
        .ok_or_else(|| invalid_input("executable path must be valid UTF-8"))?;
    let escaped_cmd = xml_text_escape(&format!("'{exe_str}' --send -- \"$@\""));

    let info_plist = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>CFBundleIdentifier</key>\n\
         \t<string>org.konnext.Konnext.SendWithKonnext</string>\n\
         \t<key>CFBundleName</key>\n\
         \t<string>Send with Konnext</string>\n\
         \t<key>NSServices</key>\n\
         \t<array>\n\
         \t\t<dict>\n\
         \t\t\t<key>NSMenuItem</key>\n\
         \t\t\t<dict>\n\
         \t\t\t\t<key>default</key>\n\
         \t\t\t\t<string>Send with Konnext</string>\n\
         \t\t\t</dict>\n\
         \t\t\t<key>NSMessage</key>\n\
         \t\t\t<string>runWorkflowAsService</string>\n\
         \t\t\t<key>NSSendFileTypes</key>\n\
         \t\t\t<array>\n\
         \t\t\t\t<string>public.item</string>\n\
         \t\t\t</array>\n\
         \t\t</dict>\n\
         \t</array>\n\
         </dict>\n\
         </plist>\n",
    );

    let document_wflow = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>AMApplicationBuild</key>\n\
         \t<string>523</string>\n\
         \t<key>AMApplicationVersion</key>\n\
         \t<string>2.10</string>\n\
         \t<key>actions</key>\n\
         \t<array>\n\
         \t\t<dict>\n\
         \t\t\t<key>action</key>\n\
         \t\t\t<dict>\n\
         \t\t\t\t<key>BundleIdentifier</key>\n\
         \t\t\t\t<string>com.apple.RunShellScript</string>\n\
         \t\t\t\t<key>ActionParameters</key>\n\
         \t\t\t\t<dict>\n\
         \t\t\t\t\t<key>COMMAND_STRING</key>\n\
         \t\t\t\t\t<string>{escaped_cmd}</string>\n\
         \t\t\t\t\t<key>CheckedForUserDefaultShell</key>\n\
         \t\t\t\t\t<true/>\n\
         \t\t\t\t\t<key>inputMethod</key>\n\
         \t\t\t\t\t<integer>1</integer>\n\
         \t\t\t\t\t<key>shell</key>\n\
         \t\t\t\t\t<string>/bin/sh</string>\n\
         \t\t\t\t</dict>\n\
         \t\t\t</dict>\n\
         \t\t</dict>\n\
         \t</array>\n\
         \t<key>workflowMetaData</key>\n\
         \t<dict>\n\
         \t\t<key>workflowTypeIdentifier</key>\n\
         \t\t<string>com.apple.Automator.servicesMenu</string>\n\
         \t</dict>\n\
         </dict>\n\
         </plist>\n"
    );

    Ok((info_plist, document_wflow))
}

/// Renders the Windows Explorer `HKCU\...\KonnextSend\command` registry value.
pub fn render_windows_registry_command(exe: &Path) -> Result<String, PlatformError> {
    let canon = validate_executable_path(exe)?;
    let exe_str = canon
        .to_str()
        .ok_or_else(|| invalid_input("executable path must be valid UTF-8"))?;
    Ok(format!("\"{exe_str}\" --send -- \"%1\""))
}

fn write_parent_dir(path: &Path) -> Result<(), PlatformError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Installs file-based user hooks (KDE, Nautilus `0700`, macOS Quick Action) under `paths`.
pub fn install_user_hooks_at(exe: &Path, paths: &ShellHookPaths) -> Result<(), PlatformError> {
    let kde = render_kde_service_menu(exe)?;
    let nautilus = render_nautilus_script(exe)?;
    let (info_plist, wflow) = render_macos_workflow_plists(exe)?;

    write_parent_dir(&paths.kde_service_menu_file)?;
    fs::write(&paths.kde_service_menu_file, kde)?;

    write_parent_dir(&paths.nautilus_script_file)?;
    fs::write(&paths.nautilus_script_file, nautilus)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(
            &paths.nautilus_script_file,
            fs::Permissions::from_mode(0o700),
        )?;
    }

    let contents = paths.macos_workflow_dir.join("Contents");
    fs::create_dir_all(&contents)?;
    fs::write(contents.join("Info.plist"), info_plist)?;
    fs::write(contents.join("document.wflow"), wflow)?;
    Ok(())
}

fn remove_file_if_exists(path: &Path) -> Result<(), PlatformError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PlatformError::Io(err)),
    }
}

/// Removes file-based user hooks created by [`install_user_hooks_at`].
pub fn remove_user_hooks_at(paths: &ShellHookPaths) -> Result<(), PlatformError> {
    remove_file_if_exists(&paths.kde_service_menu_file)?;
    remove_file_if_exists(&paths.nautilus_script_file)?;
    match fs::remove_dir_all(&paths.macos_workflow_dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PlatformError::Io(err)),
    }
}

/// Installs the `"Send with Konnext"` context-menu hook for the current host OS.
pub fn install_current_os_hook(exe: &Path) -> Result<(), PlatformError> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let paths = ShellHookPaths::for_current_user()?;
        let kde = render_kde_service_menu(exe)?;
        let nautilus = render_nautilus_script(exe)?;
        write_parent_dir(&paths.kde_service_menu_file)?;
        fs::write(&paths.kde_service_menu_file, kde)?;
        write_parent_dir(&paths.nautilus_script_file)?;
        fs::write(&paths.nautilus_script_file, nautilus)?;
        fs::set_permissions(
            &paths.nautilus_script_file,
            fs::Permissions::from_mode(0o700),
        )?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let paths = ShellHookPaths::for_current_user()?;
        let (info_plist, wflow) = render_macos_workflow_plists(exe)?;
        let contents = paths.macos_workflow_dir.join("Contents");
        fs::create_dir_all(&contents)?;
        fs::write(contents.join("Info.plist"), info_plist)?;
        fs::write(contents.join("document.wflow"), wflow)?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let cmd = render_windows_registry_command(exe)?;
        windows_reg::install(&cmd)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = exe;
        Err(invalid_input("shell hooks unsupported on this OS"))
    }
}

/// Returns `true` when user-space file hooks are installed at `paths`.
#[must_use]
pub fn are_user_hooks_installed_at(paths: &ShellHookPaths) -> bool {
    #[cfg(target_os = "macos")]
    {
        paths
            .macos_workflow_dir
            .join("Contents/document.wflow")
            .is_file()
    }
    #[cfg(not(target_os = "macos"))]
    {
        paths.kde_service_menu_file.is_file() || paths.nautilus_script_file.is_file()
    }
}

/// Returns `true` when the `"Send with Konnext"` context-menu hook is registered for this user.
#[must_use]
pub fn is_current_os_hook_installed() -> bool {
    #[cfg(target_os = "linux")]
    {
        ShellHookPaths::for_current_user()
            .is_ok_and(|p| p.kde_service_menu_file.is_file() && p.nautilus_script_file.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        ShellHookPaths::for_current_user().is_ok_and(|p| {
            p.macos_workflow_dir
                .join("Contents/document.wflow")
                .is_file()
        })
    }
    #[cfg(target_os = "windows")]
    {
        windows_reg::is_installed()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Removes the `"Send with Konnext"` context-menu hook for the current host OS.
pub fn remove_current_os_hook() -> Result<(), PlatformError> {
    #[cfg(target_os = "linux")]
    {
        let paths = ShellHookPaths::for_current_user()?;
        remove_file_if_exists(&paths.kde_service_menu_file)?;
        remove_file_if_exists(&paths.nautilus_script_file)?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let paths = ShellHookPaths::for_current_user()?;
        match fs::remove_dir_all(&paths.macos_workflow_dir) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(PlatformError::Io(err)),
        }
    }
    #[cfg(target_os = "windows")]
    {
        windows_reg::remove()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod windows_reg {
    use std::io;

    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::{HSTRING, PCWSTR};

    use crate::error::PlatformError;

    const FILE_VERB_KEY: &str = r"Software\Classes\*\shell\KonnextSend";
    const FILE_CMD_KEY: &str = r"Software\Classes\*\shell\KonnextSend\command";
    const DIR_VERB_KEY: &str = r"Software\Classes\Directory\shell\KonnextSend";
    const DIR_CMD_KEY: &str = r"Software\Classes\Directory\shell\KonnextSend\command";

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was opened via `RegCreateKeyExW` and is closed once.
                let _ = unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn win32_err(op: &str, code: WIN32_ERROR) -> PlatformError {
        PlatformError::Io(io::Error::other(format!(
            "{op} failed: win32 error {}",
            code.0
        )))
    }

    fn set_default_sz(subkey: &str, value: &str) -> Result<(), PlatformError> {
        let subkey_w = HSTRING::from(subkey);
        let mut hkey = HKEY::default();
        // SAFETY: Valid `HKEY_CURRENT_USER` handle, NUL-terminated subkey, and out pointer.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &subkey_w,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &raw mut hkey,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(win32_err("RegCreateKeyExW", status));
        }
        let _guard = RegKeyGuard(hkey);

        let mut wide: Vec<u16> = value.encode_utf16().collect();
        wide.push(0);
        let bytes: Vec<u8> = wide.into_iter().flat_map(u16::to_le_bytes).collect();
        // SAFETY: `hkey` is open for write and `bytes` is UTF-16LE with NUL terminator.
        let write_status =
            unsafe { RegSetValueExW(hkey, PCWSTR::null(), None, REG_SZ, Some(&bytes)) };
        if write_status != ERROR_SUCCESS {
            return Err(win32_err("RegSetValueExW", write_status));
        }
        Ok(())
    }

    pub fn install(command_line: &str) -> Result<(), PlatformError> {
        set_default_sz(FILE_VERB_KEY, "Send with Konnext")?;
        set_default_sz(FILE_CMD_KEY, command_line)?;
        set_default_sz(DIR_VERB_KEY, "Send with Konnext")?;
        set_default_sz(DIR_CMD_KEY, command_line)?;
        Ok(())
    }

    pub fn remove() -> Result<(), PlatformError> {
        for key in [FILE_VERB_KEY, DIR_VERB_KEY] {
            let subkey_w = HSTRING::from(key);
            // SAFETY: Valid root `HKEY_CURRENT_USER` and NUL-terminated subkey string.
            let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &subkey_w) };
            if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
                return Err(win32_err("RegDeleteTreeW", status));
            }
        }
        Ok(())
    }

    pub fn is_installed() -> bool {
        let subkey_w = HSTRING::from(FILE_CMD_KEY);
        let mut hkey = HKEY::default();
        // SAFETY: Valid root `HKEY_CURRENT_USER`, NUL-terminated subkey string, and out handle.
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey_w, None, KEY_READ, &raw mut hkey) };
        if status == ERROR_SUCCESS {
            let _guard = RegKeyGuard(hkey);
            true
        } else {
            false
        }
    }
}
