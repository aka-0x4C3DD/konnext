# Konnext Run Journal

## 2026-12-03 — Phase 0: Workspace, Docs, Security/Design Specs, CI/CD & Packaging (`chore/phase-0-scaffold`)

- **Before:** Non-git workspace directory containing only `GEMINI.md` and no crates, docs, CI workflows, or packaging files.
- **During:**
  - Created public GitHub repository `aka-0x4C3DD/konnext` (GPL-3.0) via `gh`, initialized local git from `origin/main`, and branched `chore/phase-0-scaffold`.
  - Updated [GEMINI.md](../GEMINI.md) with locked product identity (`org.konnext.Konnext`, MSRV `1.95`), permanent **Zero mocks — real implementations only** rule, and task router entries for security, UI design, `context7`, and `docs/plan.md`.
  - Authored [docs/plan.md](plan.md), [docs/security/threat-model.md](security/threat-model.md) (STRIDE controls), [design/README.md](../design/README.md) (Jobs Map + GNOME Adwaita, KDE Breeze, Windows 11 Fluent 2, and macOS HIG token palettes verified `>= 4.5:1` WCAG AA contrast via `ui-design/scripts/color.py`), and `.gitignore`.
  - Scaffolded minimal Cargo workspace (`Cargo.toml`, `rustfmt.toml`, `deny.toml`, `crates/konnext-proto`, `crates/konnext-desktop`) via TDD: wrote failing tests first, verified red, implemented `Capability`/`CapabilitySet` ACLs and `konnext` CLI binary (`--version`, `--app-id`), and watched all 4 tests pass (`3` unit + `1` binary integration).
  - Added GitHub Actions workflows (`.github/workflows/ci.yml`, `.github/workflows/release.yml`) and multi-channel packaging metadata (`packaging/linux/*.desktop`, `*.metainfo.xml`, `packaging/flatpak/*.yml`, `packaging/rpm/konnext.spec`, `packaging/obs/_service`, `packaging/windows/main.wxs`, `packaging/macos/Info.plist`, `packaging/fdroid/*.yml`).
  - Verified all gates locally: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo +1.95 check --workspace --all-targets`, `cargo deny check`, `desktop-file-validate`, and `appstreamcli validate --no-net`.
- **End:** All Phase 0 quality and packaging metadata gates pass cleanly on `chore/phase-0-scaffold`; ready to push `chore/phase-0-scaffold` to `origin` and begin Phase 1 (`feat/phase-1-desktop-core`).

## 2026-12-03 — Phase 0 Follow-up: Persist Phase 1 Grill-Me Decisions & Branch CI

- **Before:** `chore/phase-0-scaffold` (`3fae0e7`) had CI triggering only on `main`/PRs and lacked the 4 Phase 1 pairing/tray/file-consent UX & workflow defaults resolved in the follow-up `/grill-me`.
- **During:**
  - Updated `.github/workflows/ci.yml` to run on all pushed branches (`on: push / pull_request / workflow_dispatch`).
  - Persisted stacked branch/CI workflow, pairing consent defaults (`Kvm | Clipboard | Files` pre-checked; sensitive caps opt-in), tray hide-on-close when tray host exists, and hybrid per-peer auto-accept + `2 GiB` cap in [docs/plan.md](plan.md) and [docs/security/threat-model.md](security/threat-model.md).
  - Added `CapabilitySet::default_desk()` in `crates/konnext-proto/src/lib.rs` via TDD (`default_desk_grants_only_everyday_capabilities`: red on missing symbol, green after implementation).
  - Verified all gates (`fmt`, `clippy -D warnings`, `cargo test --workspace` with 5 passing tests, `cargo +1.95 check`, `cargo deny check`, `desktop-file-validate`, `appstreamcli validate --no-net`).
- **End:** All gates green on `chore/phase-0-scaffold`; pushed to `origin` and verified GitHub Actions CI triggered.

## 2026-12-03 — Phase 1: Desktop↔Desktop Core (`feat/phase-1-desktop-core`)

- **Before:** Phase 0 scaffold (`26316b3`) had `konnext-proto` capability ACLs (`4` unit tests) and the minimal `konnext-desktop` CLI `--version`/`--app-id` shell (`1` integration test), with no transport, platform adapters, core engine, or GUI.
- **During:**
  - **Milestone 1.1 (`konnext-proto`, `0aaa362`):** Implemented Ed25519 X.509 identity (`DeviceIdentity`, pinned SHA-256 cert verifier), SPAKE2 + 6-digit SAS + expiring `konnext://pair` QR payload (`spake2`), postcard wire frames (`ControlMessage`, `KvmReliableEvent`, `KvmDatagram`, 16 MiB frame limit), and the `PeerTransport` trait seam; verified with 8 tests (`4` unit + `4` `proto_tdd`).
  - **Milestone 1.2 (`konnext-net`, `dba3b92`):** Implemented `NetGuard` LAN/CGNAT/Tailscale CIDR scoping and pairing backoff, `QuietLinkMonitor`, mDNS-SD (`_konnext._udp.local.`) discovery + UDP beacons, parallel QUIC streams + atomic `.part` BLAKE3 file transfers with anti-traversal/symlink containment, and `QuinnPeerTransport` (`quinn` mTLS + `Hello`/`Welcome` handshake + datagram lane); verified with 5 real loopback/LAN tests (`net_tdd`).
  - **Milestone 1.3 (`konnext-platform`, `f9e1123`):** Implemented `IdentityKeystore` (OS keyring with `0600` PEM fallback), `detect_desktop_theme` + `parse_kdeglobals`, `PlatformClipboard` with concealed-MIME password-manager guard, X11/Wayland XDG `InputCapture`+`reis`/Win32/macOS KVM backends + `connect_default_injector()`, `ksni` SNI tray + notifications, and `SingleInstanceGuard` Unix socket raise; verified with 5 real tests + 1 `#[ignore]` interactive desktop portal test (`platform_tdd`).
  - **Milestone 1.4 (`konnext-core`, `e346ccc`):** Implemented atomic TOML config + peer ACL store (`Store`), 2D `LayoutMap` edge crossings + cursor portals + edge-return/modifier release, loop-free `ClipboardSync`, `FileShelfState` with hybrid `auto_accept_files` + `2 GiB` cap, and `KonnextEngine`; verified with 5 real tests including full two-engine loopback QUIC pairing, clipboard sync, and verified file transfer E2E (`core_tdd`).
  - **Milestone 1.5–1.6 (`konnext-desktop` + gates):** Built the `iced 0.14` daemon UI (`overview`, `connection`, `kvm_map`, `clipboard`, `files`, `general`, `Ctrl/Cmd+K` search overlay, drag-and-drop File Shelf staging, tray close-to-hide when tray host is active), verified all 8 native palettes (`GnomeAdwaita`, `KdeBreeze`, `WindowsFluent`, `MacOsHig` × Light/Dark) pass WCAG AA (`theme_contrast`), updated `deny.toml` (`BSD-2-Clause`, `CC0-1.0`, `NCSA`) and Linux CI/release system headers (`pkg-config`, `libdbus-1-dev`), and hardened cross-OS clippy pedantic lints.
- **End:** Re-verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (`26` passed, `0` failed, `1` `#[ignore]` interactive portal test), `cargo +1.95 check --workspace --all-targets`, `cargo deny check`, `desktop-file-validate`, `appstreamcli validate --no-net`, and a 3s live GNOME Wayland `konnext` smoke run (`rc=143`, clean exit on timeout); committed and pushed `feat/phase-1-desktop-core` to `origin`.
