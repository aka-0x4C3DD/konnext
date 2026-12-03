# Konnext — Master Architecture & Phased Plan

**Current Status:** Phase 1 (`feat/phase-1-desktop-core`) complete & verified with full TwinDesk v3.3.1 desktop parity (all 8 parity items implemented; **Konnext Web explicitly excluded**); ready for Phase 2 (`feat/phase-2-media-virtual`).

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
| **Protocol** | Konnext-first QUIC (`47900`) + mDNS/LAN (`47901`) | Mutual TLS with pinned Ed25519 certs, SPAKE2 + 6-digit SAS pairing, unreliable datagrams for zero-HoL KVM/gamepad, parallel BLAKE3 streams for files, `PeerTransport` trait seam for Phase 4 optional TwinDesk v3.3 interop. |
| **Testing Policy** | **Zero mocks — real implementations only** | Every automated test runs real crypto, real loopback QUIC/mDNS, real filesystems, and real OS APIs (`dbus-run-session` / `xvfb-run` in CI; interactive portal consent marked `#[ignore]`). |
| **Scope vs TwinDesk v3.3.1** | Full 1:1 parity except **Konnext Web** | **Konnext Web (`TwinDesk Web`) is explicitly excluded** by owner decision. Every other TwinDesk v3.3.1 module (Drop, Activity, Notifications + OTP + CLI alerts, split Mouse/Keyboard + modifier mapper, Desktop Remote, Connection Troubleshooter, 4-card About + GitHub Releases updater + rolling logs, `General › Modules`, Konnext Drive + Shared Folders, Mesh, ReZume, Deck, `konnextd`, AirPlay/SMB, iPhone IPA signer) is included across Phases 1–5. |
| **Phase 1 Linux KVM** | XDG Portals (`InputCapture` + `RemoteDesktop` + `reis`) + X11 (`x11rb`) | Works natively on GNOME/KDE Wayland and X11 without root; wlroots & `uinput`/`evdev` deferred to Phase 4 `konnextd`. |
| **Branch & CI Workflow** | Stacked phase branches + CI on all branches | `feat/phase-1-desktop-core` branches off `chore/phase-0-scaffold` (`main` untouched until PR requested); GitHub Actions CI runs on every pushed branch. |
| **Pairing Default Grants** | `CapabilitySet::default_desk()` (`Kvm`, `Clipboard`, `Files`) pre-checked | Pairing consent dialog shows explicit capability checkboxes with everyday desk basics pre-checked and sensitive ones (`Screen`, `Audio`, `Camera`, `Power`, `Unlock`) unchecked. |
| **Desktop Close & Tray** | Hide to tray when tray host exists; else quit cleanly | Hides on close when `org.kde.StatusNotifierWatcher` / Win32 / macOS StatusBar is available (using XDG Background Portal + single-instance window raise), and quits cleanly if no tray host exists; configurable in `General`. |
| **Incoming File Consent** | Hybrid: per-peer auto-accept + `2 GiB` cap | Per-peer `"Auto-accept files"` toggle: prompts `Accept / Decline` when off; auto-saves into sandboxed `~/Downloads/Konnext` up to configurable cap (`2 GiB` default, prompting above cap) with atomic `.part` + BLAKE3 verify, OS notification, and File Shelf entry when on. |

---

## Sidebar Hierarchy & Module Scoping (TwinDesk v3.3.1 Parity)

Matching upstream TwinDesk (`shared/sidebar-model.js` & `shared/modules.js`):
- **Fixed Always-Visible Pages:** `Overview`, `Connection`, `General`, `About`.
- **Toggleable Modules (`General › Modules`):** Every other sidebar page can be switched on/off independently and persists in `AppConfig.disabled_modules`.
- **Visibility Scopes:**
  - **Global Pages:** `Overview`, `Connection`, `Activity`, `Clipboard`, `Notifications`, `Drop`, `Multi-device`, `General`, `About`.
  - **Computer-Scoped Pages:** `Mouse`, `Keyboard`, `Remote`, `Mirroring`, `Share screen`, `Apps`, `File Sharing`, `Mount`, `Audio`, `Camera & Controller`, `ReZume`, `Deck`, `AirPlay & SMB`, `Konnext iPhone`, `Login & admin`, `Phone unlock`.
  - **Phone-Scoped Pages (Phase 3):** `Messages`, `Calls`, `Photos`, `Phone Files` (hidden unless a paired phone is selected).
  - **Excluded:** `Konnext Web` (`TwinDesk Web`).

---

## Crate & System Topology

```mermaid
flowchart TD
    subgraph UI["UI Frontends"]
        DT["konnext-desktop (Iced 0.14)\nKDE Breeze | GNOME Adwaita\nWindows Fluent | macOS HIG"]
        MB["konnext-mobile (Slint 1.19)\nAndroid Material | iOS Cupertino\n(Phase 3)"]
        TV["konnext-tv (Slint 1.19)\nAndroid TV D-Pad\n(Phase 3)"]
    end

    subgraph Daemon["System Services (Phase 4)"]
        KD["konnextd\nFull-KVM Login/UAC Daemon\nBiometric Unlock"]
    end

    subgraph Core["Shared Rust Core"]
        KC["konnext-core\nPairing Store, Edge Map, ModMapper,\nClipboard, Notifications/OTP, Drop,\nActivity, File Shelf, Drive, Mesh, ReZume, Deck"]
        KN["konnext-net\nQUIC (quinn+rustls), mDNS-SD,\nDatagram Lane, Parallel BLAKE3 Streams"]
        KP["konnext-proto\nEd25519 Identity, SPAKE2/SAS, ACLs,\nPostcard Messages, PeerTransport Trait"]
        TW["konnext-compat-twindesk\nOptional TwinDesk v3.3 Adapter\n(Phase 4)"]
    end

    subgraph Platform["Platform Abstraction & OS Bridges"]
        PL["konnext-platform\nOS Traits, Rolling Logs, TLS Updater,\nSafe OS Opener & Live Backends"]
        LNX["Linux: ashpd, reis, x11rb,\nzbus, ksni, PipeWire, evdev"]
        WIN["Windows: Win32/WinRT,\nwindow-vibrancy, tray-icon"]
        MAC["macOS: objc2-app-kit,\nCGEvent, CoreAudio, vibrancy"]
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
    TW -.-> KP
    PL --> LNX
    PL --> WIN
    PL --> MAC
    PL -.-> AND
    PL -.-> IOS
```

---

## 6-Phase Roadmap

- **Phase 0 (`chore/phase-0-scaffold` — Complete):** Git/GitHub setup, `GEMINI.md`, `docs/plan.md`, `docs/security/threat-model.md`, `design/README.md` (WCAG AA verified tokens), `Cargo.toml` workspace, `konnext-proto` ACLs, `konnext-desktop` CLI shell, CI workflows, and Linux/Windows/macOS/F-Droid packaging skeletons.
- **Phase 1 (`feat/phase-1-desktop-core` — Complete):**
  1. **Core & Network:** Ed25519 + OS Keyring identity, SPAKE2 + 6-digit SAS + white-framed QR pairing, QUIC mTLS + datagram KVM lane + parallel BLAKE3 `.part` files, mDNS/LAN discovery, Wayland XDG Portals (`ashpd`/`reis`) + X11 (`x11rb`) + Win32 + macOS CG backends, sensitive-guarded clipboard sync, `konnext --notify` CLI task alerts, rolling file logger (`logs/konnext.log`), safe OS opener, and TLS GitHub Releases update checker.
  2. **All 12 Native Desktop Views (`iced 0.14`):**
     - `Overview`: active desk status, quick stats, and 1-click actions.
     - `Connection`: host/join pairing, discovered peers, per-peer ACLs, and **`Connection Troubleshooter`** (`Connection Doctor` live LAN/Tailscale IP, QUIC port, mDNS, KVM backend, and firewall rules).
     - Split **`Mouse`** (2D monitor map + bezel/portal indicator, edge docking, Cursor Portals, held-modifier edge gate, scroll wheel scale, cursor lock, pause KVM) & **`Keyboard`** (stateful `StatefulModifierMapper` tracking physical `key_down -> key_up` target scancodes, `Swap Ctrl <-> Super`, shortcuts follow pointer, jump hotkey, release stuck modifiers).
     - **`Remote`**: interactive virtual trackpad (`KvmDatagram`), click buttons, D-pad/presentation keys, and direct remote keystroke input.
     - **`Activity`** (`New` badge): chronological timeline across clipboard, notifications, files, `Drop`, and security events with category filters.
     - **`Clipboard`**: loop-free sync, concealment guard, send/receive switches, and history copy.
     - **`Notifications`**: Desktop↔Desktop mirroring, per-app `Show / Quiet / Hide` rules, across-midnight Quiet Hours, smart **OTP 2FA extractor** (excluding years/prices/order numbers; non-rebroadcast copy), and `konnext --notify` integration.
     - **`File Sharing`**: `File Shelf` drag-and-drop, hybrid consent `<= 2 GiB`, sandboxed receive dir, and verified history.
     - **`Drop`**: decentralized scratchpad/chat room (`<= 8000` chars notes & links + quick files `<= 5 MiB`), peer targeting, `Uuid` dedup, and tombstone deletion.
     - **`General`**: `Auto / GNOME Adwaita / KDE Breeze / Windows 11 Fluent / macOS HIG`, `System / Light / Dark`, Subtle Glass, tray close behavior, device identity, and **`Modules`** visibility toggles.
     - **`About`**: 5-section layout (`Hero`, `Updates` live TLS GitHub Releases `Check now` + `Check automatically`, `Project & Logs` with `Open log folder`, `Editions` Standard vs Professional `konnextd`, and `This computer`).
- **Phase 2 (`feat/phase-2-media-virtual`):**
  - `Mirroring` (receive screen + laser pointer/pen overlay), `Share screen` (extended displays + up to 10 virtual displays), `Apps` (remote app windows + Move Windows).
  - `File Sharing › Konnext Drive & Shared Folders` (up to 10 folders, `{ device_id: counter }` version vectors + BLAKE3 hash, conflict copies `name (conflict from Device YYYY-MM-DD HHMM).ext`, deletions never beat edits, OS Trash instead of `unlink`).
  - `Mount` (WebDAV/SFTP/FUSE), `Audio` (bidirectional sound/mic + per-app mixer + MPRIS Now Playing), `Camera & Controller` (`New` badge: camera, virtual camera, gamepad sharing), and remote `Terminal`.
- **Phase 3 (`feat/phase-3-mobile-slint`):**
  - `konnext-mobile` (`slint 1.19` Material 3 + Cupertino) & `konnext-tv` (D-pad), Desktop Phone pages (`Messages` SMS/RCS, `Calls` + incoming call popup & media auto-pause, `Photos` + camera-roll backup, `Phone Files`).
  - Kotlin/JNI Android bridge (notification listener, screen mirror, accessibility KVM, camera/mic, USB ADB + PhoneNet tethering, phone-to-phone peer mode, biometrics) + Swift/UniFFI iOS bridge (ANCS, ReplayKit, Files, biometrics), plus F-Droid reproducible build.
- **Phase 4 (`feat/phase-4-mesh-pro-extras`):**
  - `Multi-device` (`Mesh` up to 10 peers, `(origin, seq)` pooled clipboard/notification dedup, Share Screen Map, Who Shares What matrix, Mesh Managers power/WoL).
  - `Deck` (custom macro pads), `ReZume` (AT-SPI/UIA/AppleEvents browser tab/YouTube timestamp/document handoff with Preview, Live WebDAV Edit, and Window Chooser).
  - `Login & admin` / `Login & UAC` (`konnextd` Off/Simple/System-wide for Winlogon/UAC & Linux polkit/`uinput`/greeter), `Phone unlock` (Proximity Lock + Biometric), `AirPlay & SMB`, `Konnext iPhone` (built-in Apple ID IPA signer + USB/DDI), and optional `konnext-compat-twindesk` v3.3 adapter.
- **Phase 5 (`feat/phase-5-release-distribution`):** End-to-end release automation across GitHub Releases, OBS, COPR, F-Droid, Flatpak/Flathub linter, AppImage, `.deb`, `.rpm`, `.msi`, `.dmg`, `.tar.gz`, Homebrew cask, and AltStore source JSON.
