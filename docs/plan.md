# Konnext — Master Architecture & Phased Plan

**Current Status:** Phases 0–4 (`feat/phase-1-desktop-core`, `feat/phase-2-media-virtual`, `feat/phase-2.5-desktop-deep-parity`, `feat/phase-3-mobile-slint`, `fix/ci-cd-hardening`, `feat/contributor-docs-issue-pipeline`, and `feat/phase-4-mesh-pro-extras`) **complete & verified** across 33 desktop/phone views (`konnext` + `--portable` CLI mode), `crates/konnextd` authenticated full-KVM daemon, 10-peer Mesh, Deck, ReZume TLS-WebDAV, Proximity/Biometric Unlock, AirPlay & SMB2 receivers, `usbmuxd`/IPA signer, Slint 1.19 adaptive Mobile (`Material 3` / `Cupertino`) & 10-foot Android TV apps, Android Kotlin/JNI (`standard`/`full`/`tv` + F-Droid) & iOS Swift/UniFFI bridges, `PhoneNet` SOCKS5/HTTP CONNECT tunnel with SSRF guards, USB ADB/HID, 7-language `i18n`, OSS contributor docs/templates (`README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `.github/` issue/PR templates, `AGENTS.md`/`CLAUDE.md`/`GEMINI.md`), consent-gated `0600` redacted diagnostic export + tokenless `issues/new` reporting across Desktop/Mobile/TV, 4-tier CI (enforcing `BLOCKED / NOT EXECUTED` Tier 4 gate), and multi-arch Linux/Flatpak/Windows/macOS/Android/iOS release packaging; ready for **Phase 5 (`feat/phase-5-release-distribution`)**.

---

## Locked Product & Architecture Decisions

| Decision | Choice | Rationale |
|---|---|---|
| **App ID / Binary / Daemon** | `org.konnext.Konnext`, `konnext`, `konnextd` | Clean open-source reverse-DNS ID for Flatpak, F-Droid, D-Bus, and OS Keyring. |
| **GitHub Repository** | `aka-0x4C3DD/konnext` (public) | Enables GitHub Actions CI/CD, Releases, OBS, COPR, and F-Droid builds. |
| **License** | `GPL-3.0-or-later` | Aligns with `slint` (`GPL-3.0-only` for mobile binaries), F-Droid, and TwinDesk v3.3. |
| **Toolchain & Rust Edition** | Rust `1.100` (latest stable), Edition `2024` | Always tracks latest stable Rust & Cargo; meets `iced 0.14` (`1.88`) and `slint 1.19` (`1.95`) floors. |
| **Desktop UI** | `iced 0.14` | Single GPU-accelerated Rust UI adapting at runtime to KDE Breeze, GNOME Adwaita, Windows 11 Fluent 2 (+ Mica), and macOS HIG (+ Vibrancy). |
| **Mobile & TV UI** | `slint 1.19` | Android 10+ (`material`), Android TV (D-pad), iOS / iPadOS 16+ (`cupertino`) with Kotlin/JNI and Swift/UniFFI OS bridges. |
| **Protocol & Transports** | Konnext-native QUIC (`47900`) + mDNS (`47901`) + Tailscale + BLE GATT + Wi-Fi Direct | Mutual TLS with pinned Ed25519 certs, SPAKE2 + 6-digit SAS pairing, unreliable datagrams for zero-HoL KVM/gamepad, parallel BLAKE3 streams for files, BLE fallback (`blepipe`) & on-demand Wi-Fi Direct (`netlink`) over an abstract `PeerTransport` seam. **No legacy Electron/WebRTC wire compat (`konnext-compat-twindesk` dropped).** |
| **Media & Multi-Window UI** | OS hardware codecs (`VideoToolbox` / `MediaFoundation` / `VA-API` / `MediaCodec`) + `openh264`, multi-window `iced::daemon` | Up to 4K H.264/H.265 hardware encoding with BSD `openh264` fallback; `iced::daemon` powers standalone Mirror viewer windows, native per-App windows, and floating `Shake-to-open` File Shelf. |
| **Localization (`i18n`)** | All 7 TwinDesk languages (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`) | Auto-detects OS locale with `General › Language` override across `konnext-desktop` (Phase 2.5) and `konnext-mobile` / `konnext-tv` (Phase 3). |
| **Testing Policy** | **Zero mocks, zero `#[ignore]` — real implementations in 4 mandatory CI tiers** | Every automated test runs real crypto, real loopback QUIC/mDNS, real filesystems, and real OS APIs. No `#[ignore]` anywhere: tests needing privilege, a desktop session, or hardware are gated by `tier-privileged` / `tier-desktop-session` / `tier-hil` Cargo features and run for real in Tier 2/3/4 (see *Real CI Architecture*). |
| **Scope vs TwinDesk v3.3.2** | Full 1:1 feature parity except **Konnext Web** & Electron wire compat | **Konnext Web (`TwinDesk Web`) is explicitly excluded** and Konnext uses its own native protocol (excluding `konnext-compat-twindesk`). All 30 remaining TwinDesk v3.3.2 modules (`Overview`, `Connection`, `Mouse`, `Keyboard`, `Remote`, `Activity`, `Clipboard`, `Notifications` + OTP/CLI, `File Sharing` + Drive/Shelf, `Drop`, `Mirroring`, `Share screen`, `Apps`, `Mount`, `Audio`, `Camera & Controller`, `Terminal`, `Debug`, `General`, `About`, `Multi-device`, `ReZume`, `Deck`, `Login & admin`/`UAC`, `Phone unlock`, `AirPlay & SMB`, `Konnext iPhone`, and Android/iOS/TV apps & Phone pages) are covered across Phases 1–5. |
| **Desktop Virtual Drivers** | Native per-OS virtual devices (CI + HIL gated) | Linux `RandR`/`Mutter` + `v4l2loopback` + `/dev/uinput`; Windows IDD virtual display + MediaFoundation/DirectShow virtual camera + `ViGEmBus` pad; macOS `CGVirtualDisplay` + `CMIOExtension` virtual camera (macOS gamepad send-only per Apple HID entitlement limits). |
| **Branch & CI Workflow** | Stacked phase branches + CI on all branches | `feat/phase-1-desktop-core` → `feat/phase-2-media-virtual` → `feat/phase-2.5-desktop-deep-parity` → Phase 3–5 (`main` untouched until PR requested); GitHub Actions CI runs on every pushed branch. |
| **Pairing Default Grants** | `CapabilitySet::default_desk()` (`Kvm`, `Clipboard`, `Files`) pre-checked | Pairing consent dialog shows explicit capability checkboxes with everyday desk basics pre-checked and sensitive ones (`Screen`, `Audio`, `Camera`, `Power`, `Unlock`) unchecked. |
| **Desktop Close & Tray** | Hide to tray when tray host exists; else quit cleanly | Hides on close when `org.kde.StatusNotifierWatcher` / Win32 / macOS StatusBar is available (using XDG Background Portal + single-instance window raise), and quits cleanly if no tray host exists; configurable in `General`. |
| **Incoming File Consent** | Hybrid: per-peer auto-accept + `2 GiB` cap | Per-peer `"Auto-accept files"` toggle: prompts `Accept / Decline` when off; auto-saves into sandboxed `~/Downloads/Konnext` up to configurable cap (`2 GiB` default, prompting above cap) with atomic `.part` + BLAKE3 verify, OS notification, and File Shelf entry when on. |

---

## Real CI Architecture (4 Tiers — all mandatory merge/release gates)

| Tier | Feature flag | Environment | Scope |
|---|---|---|---|
| **1 Standard CI** | none | `ubuntu` + `windows` + `macos` runners (`xvfb-run dbus-run-session` on Linux) | Loopback QUIC/TLS, WebDAV + SFTP servers, PTY, filesystem sandbox + Trash, D-Bus, single-instance IPC |
| **2 Privileged** | `tier-privileged` | Linux runner with root/`sudo` | Real FUSE mount, `v4l2loopback` real virtual-camera E2E |
| **3 Desktop-session** | `tier-desktop-session` | Linux runner with a real Wayland compositor, XDG portals, PipeWire | `live_wayland_input_capture_portal_opens_eis` (body unchanged), screen capture, audio, input, clipboard, display, camera permission |
| **4 Hardware-in-the-loop** | `tier-hil` | Self-hosted runner with physical camera/mic/display | Reports **BLOCKED / NOT EXECUTED** (job fails the gate, never passes) when hardware is absent |

The features are declared in `crates/konnext-platform/Cargo.toml`; a tier job runs `cargo test --workspace --features konnext-platform/tier-<name>`. `grep -rn "#\[ignore" crates/` must return nothing.

## Phase 2 Dependency Pins (`[workspace.dependencies]`, verified with `cargo info` + `cargo deny check`)

| Crate | Version | Why |
|---|---|---|
| `portable-pty` | 0.9 | Cross-platform PTY (Unix ptys + Windows ConPTY) for `Terminal`; MIT. |
| `trash` | 5.4 | OS Trash on Linux (freedesktop), Windows, macOS so Drive deletions never `unlink`; MIT. |
| `cpal` | 0.18 | Cross-platform audio capture/playback; Apache-2.0. **Linux needs `libasound2-dev` in CI.** |
| `gilrs` | 0.11 | Gamepad input for `Camera & Controller`; Apache-2.0/MIT. **Linux needs `libudev-dev` in CI.** |
| `fuser` | 0.19, `default-features = false` | Pure-Rust FUSE client/server (Linux/macOS only → author puts it under `[target.'cfg(any(target_os = "linux", target_os = "macos"))'.dependencies]`). Without `libfuse`/`libfuse3` features it needs **no `libfuse3-dev`/pkg-config**, so plain CI builds stay green; mounting uses `fusermount3` at runtime (Tier 2); MIT. |
| `russh` 0.66 + `russh-sftp` 4.0 | `default-features = false, features = ["ring","flate2","cipher-aes-gcm","cipher-aes-ctr","kex-ecdh"]` | Pure-Rust SSH/SFTP server for `Mount`. `ring` matches the rest of the stack (no `aws-lc` cmake/NASM on Windows) and `key-rsa` is left off (RUSTSEC-2023-0071); Ed25519 + AES/ChaCha20-Poly1305; Apache-2.0. |
| `dav-server` 0.12 | `default-features = false` | WebDAV protocol engine (PROPFIND/PUT/MOVE/…); the author implements `DavFileSystem` over the sandboxed share root so the built-in `localfs` (which would `unlink`) is off; Apache-2.0. |
| `hyper` 1.13 + `hyper-util` 0.1 + `http-body-util` 0.1 | `server, http1` / `tokio` | HTTP/1 transport that serves `dav-server` on a loopback/LAN TCP listener; MIT. |
| `time` 0.3 | `formatting` | UTC `YYYY-MM-DD HHMM` stamp in Drive conflict-copy names (already in the lockfile transitively); MIT/Apache-2.0. |

`cargo deny check` is green with no `deny.toml` change (all licenses already allowed). The pins are workspace-only: each author adds `<crate>.workspace = true` only to the crate that uses it, so there are no unused-dependency warnings on any OS. Authors regenerate `Cargo.lock`; the integrator resolves lockfile merges with `cargo update -w`.

---

## Sidebar Hierarchy & Module Scoping (TwinDesk v3.3.2 Parity — 30 In-Scope Modules)

Matching upstream TwinDesk (`shared/sidebar-model.js` & `shared/modules.js`):
- **Fixed Always-Visible Pages:** `Overview`, `Connection`, `General`, `About`.
- **Toggleable Modules (`General › Modules`):** Every other sidebar page can be switched on/off independently and persists in `AppConfig.disabled_modules`.
- **Visibility Scopes:**
  - **Global Pages:** `Overview`, `Connection`, `Activity`, `Clipboard`, `Notifications`, `Drop`, `Multi-device`, `Debug`, `General`, `About`.
  - **Computer-Scoped Pages:** `Mouse`, `Keyboard`, `Remote`, `Mirroring`, `Share screen`, `Apps`, `File Sharing`, `Mount`, `Audio`, `Camera & Controller`, `Terminal`, `ReZume`, `Deck`, `AirPlay & SMB`, `Konnext iPhone`, `Login & admin`/`UAC`, `Phone unlock`.
  - **Phone-Scoped Pages (Phase 3):** `Messages`, `Calls`, `Photos`, `Phone Files`, `Phone Screen`, `Phone Apps` (hidden unless a paired phone is selected).
  - **Excluded:** `Konnext Web` (`TwinDesk Web`) and legacy Electron wire compat (`konnext-compat-twindesk`).

---

## Crate & System Topology

```mermaid
flowchart TD
    subgraph UI["UI Frontends"]
        DT["konnext-desktop (Iced 0.14 daemon)\nKDE Breeze | GNOME Adwaita\nWindows Fluent | macOS HIG\nMulti-window Mirror/Apps/Shelf"]
        MB["konnext-mobile (Slint 1.19)\nAndroid Material | iOS Cupertino\n(Phase 3)"]
        TV["konnext-tv (Slint 1.19)\nAndroid TV D-Pad\n(Phase 3)"]
    end

    subgraph Daemon["System Services (Phase 4)"]
        KD["konnextd\nFull-KVM Login/UAC Daemon\nBiometric Unlock"]
    end

    subgraph Core["Shared Rust Core"]
        KC["konnext-core\nPairing Store, Edge Map, ModMapper,\nClipboard, Notifications/OTP, Drop,\nActivity, File Shelf, Drive, Mesh, ReZume, Deck, i18n"]
        KN["konnext-net\nQUIC (quinn+rustls), mDNS-SD,\nBLE GATT & Wi-Fi Direct, Parallel BLAKE3 Streams"]
        KP["konnext-proto\nEd25519 Identity, SPAKE2/SAS, ACLs,\nPostcard Messages, PeerTransport Trait"]
    end

    subgraph Platform["Platform Abstraction & OS Bridges"]
        PL["konnext-platform\nOS Traits, Hardware Codecs, Rolling Logs,\nTLS Updater, Safe OS Opener & Live Backends"]
        LNX["Linux: ashpd, reis, x11rb, PipeWire,\nzbus, ksni, fuser, v4l2loopback, evdev/uinput"]
        WIN["Windows: Win32/WinRT, MediaFoundation,\nIDD VDD, ViGEmBus, window-vibrancy, tray-icon"]
        MAC["macOS: objc2, VideoToolbox, CoreAudio,\nCGVirtualDisplay, CMIOExtension, vibrancy"]
        AND["Android Bridge: Kotlin/JNI\n(Phase 3)"]
        IOS["iOS Bridge: Swift/UniFFI\n(Phase 3)"]
    end

    DT --> KC
    MB --> KC
    TV --> KC
    KD --> KC
    KC --> KN
    KC --> PL
    KN --> KP
    PL --> LNX
    PL --> WIN
    PL --> MAC
    PL -.-> AND
    PL -.-> IOS
```

---

## 7-Phase Roadmap

- **Phase 0 (`chore/phase-0-scaffold` — Complete):** Git/GitHub setup, `GEMINI.md`, `docs/plan.md`, `docs/security/threat-model.md`, `design/README.md` (WCAG AA verified tokens), `Cargo.toml` workspace, `konnext-proto` ACLs, `konnext-desktop` CLI shell, CI workflows, and Linux/Windows/macOS/F-Droid packaging skeletons.
- **Phase 1 (`feat/phase-1-desktop-core` — Complete):**
  1. **Core & Network:** Ed25519 + OS Keyring identity, SPAKE2 + 6-digit SAS + white-framed QR pairing, QUIC mTLS + datagram KVM lane + parallel BLAKE3 `.part` files, mDNS/LAN discovery, Wayland XDG Portals (`ashpd`/`reis`) + X11 (`x11rb`) + Win32 + macOS CG backends, sensitive-guarded clipboard sync, `konnext --notify` CLI task alerts, rolling file logger (`logs/konnext.log`), safe OS opener, and TLS GitHub Releases update checker.
  2. **All 12 Phase 1 Native Desktop Views (`iced 0.14`):** `Overview`, `Connection` (+ Troubleshooter), `Mouse`, `Keyboard`, `Remote`, `Activity` (`New`), `Clipboard`, `Notifications` (+ OTP & `--notify`), `File Sharing` (`File Shelf`), `Drop`, `General` (+ `Modules`), and `About` (5-section layout + TLS GitHub updater + rolling logs).
- **Phase 2 (`feat/phase-2-media-virtual` — Complete):**
  - `Mirroring` (receive screen + laser pointer/pen overlay), `Share screen` (extended displays + up to 10 virtual displays on Linux X11/Mutter), `Apps` (remote app windows + Move Windows).
  - `File Sharing › Konnext Drive & Shared Folders` (up to 10 folders, `{ device_id: counter }` version vectors + BLAKE3 hash, conflict copies `name (conflict from Device YYYY-MM-DD HHMM).ext`, deletions never beat edits, OS Trash instead of `unlink`).
  - `Mount` (WebDAV/SFTP/FUSE), `Audio` (bidirectional `cpal` sound/mic + per-app mixer + MPRIS Now Playing), `Camera & Controller` (`New` badge: Linux V4L2/v4l2loopback camera + `gilrs`/uinput gamepad), and remote `Terminal` (OS PTY over QUIC, opt-in ACL + host toggle).
- **Phase 2.5 (`feat/phase-2.5-desktop-deep-parity` — Complete):** Complete desktop-to-desktop `TwinDesk v3.3.2` sub-feature parity & Windows/macOS virtual drivers before mobile:
  1. **Hardware Media Codecs & Multi-Window UI (`iced::daemon`):** Per-OS hardware H.264/H.265 codecs (`VideoToolbox` macOS, `MediaFoundation` MFT Windows, `VA-API`/FFmpeg Linux) + BSD `openh264` fallback up to 4K (`Fastest/Smooth/Steady` quality modes); stylus/pen pressure/tilt/eraser in viewers; standalone `Mirroring` viewer window; native per-app OS windows (`Apps`, Dock/taskbar-friendly); floating `Shake-to-open File Shelf`.
  2. **Off-Network Desktop Transports:** Bluetooth LE (`blepipe` GATT discovery, SPAKE2+AEAD session, low-jitter BLE KVM fallback) and on-demand Wi-Fi Direct / SoftAP (`netlink`) over `PeerTransport`.
  3. **Windows & macOS Virtual Drivers + Media/Camera Polish:** Windows `ViGEmBus` Xbox 360/DS4 virtual pad + Windows IDD virtual display + MediaFoundation/DirectShow virtual camera + SMTC Now Playing; macOS `CGVirtualDisplay` + `CMIOExtension` virtual camera + MediaRemote/CoreAudio Now Playing (send-only gamepad per Apple HID entitlement limits); 2-tab `Camera | Controller` page with 30s idle auto-release.
  4. **Desktop Sub-Feature Deepening:**
     - `Overview`: Ring, Lock, Sleep, Do Not Disturb, Volume quick actions + peer laptop battery % / charging status.
     - `Mouse` & `Keyboard`: `v3.3.2` portal return-modifier (`Going there / Coming back / Both`), Shake-mouse-to-find-pointer, trackpad gestures (Swipes/Pinch/Show Desktop) + brightness/media key forwarding, Emergency Return global shortcut (`Ctrl+Alt+Cmd+Esc`), 2–4 key per-device Jump recorder.
     - `Files`, `Clipboard` & `Notifications`: drag files/windows across screen edge (`Right Ctrl`/`Right Cmd`), `Ctrl+Alt+C/V` selected-file copy/paste, Finder/Explorer/Nautilus/Dolphin `"Send with Konnext"` menu hooks, end-to-end PNG clipboard image sync + encrypted Keyring-sealed persistent clipboard history (`1d–1y` TTL), inline notification Reply/Action/Progress popups.
     - `Terminal`, `Debug` & `i18n`: optional `ssh konnext` `~/.ssh/config` setup helper, `Debug` global page (`Engines in use` + redacted peer diagnostics), and all 7 TwinDesk languages (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`) with OS locale auto-detect + `General › Language`.
- **Phase 3 (`feat/phase-3-mobile-slint` — Complete ✓):**
  - `konnext-mobile` (`slint 1.19` Android 10+ Material 3 bottom tabs / tablet split & iOS/iPadOS 16+ Cupertino) & `konnext-tv` (Android TV D-pad viewer/files/cursor).
  - Desktop Phone-scoped pages (`Messages` SMS/MMS/RCS + WhatsApp/Instagram/Telegram reply, `Calls` + incoming call popup & Bluetooth HFP headset & media auto-pause, `Photos` gallery + v3.3 album Photo Backup, `Phone Files` + quiet auto-mount, `Phone Screen` mirror/extend + v3.3.2 pinch-zoom touchpad, `Phone Apps` standalone windows + APK push + Wireless Debugging wizard + Standard vs Full APK split).
  - Kotlin/JNI Android bridge & Swift/UniFFI iOS bridge: **PhoneNet** (phone internet sharing without hotspot/root), **Phone-to-Phone** mode, BLE GATT iOS background wake + Android BT HID gamepad, USB keyboard layout passthrough, Android/iOS Share Sheets & Shortcuts/Back Tap, Android Quick Settings tiles, Slint 7-language `i18n`, and F-Droid reproducible build.
- **Phase 4 (`feat/phase-4-mesh-pro-extras` — Complete ✓):**
  - `Multi-device` (`Mesh` up to 10 peers, `(origin, seq)` pooled clipboard/notification dedup, v3.3 **Share Screen Map** drag-screen-to-any-monitor, **Who Shares What** matrix, `Notifications › Across devices`, **Mesh Managers** power/WoL + signed fingerprint approval).
  - `Deck` (Media/Dev/Gaming/Streaming presets, customizable tile/blur look, window layout spaces, plus v3.3 coding-agent status, usage quota timers, GitHub Actions CI status, OBS WebSocket v5 control, brightness & mixer).
  - `ReZume` (AT-SPI/UIA/AppleEvents browser tab/YouTube timestamp/document handoff with Preview, TLS-WebDAV Live Edit, and Window Chooser).
  - `Login & admin` / `Login & UAC` (`konnextd` in `crates/konnextd` Off/Simple/System-wide for Winlogon/UAC & Linux PAM/polkit/`uinput`/greeter, plus Windows/CLI `--portable` mode & `konnext-portable-windows-*.exe`), `Phone unlock` (Proximity Lock + Touch ID/Windows Hello/Biometric), `AirPlay & SMB` (Windows/Linux AirPlay screen+sound receiver + SMB2 share for iOS Files), and `Konnext iPhone` (free Apple ID IPA signer + 7-day auto-refresh + **iPhone over USB** screen & touch across the mesh).
- **Phase 5 (`feat/phase-5-release-distribution` — Next):** End-to-end release automation (native `x86_64` + `arm64` across Linux/Windows/macOS + Standard/Pro/Portable editions + Standard/Full/TV Android APKs) across GitHub Releases (with SignPath/signing hooks + in-app updater installers), OBS, COPR, F-Droid, Flatpak/Flathub linter, AppImage, `.deb` (+ APT repo metadata), `.rpm`, `.msi`, `.dmg`, `.tar.gz`, Homebrew cask, Winget manifest, Arch AUR `PKGBUILD`, NixOS `flake.nix` + module, and AltStore/SideStore source JSON.
