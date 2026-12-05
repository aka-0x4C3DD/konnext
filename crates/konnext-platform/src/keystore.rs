use std::fs;
use std::path::Path;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use konnext_proto::APP_ID;
use konnext_proto::identity::DeviceIdentity;
use zeroize::Zeroizing;

use crate::error::PlatformError;

const BUNDLE_SPLIT: &str = "\n---KONNEXT-KEY-SPLIT---\n";

pub struct IdentityKeystore;

#[cfg(target_os = "linux")]
pub(crate) fn is_os_keyring_available() -> bool {
    std::thread::spawn(|| {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return false;
        };
        rt.block_on(async {
            let Ok(conn) = zbus::Connection::session().await else {
                return false;
            };
            let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await else {
                return false;
            };
            let Ok(name) = zbus::names::BusName::try_from("org.freedesktop.secrets") else {
                return false;
            };
            proxy.name_has_owner(name).await.unwrap_or(false)
        })
    })
    .join()
    .unwrap_or(false)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) const fn is_os_keyring_available() -> bool {
    true
}

impl IdentityKeystore {
    pub fn load_or_create(
        profile: &str,
        common_name: &str,
        fallback_dir: &Path,
    ) -> Result<DeviceIdentity, PlatformError> {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        if is_os_keyring_available()
            && let Ok(entry) = keyring::Entry::new(APP_ID, profile)
        {
            match entry.get_password() {
                Ok(raw) => match decode_bundle(&raw) {
                    Ok(id) => return Ok(id),
                    Err(err) => {
                        tracing::warn!("invalid keyring identity bundle, regenerating: {err}");
                    }
                },
                Err(keyring::Error::NoEntry) => {
                    let id = DeviceIdentity::generate(common_name)?;
                    let encoded = encode_bundle(&id);
                    if entry.set_password(&encoded).is_ok() {
                        return Ok(id);
                    }
                    tracing::debug!("keyring unavailable on write, falling back to 0600 file");
                }
                Err(err) => {
                    tracing::debug!("keyring unavailable ({err}), falling back to 0600 file");
                }
            }
        }

        Self::load_or_create_file_only(profile, common_name, fallback_dir)
    }

    pub fn load_or_create_file_only(
        profile: &str,
        common_name: &str,
        dir: &Path,
    ) -> Result<DeviceIdentity, PlatformError> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{profile}.identity.pem"));
        if path.exists() {
            verify_secure_permissions(&path)?;
            let raw = Zeroizing::new(fs::read_to_string(&path)?);
            return decode_bundle(&raw);
        }

        let id = DeviceIdentity::generate(common_name)?;
        let encoded = encode_bundle(&id);
        write_secure_file(&path, encoded.as_bytes())?;
        Ok(id)
    }
}

fn encode_bundle(id: &DeviceIdentity) -> Zeroizing<String> {
    let bundle = id.to_pem_bundle();
    Zeroizing::new(format!(
        "{}{BUNDLE_SPLIT}{}",
        bundle.cert_pem,
        bundle.key_pem.as_str()
    ))
}

fn decode_bundle(raw: &str) -> Result<DeviceIdentity, PlatformError> {
    let (cert_pem, key_pem) = raw
        .split_once(BUNDLE_SPLIT)
        .ok_or_else(|| PlatformError::Keyring("corrupted identity bundle".to_string()))?;
    Ok(DeviceIdentity::from_pem_bundle(cert_pem, key_pem)?)
}

#[cfg(unix)]
fn verify_secure_permissions(path: &Path) -> Result<(), PlatformError> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(path)?.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(PlatformError::InsecurePermissions(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn verify_secure_permissions(_path: &Path) -> Result<(), PlatformError> {
    Ok(())
}

#[cfg(unix)]
fn write_secure_file(path: &Path, bytes: &[u8]) -> Result<(), PlatformError> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn write_secure_file(path: &Path, bytes: &[u8]) -> Result<(), PlatformError> {
    fs::write(path, bytes)?;
    Ok(())
}
