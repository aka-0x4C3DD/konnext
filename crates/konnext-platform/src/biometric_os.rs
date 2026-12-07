//! Per-OS biometric hardware and authorization service availability probes
//! (`fprintd` + `polkit` D-Bus services on Linux, `WinBio` / `Windows Hello` on Windows,
//! and `LocalAuthentication` `LAContext` on `macOS`), safe for headless CI runners.

use konnext_proto::phase4::BiometricModality;

/// Snapshot of local host biometric / OS authorization readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct BiometricOsProbe {
    pub os_name: &'static str,
    pub backend: &'static str,
    pub available: bool,
    pub fprintd_available: bool,
    pub polkit_available: bool,
    pub windows_hello_available: bool,
    pub macos_local_auth_available: bool,
    pub modalities: Vec<BiometricModality>,
    pub detail: String,
}

/// Probe OS biometric hardware and authorization services without panicking in headless CI.
pub async fn probe_biometric_availability() -> BiometricOsProbe {
    #[cfg(target_os = "linux")]
    {
        probe_linux_biometrics().await
    }
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(probe_windows_hello)
            .await
            .unwrap_or_else(|e| BiometricOsProbe {
                os_name: "windows",
                backend: "windows-winbio-ngc",
                available: false,
                fprintd_available: false,
                polkit_available: false,
                windows_hello_available: false,
                macos_local_auth_available: false,
                modalities: Vec::new(),
                detail: format!("Windows Hello probe task failed: {e}"),
            })
    }
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(probe_macos_local_auth)
            .await
            .unwrap_or_else(|e| BiometricOsProbe {
                os_name: "macos",
                backend: "macos-local-authentication",
                available: false,
                fprintd_available: false,
                polkit_available: false,
                windows_hello_available: false,
                macos_local_auth_available: false,
                modalities: Vec::new(),
                detail: format!("macOS LocalAuthentication probe task failed: {e}"),
            })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        BiometricOsProbe {
            os_name: std::env::consts::OS,
            backend: "mobile-bridge",
            available: false,
            fprintd_available: false,
            polkit_available: false,
            windows_hello_available: false,
            macos_local_auth_available: false,
            modalities: Vec::new(),
            detail: "Biometrics handled by Android BiometricPrompt / iOS LAContext bridge."
                .to_string(),
        }
    }
}

#[cfg(target_os = "linux")]
async fn probe_linux_biometrics() -> BiometricOsProbe {
    use std::time::Duration;

    use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
    use zbus::{OwnedObjectPath, Proxy};

    let mut out = BiometricOsProbe {
        os_name: "linux",
        backend: "linux-fprintd-polkit",
        available: false,
        fprintd_available: false,
        polkit_available: false,
        windows_hello_available: false,
        macos_local_auth_available: false,
        modalities: Vec::new(),
        detail: String::new(),
    };

    let conn = match tokio::time::timeout(Duration::from_secs(2), zbus::Connection::system()).await
    {
        Ok(Ok(c)) => c,
        Ok(Err(err)) => {
            out.detail = format!("system D-Bus unavailable: {err}");
            return out;
        }
        Err(_) => {
            out.detail = "system D-Bus probe timed out".to_string();
            return out;
        }
    };

    let Ok(bus) = zbus::fdo::DBusProxy::new(&conn).await else {
        out.detail = "org.freedesktop.DBus proxy unavailable".to_string();
        return out;
    };

    let activatable: Vec<String> = bus
        .list_activatable_names()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|n| n.to_string())
        .collect();

    let polkit_name = zbus::names::BusName::try_from("org.freedesktop.PolicyKit1").ok();
    let polkit_owned = match polkit_name {
        Some(n) => bus.name_has_owner(n).await.unwrap_or(false),
        None => false,
    };
    out.polkit_available = polkit_owned
        || activatable
            .iter()
            .any(|n| n == "org.freedesktop.PolicyKit1");

    let fprint_name = zbus::names::BusName::try_from("net.reactivated.Fprint").ok();
    let fprint_owned = match fprint_name {
        Some(n) => bus.name_has_owner(n).await.unwrap_or(false),
        None => false,
    };
    let fprint_registered =
        fprint_owned || activatable.iter().any(|n| n == "net.reactivated.Fprint");

    let mut device_count = 0usize;
    if fprint_registered
        && let Ok(mgr) = ProxyBuilder::<Proxy<'_>>::new(&conn)
            .cache_properties(CacheProperties::No)
            .destination("net.reactivated.Fprint")
            .path("/net/reactivated/Fprint/Manager")
            .interface("net.reactivated.Fprint.Manager")
            .build()
            .await
        && let Ok(Ok(devices)) = tokio::time::timeout(
            Duration::from_secs(2),
            mgr.call::<_, _, Vec<OwnedObjectPath>>("GetDevices", &()),
        )
        .await
    {
        device_count = devices.len();
    }

    out.fprintd_available = fprint_registered && device_count > 0;
    if out.fprintd_available {
        out.available = true;
        out.modalities.push(BiometricModality::Fingerprint);
    }

    out.detail = format!(
        "fprintd registered={fprint_registered}, devices={device_count}, polkit={}",
        out.polkit_available
    );
    out
}

#[cfg(target_os = "windows")]
fn probe_windows_hello() -> BiometricOsProbe {
    use core::ffi::c_void;
    use std::ptr::null_mut;

    use windows::Win32::Foundation::{ERROR_SUCCESS, FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW,
    };
    use windows::core::{s, w};

    type FnWinBioEnum = unsafe extern "system" fn(u32, *mut *mut c_void, *mut usize) -> i32;
    type FnWinBioFree = unsafe extern "system" fn(*mut c_void) -> i32;

    const WINBIO_TYPE_FACIAL_FEATURES: u32 = 0x0000_0002;
    const WINBIO_TYPE_FINGERPRINT: u32 = 0x0000_0008;

    struct ModuleGuard(HMODULE);
    impl Drop for ModuleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was opened via `LoadLibraryW`.
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
    }

    let mut modalities = Vec::new();
    let mut detail_parts = Vec::new();

    // Check NGC (Windows Hello) Credential Provider registration.
    let mut hkey = HKEY::default();
    let ngc_key = w!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Authentication\Credential Providers\{D6886603-9D2F-4EB2-B667-1971041FA96B}"
    );
    // SAFETY: valid HKLM handle, static wide key name, and writable `HKEY` out-pointer.
    let ngc_present =
        unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, ngc_key, None, KEY_READ, &raw mut hkey) }
            == ERROR_SUCCESS;
    if ngc_present {
        // SAFETY: `hkey` was opened by `RegOpenKeyExW`.
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        detail_parts.push("NGC credential provider present".to_string());
    }

    // Probe WinBio biometric units (`winbio.dll`) without failing on headless Server images.
    // SAFETY: `"winbio.dll"` is a static NUL-terminated UTF-16 system DLL name.
    if let Ok(module) = unsafe { LoadLibraryW(w!("winbio.dll")) } {
        let _guard = ModuleGuard(module);
        // SAFETY: `module` is valid and symbol names are static C strings.
        let enum_sym = unsafe { GetProcAddress(module, s!("WinBioEnumBiometricUnits")) };
        // SAFETY: `module` is valid and symbol name is static C string.
        let free_sym = unsafe { GetProcAddress(module, s!("WinBioFree")) };
        if let (Some(e_fn), Some(f_fn)) = (enum_sym, free_sym) {
            // SAFETY: signatures match Microsoft `WinBioEnumBiometricUnits` and `WinBioFree`.
            let winbio_enum: FnWinBioEnum = unsafe { std::mem::transmute::<_, FnWinBioEnum>(e_fn) };
            // SAFETY: signature matches Microsoft `WinBioFree`.
            let winbio_free: FnWinBioFree = unsafe { std::mem::transmute::<_, FnWinBioFree>(f_fn) };

            for (factor, modality, label) in [
                (
                    WINBIO_TYPE_FINGERPRINT,
                    BiometricModality::WindowsHello,
                    "fingerprint",
                ),
                (
                    WINBIO_TYPE_FACIAL_FEATURES,
                    BiometricModality::FaceId,
                    "face",
                ),
            ] {
                let mut ptr: *mut c_void = null_mut();
                let mut count: usize = 0;
                // SAFETY: valid out pointers for schema array and unit count.
                let hr = unsafe { winbio_enum(factor, &raw mut ptr, &raw mut count) };
                if !ptr.is_null() {
                    // SAFETY: `ptr` was allocated by `WinBioEnumBiometricUnits`.
                    unsafe {
                        let _ = winbio_free(ptr);
                    }
                }
                if hr >= 0 && count > 0 {
                    modalities.push(modality);
                    detail_parts.push(format!("WinBio {label} units={count}"));
                }
            }
        }
    } else {
        detail_parts.push("winbio.dll unavailable".to_string());
    }

    let available = !modalities.is_empty();
    let detail = if detail_parts.is_empty() {
        "No Windows Hello biometric units detected".to_string()
    } else {
        detail_parts.join("; ")
    };

    BiometricOsProbe {
        os_name: "windows",
        backend: "windows-winbio-ngc",
        available,
        fprintd_available: false,
        polkit_available: false,
        windows_hello_available: available,
        macos_local_auth_available: false,
        modalities,
        detail,
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_local_auth() -> BiometricOsProbe {
    use core::ptr::null_mut;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{msg_send, sel};

    let path = c"/System/Library/Frameworks/LocalAuthentication.framework/LocalAuthentication";
    // SAFETY: `path` is a static C string to Apple's LocalAuthentication framework.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
    if handle.is_null() {
        return BiometricOsProbe {
            os_name: "macos",
            backend: "macos-local-authentication",
            available: false,
            fprintd_available: false,
            polkit_available: false,
            windows_hello_available: false,
            macos_local_auth_available: false,
            modalities: Vec::new(),
            detail: "LocalAuthentication.framework unavailable".to_string(),
        };
    }

    let mut bio_ok = false;
    let mut auth_ok = false;
    if let Some(cls) = AnyClass::get(c"LAContext") {
        // SAFETY: `LAContext` responds to `+new` returning an owned Objective-C instance.
        let ctx: Option<Retained<AnyObject>> = unsafe { msg_send![cls, new] };
        if let Some(ctx) = ctx {
            let mut err_ptr: *mut AnyObject = null_mut();
            // LAPolicyDeviceOwnerAuthenticationWithBiometrics = 1
            // SAFETY: `canEvaluatePolicy:error:` takes `NSInteger` and `NSError**`.
            let can_bio: Bool =
                unsafe { msg_send![&*ctx, canEvaluatePolicy: 1isize, error: &raw mut err_ptr] };
            bio_ok = can_bio.as_bool();

            let mut err_ptr2: *mut AnyObject = null_mut();
            // LAPolicyDeviceOwnerAuthentication = 2
            // SAFETY: `canEvaluatePolicy:error:` takes `NSInteger` and `NSError**`.
            let can_auth: Bool =
                unsafe { msg_send![&*ctx, canEvaluatePolicy: 2isize, error: &raw mut err_ptr2] };
            auth_ok = can_auth.as_bool();
        }
    }

    // SAFETY: balances `dlopen`.
    unsafe {
        libc::dlclose(handle);
    }

    let mut modalities = Vec::new();
    if bio_ok {
        modalities.push(BiometricModality::TouchId);
    } else if auth_ok {
        modalities.push(BiometricModality::DeviceCredential);
    }

    BiometricOsProbe {
        os_name: "macos",
        backend: "macos-local-authentication",
        available: bio_ok,
        fprintd_available: false,
        polkit_available: false,
        windows_hello_available: false,
        macos_local_auth_available: bio_ok || auth_ok,
        modalities,
        detail: format!("LAContext biometrics={bio_ok}, ownerAuth={auth_ok}"),
    }
}

/// Probe host `Winlogon` / `UAC` `SendSAS` readiness on Windows (`(false, reason)` on other OSes).
#[must_use]
pub fn probe_winlogon_uac_readiness() -> (bool, String) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::{ERROR_SUCCESS, FreeLibrary};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        use windows::Win32::System::Registry::{
            HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW,
        };
        use windows::core::{s, w};

        // SAFETY: `"sas.dll"` is a static wide system DLL name.
        let sas_ok = unsafe { LoadLibraryW(w!("sas.dll")) }.is_ok_and(|h| {
            // SAFETY: `h` is a valid `HMODULE` returned by `LoadLibraryW`.
            let has_send_sas = unsafe { GetProcAddress(h, s!("SendSAS")) }.is_some();
            // SAFETY: `h` was opened by `LoadLibraryW`.
            unsafe {
                let _ = FreeLibrary(h);
            }
            has_send_sas
        });

        let mut hkey = HKEY::default();
        let winlogon_key = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon");
        // SAFETY: valid HKLM handle, static wide subkey, and writable `HKEY` out-pointer.
        let winlogon_ok = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                winlogon_key,
                None,
                KEY_READ,
                &raw mut hkey,
            )
        } == ERROR_SUCCESS;
        if winlogon_ok {
            // SAFETY: `hkey` was opened by `RegOpenKeyExW`.
            unsafe {
                let _ = RegCloseKey(hkey);
            }
        }
        (
            sas_ok && winlogon_ok,
            format!("sas_dll={sas_ok}, winlogon_reg={winlogon_ok}"),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        (false, "Winlogon/UAC is Windows-only".to_string())
    }
}
