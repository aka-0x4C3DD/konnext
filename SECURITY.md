# Security Policy

Konnext (`org.konnext.Konnext`) is an end-to-end encrypted cross-device desk platform. Security vulnerabilities, privilege-boundary bypasses, and secret leaks are treated with top priority.

---

## Reporting a Vulnerability

> [!CAUTION]
> **NEVER open a public GitHub issue, pull request, or discussion for a security vulnerability.**

Report security issues privately through GitHub Security Advisories:

- **Private Advisory Form:** [https://github.com/aka-0x4C3DD/konnext/security/advisories/new](https://github.com/aka-0x4C3DD/konnext/security/advisories/new)

Please include as much of the following as possible:

1. Affected component, crate, or mobile/TV app flavor (`konnext-desktop`, `konnext-mobile`, `konnext-tv`, `standard` / `full` / `tv` APK, `KonnextIos`).
2. Commit SHA, tag, or package version and target OS / desktop environment.
3. Clear reproduction steps or a minimal proof of concept.
4. Potential impact and which trust boundary or capability gate is affected.
5. **Redacted** diagnostics only — never include real Ed25519 PEM keys, pairing URIs (`konnext://pair?...`), 6-digit SAS codes, 2FA OTPs, tokens, or raw `logs/konnext.log` files.

Maintainers acknowledge private reports, investigate reproducibility and impact against [docs/security/threat-model.md](docs/security/threat-model.md), coordinate remediation on a non-public branch/advisory workspace, and credit reporters upon coordinated disclosure unless anonymity is requested.

---

## Supported Branches & Release Scope

| Target | Status | Notes |
|---|---|---|
| Latest tagged release (`v*`) & active phase branch | **Supported** | Security fixes target the active phase branch and subsequent releases. |
| Android `standard` (`org.konnext.Konnext`) | **Supported** | Pure-FOSS F-Droid build; excludes `SEND_SMS`, `READ_SMS`, `READ_CALL_LOG`, `REQUEST_INSTALL_PACKAGES`, and `BIND_ACCESSIBILITY_SERVICE`. |
| Android `full` / `tv` & iOS (`KonnextIos`) | **Supported** | `full` gates telephony/accessibility behind Android runtime permissions and `Capability::{Telephony, Kvm}`. |
| `Konnext Web` & legacy Electron/WebRTC wire compat | **Out of Scope** | Explicitly excluded from Konnext (`aka-0x4C3DD/konnext`). |

---

## Security Architecture Summary

Konnext enforces defense-in-depth across transport, pairing, local storage, OS bridges, and diagnostics:

- **Identity & Transport Cryptography:** Long-term Ed25519 identity keypairs and pinned self-signed X.509 certificates (`rcgen`), mutual TLS over QUIC (`quinn` + `rustls`), **SPAKE2 PAKE + 6-digit SAS** pairing verification against active LAN MITM, and `HKDF-SHA256` + ChaCha20-Poly1305 AEAD sessions with replay protection on BLE GATT and Wi-Fi Direct.
- **Hardware-Backed Key Storage:** OS Keyring on desktop (`keyring`, `0600` PEM fallback only when headless without a keyring), `AndroidKeyStore` gated by `BiometricPrompt` on Android, and `ThisDeviceOnly` Keychain gated by `LAContext` on iOS/iPadOS.
- **Default-Deny Capability ACLs:** Unpaired peers hold `CapabilitySet::empty()`. Pairing defaults to `CapabilitySet::default_desk()` (`Kvm | Clipboard | Files`), while `Screen`, `Audio`, `Camera`, `Power`, `Unlock`, `Terminal`, `Telephony`, and `PhoneNet` remain opt-in and unchecked by default. Every wire frame maps to `Envelope::required_capability()` and is verified via `CapabilitySet::require(cap)` at dispatch.
- **Filesystem & Execution Sandboxing:** Receive directories, Konnext Drive, Mount servers, and Photo Backup canonicalize roots, reject `..`, absolute paths, drive prefixes, NUL bytes, and symlink escapes, verify streaming **BLAKE3** digests in `.part` / `.konnext.part` temp files before atomic rename, and delete user files solely through the **OS Trash** (`trash`, never `unlink`). `adb` and OS file/folder openers pass strict argv arrays without shell interpolation, and URL launchers enforce `https://github.com/aka-0x4C3DD/konnext` with strict RFC 3986 `%XX` validation.
- **PhoneNet SSRF Isolation:** Client SOCKS5/HTTP `CONNECT` listeners bind strictly to loopback (`127.0.0.1` / `::1`), and exit forwarders reject loopback, link-local metadata (`169.254.0.0/16`, `fe80::/10`), private RFC 1918/ULA, unspecified, and multicast targets.
- **Clipboard, Log & Diagnostic Privacy:** Concealed-MIME password-manager hints prevent secret sync; 2FA OTPs copy locally without re-broadcast; persistent clipboard history is AEAD-sealed with an OS Keyring key (`0600`). Issue reporting opens pre-filled `https://github.com/aka-0x4C3DD/konnext/issues/new` forms in the user's browser **without GitHub API tokens or silent remote uploads**, and exporting `konnext-diagnostics-redacted.txt` requires explicit opt-in consent (`user_consented == true`, default `false`) while scrubbing PEM blocks, tokens, secrets, pairing URIs, SAS/OTP codes, local OS user paths, MAC addresses, emails, and SMS/phone metadata.

For the full STRIDE threat matrix, trust boundaries, and verified control invariants, see [docs/security/threat-model.md](docs/security/threat-model.md).
