<div align="center">
  <img src="packaging/icons/org.konnext.Konnext.svg" alt="Konnext emblem" width="88" height="88" />
  <h1>Konnext</h1>
  <p>
    Encrypted, account-free cross-device desk sharing across Linux, Windows, macOS, Android, Android TV, and iOS.<br />
    <code>org.konnext.Konnext</code> · <code>GPL-3.0-or-later</code> · Rust Edition <code>2024</code> (Rust <code>1.100+</code>)
  </p>
</div>

---

Konnext connects your computers, phones, tablets, and TVs into a single local or mesh workspace without cloud accounts or telemetry servers. It pairs devices via **SPAKE2 + 6-digit SAS / QR** over pinned **Ed25519 mutual-TLS QUIC** (`UDP 47900`), **mDNS-SD** (`_konnext._udp.local.` / `UDP 47901`), **BLE GATT**, and **Wi-Fi Direct**, while adapting natively to each host operating system.

> [!NOTE]
> Konnext targets feature parity with TwinDesk v3.3.2 across 30 desktop, phone, mobile, and TV modules while deliberately excluding **Konnext Web** and legacy Electron/WebRTC wire protocols. Phases 0–4, CI/CD hardening, and contributor/redaction pipelines are complete; Phase 5 (`feat/phase-5-release-distribution`) is next in [docs/plan.md](docs/plan.md).

---

## Quick Start

### Build & Run Desktop App

Install platform dependencies first on Linux (see [CONTRIBUTING.md](CONTRIBUTING.md) and [`.github/actions/setup-linux-deps/action.yml`](.github/actions/setup-linux-deps/action.yml)), then run:

```bash
cargo run -p konnext-desktop
```

### CLI Flags (`konnext`)

| Flag | Description |
|---|---|
| *(no action flag)* | Starts the `konnext` multi-window `iced` daemon UI |
| `--version` | Prints package version, `org.konnext.Konnext`, and protocol version |
| `--app-id` | Prints `org.konnext.Konnext` |
| `--notify <title> [body]` | Sends a native task-alert notification through the running Konnext IPC socket |
| `--send [--peer <fingerprint>] [--] <path>...` | Queues or immediately sends file(s) to a paired peer over local IPC |
| `--config-dir <path>` | Overrides the default OS configuration and state directory |
| `--portable` | Stores config/logs/state in `<exe_dir>/konnext-portable-data` (also auto-detected via `*-portable*` executable stem or `konnext-portable.marker`) |
| `--port <u16>` | Overrides the default QUIC listening port (`47900`) |

---

## Logging, Privacy & Issue Reporting

Enable verbose tracing when diagnosing transport, compositor, or device-driver behavior:

```bash
RUST_LOG=info,konnext=debug cargo run -p konnext-desktop
```

- **Rolling Log Storage:** Logs are written to `<config_dir>/logs/konnext.log` with `2 MiB` rotation to `<config_dir>/logs/konnext.log.1` (`0600` permissions on Unix). On desktop, `<config_dir>` defaults to the OS directory from `ProjectDirs::from("org", "konnext", "Konnext")` unless `--config-dir` is set.
- **In-App Issue Reporting:** Desktop (**Debug** and **About**), Mobile (**Settings**), and TV (**Settings**) open pre-filled GitHub `issues/new` forms in your browser — **zero GitHub API tokens and zero automatic remote uploads**.
- **Consent-Gated Diagnostic Bundles:** Exporting `konnext-diagnostics-redacted.txt` requires explicit opt-in consent (`user_consented` defaults to `false`) and automatically scrubs PEM keys/blocks, auth tokens, secrets, `konnext://pair?...` URIs, 6-digit SAS / 4–8-digit OTP codes, local OS user paths, MAC addresses, emails, and SMS/phone metadata.

> [!IMPORTANT]
> **Never paste or upload raw `konnext.log` / `konnext.log.1` files, pairing URIs, SAS/OTP codes, or private keys into public GitHub issues.** Always export a redacted diagnostic bundle or report security bugs privately via [SECURITY.md](SECURITY.md).

---

## Supported Platforms & UI Matrix

| Platform | UI Toolkit | Native Adaptation & Capabilities |
|---|---|---|
| **Linux** | `iced 0.14` (`iced::daemon`) | GNOME Adwaita & KDE Breeze (`~/.config/kdeglobals`), Wayland XDG Portals (`ashpd` / `reis` / PipeWire), X11 (`x11rb`), FUSE (`fuser`), `v4l2loopback`, `/dev/uinput`, WebDAV/SFTP |
| **Windows 11** | `iced 0.14` (`iced::daemon`) | Windows 11 Fluent 2 + system Mica backdrop (`window-vibrancy`), Win32/WinRT, MediaFoundation, ConPTY, `tray-icon` |
| **macOS 13+** | `iced 0.14` (`iced::daemon`) | macOS HIG + `NSVisualEffectView` sidebar vibrancy, CoreGraphics, VideoToolbox, CoreAudio, `tray-icon` |
| **Android 10+** | `slint 1.19.1` + Kotlin/JNI | Material 3 adaptive phone (`< 600dp` bottom bar) & tablet (`>= 600dp` split rail), `AndroidKeyStore` + `BiometricPrompt`, PhoneNet VPN tunnel; `standard` (F-Droid FOSS) and `full` flavors |
| **Android TV** | `slint 1.19.1` + Kotlin/JNI | 10-foot dark TV canvas with high-contrast D-pad `FocusScope` navigation (`tv` APK flavor) |
| **iOS / iPadOS 16+** | `slint 1.19.1` + Swift/UniFFI | Cupertino adaptive layout, Keychain (`ThisDeviceOnly`) + `LAContext` biometrics, ReplayKit, NetworkExtension, App Intents |

All UIs ship full **7-language localization** (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`) with automatic OS locale detection and WCAG AA (`>= 4.5:1`) verified contrast palettes.

---

## Workspace Crates & Project Layout

| Path | Role |
|---|---|
| [`crates/konnext-proto`](crates/konnext-proto/Cargo.toml) | Ed25519 identity, SPAKE2/SAS pairing, `CapabilitySet` ACLs, postcard wire envelopes, `PeerTransport`, pure-`std` diagnostic redaction |
| [`crates/konnext-net`](crates/konnext-net/Cargo.toml) | QUIC (`quinn` + `rustls`), mDNS-SD, BLE GATT, Wi-Fi Direct, `OffNetSession`, parallel BLAKE3 streams, WebDAV/SFTP, PhoneNet, USB `adb`/HID |
| [`crates/konnext-platform`](crates/konnext-platform/Cargo.toml) | OS keystore, desktop theme detection, concealed & AEAD persistent clipboard, KVM/display/screen/audio/camera/PTY/FUSE/Trash adapters, rolling logs, TLS updater, safe OS opener |
| [`crates/konnext-core`](crates/konnext-core/Cargo.toml) | Pairing store, 2D `LayoutMap`, stateful modifier mapper, clipboard/OTP/notifications/Drop/Shelf/Drive/Mount/AV/PTY engines, Phone session & Photo Backup, 7-locale `i18n` |
| [`crates/konnext-desktop`](crates/konnext-desktop/Cargo.toml) | Desktop `konnext` binary & `iced 0.14` multi-window UI (33 desktop/phone views + `Ctrl/Cmd+K` quick search) |
| [`crates/konnextd`](crates/konnextd/Cargo.toml) | Full-KVM `konnextd` login/UAC/greeter & biometric unlock system daemon (`blake3::keyed_hash` IPC) |
| [`crates/konnext-mobile`](crates/konnext-mobile/Cargo.toml) | `slint 1.19.1` mobile/tablet application UI (Material 3 & Cupertino) |
| [`crates/konnext-tv`](crates/konnext-tv/Cargo.toml) | `slint 1.19.1` 10-foot Android TV D-pad UI |
| [`crates/konnext-mobile-bridge`](crates/konnext-mobile-bridge/Cargo.toml) | Shared Rust FFI bridge (`cdylib` / `staticlib` / `rlib`) exporting Kotlin JNI and Swift UniFFI bindings |
| `mobile/android` & `mobile/ios` | Gradle multi-flavor Android app (`standard` / `full` / `tv`) and SwiftPM `KonnextIos` package |
| `packaging/` | App icons, Flatpak, RPM/OBS, `.deb`, WiX `.msi`, macOS `Info.plist`, and F-Droid build metadata |

---

## Documentation & Project Policies

- **Architecture & Roadmap:** [docs/plan.md](docs/plan.md)
- **Design System & Contrast Tokens:** [design/README.md](design/README.md)
- **STRIDE Threat Model:** [docs/security/threat-model.md](docs/security/threat-model.md)
- **Contributing & 4-Tier CI Guide:** [CONTRIBUTING.md](CONTRIBUTING.md)
- **Vulnerability Disclosure:** [SECURITY.md](SECURITY.md)
- **Community Standards:** [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
- **AI Agent Instructions:** [AGENTS.md](AGENTS.md) · [GEMINI.md](GEMINI.md) · [CLAUDE.md](CLAUDE.md)
- **License:** [LICENSE](LICENSE) (`GPL-3.0-or-later`)
