# Konnext — Master Architecture & Phased Plan

**Current Status:** Phase 1 (`feat/phase-1-desktop-core`) complete & verified (`konnext-proto`, `konnext-net`, `konnext-platform`, `konnext-core`, `konnext-desktop` with native KDE/GNOME/Windows/macOS `iced 0.14` UI); ready for Phase 2 (`feat/phase-2-media-virtual`).

---

## Locked Product & Architecture Decisions

| Decision | Choice | Rationale |
|---|---|---|
| **App ID / Binary / Daemon** | `org.konnext.Konnext`, `konnext`, `konnextd` | Clean open-source reverse-DNS ID for Flatpak, F-Droid, D-Bus, and OS Keyring. |
| **GitHub Repository** | `aka-0x4C3DD/konnext` (public) | Enables GitHub Actions CI/CD, Releases, OBS, COPR, and F-Droid builds. |
| **License** | `GPL-3.0-or-later` | Aligns with `slint` (`GPL-3.0-only` for mobile binaries), F-Droid, and TwinDesk v3.3. |
| **MSRV & Rust Edition** | Rust `1.95`, Edition `2024` | Floor required by `iced 0.14` (`1.88`) + `slint 1.19` (`1.95`). |
| **Desktop UI** | `iced 0.14` | Single GPU-accelerated Rust UI adapting at runtime to KDE Breeze, GNOME Adwaita, Windows 11 Fluent 2 (+ Mica), and macOS HIG (+ Vibrancy). |
| **Mobile & TV UI** | `slint 1.19` | Android 10+ (`material`), Android TV (D-pad), iOS / iPadOS 16+ (`cupertino`) with Kotlin/JNI and Swift/UniFFI OS bridges. |
| **Protocol** | Konnext-first QUIC (`47900`) + mDNS/LAN (`47901`) | Mutual TLS with pinned Ed25519 certs, SPAKE2 + 6-digit SAS pairing, unreliable datagrams for zero-HoL KVM/gamepad, parallel BLAKE3 streams for files, `PeerTransport` trait seam for Phase 4 optional TwinDesk v3.3 interop. |
| **Testing Policy** | **Zero mocks — real implementations only** | Every automated test runs real crypto, real loopback QUIC/mDNS, real filesystems, and real OS APIs (`dbus-run-session` / `xvfb-run` in CI; interactive portal consent marked `#[ignore]`). |
| **Scope vs TwinDesk v3.3** | Full 1:1 parity except TwinDesk Web | Includes Full-KVM daemon, virtual displays/camera/audio/gamepad, AirPlay + SMB host, Android TV, desktop iOS IPA signer, Mesh, ReZume, Deck, File Shelf. |
| **Phase 1 Linux KVM** | XDG Portals (`InputCapture` + `RemoteDesktop` + `reis`) + X11 (`x11rb`) | Works natively on GNOME/KDE Wayland and X11 without root; wlroots & `uinput`/`evdev` deferred to Phase 4 `konnextd`. |
| **Branch & CI Workflow** | Stacked phase branches + CI on all branches | `feat/phase-1-desktop-core` branches off `chore/phase-0-scaffold` (`main` untouched until PR requested); GitHub Actions CI runs on every pushed branch. |
| **Pairing Default Grants** | `CapabilitySet::default_desk()` (`Kvm`, `Clipboard`, `Files`) pre-checked | Pairing consent dialog shows explicit capability checkboxes with everyday desk basics pre-checked and sensitive ones (`Screen`, `Audio`, `Camera`, `Power`, `Unlock`) unchecked. |
| **Desktop Close & Tray** | Hide to tray when tray host exists; else quit cleanly | Hides on close when `org.kde.StatusNotifierWatcher` / Win32 / macOS StatusBar is available (using XDG Background Portal + single-instance window raise), and quits cleanly if no tray host exists; configurable in `General`. |
| **Incoming File Consent** | Hybrid: per-peer auto-accept + `2 GiB` cap | Per-peer `"Auto-accept files"` toggle: prompts `Accept / Decline` when off; auto-saves into sandboxed `~/Downloads/Konnext` up to configurable cap (`2 GiB` default, prompting above cap) with atomic `.part` + BLAKE3 verify, OS notification, and File Shelf entry when on. |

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
        KC["konnext-core\nPairing Store, Edge Map, Clipboard Sync,\nFile Shelf, Mesh Graph, ReZume, Deck"]
        KN["konnext-net\nQUIC (quinn+rustls), mDNS-SD,\nDatagram Lane, Parallel BLAKE3 Streams"]
        KP["konnext-proto\nEd25519 Identity, SPAKE2/SAS, ACLs,\nPostcard Messages, PeerTransport Trait"]
        TW["konnext-compat-twindesk\nOptional TwinDesk v3.3 Adapter\n(Phase 4)"]
    end

    subgraph Platform["Platform Abstraction & OS Bridges"]
        PL["konnext-platform\nOS Traits + Live Desktop/Headless Backends"]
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

- **Phase 0 (`chore/phase-0-scaffold` — Complete):** Git/GitHub setup, `GEMINI.md`, `docs/plan.md`, `docs/security/threat-model.md`, `design/README.md` (with WCAG AA verified tokens), `Cargo.toml` workspace, `konnext-proto` ACLs, `konnext-desktop` CLI shell, CI workflows, and Linux/Windows/macOS/F-Droid packaging skeletons.
- **Phase 1 (`feat/phase-1-desktop-core` — Complete):** Desktop↔Desktop core — Ed25519 + OS Keyring identity, SPAKE2 + 6-digit SAS + QR pairing, QUIC mTLS + datagram KVM lane + parallel BLAKE3 files, mDNS/LAN discovery, Wayland XDG Portals (`ashpd`/`reis`) + X11 (`x11rb`) + Win32 + macOS CG backends, 2D monitor map + cursor portals + jump hotkeys, sensitive-guarded clipboard sync, File Shelf, and `iced 0.14` native-feel UI (`KDE Breeze`, `GNOME Adwaita`, `Windows Fluent`, `macOS HIG`) + tray + `Ctrl/Cmd+K` search.
- **Phase 2 (`feat/phase-2-media-virtual`):** Screen share/receive & extended displays, up to 10 virtual displays, remote app windows, bidirectional audio/mic routing, camera + virtual camera, gamepad sharing, shared folders, and remote terminal.
- **Phase 3 (`feat/phase-3-mobile-slint`):** `konnext-mobile` (`slint 1.19` Material 3 + Cupertino) & `konnext-tv`, Kotlin/JNI Android bridge (calls, SMS/RCS, notifications, screen mirror, accessibility KVM, camera/mic, photos/mount, USB ADB + PhoneNet tethering, Deck, biometrics), Swift/UniFFI iOS bridge, phone-to-phone links, F-Droid reproducible build.
- **Phase 4 (`feat/phase-4-mesh-pro-extras`):** Decentralized Mesh (unified monitor & screen-share maps, Mesh Managers power actions, Wake-on-LAN, Proximity Lock), ReZume, Deck, `konnextd` Full-KVM login/UAC daemon + biometric phone unlock, AirPlay receiver + SMB share host, built-in desktop iOS IPA signer, and optional `konnext-compat-twindesk` v3.3 adapter.
- **Phase 5 (`feat/phase-5-release-distribution`):** End-to-end release automation across GitHub Releases, OBS, COPR, F-Droid, Flathub linter, Homebrew cask, and AltStore source JSON.
