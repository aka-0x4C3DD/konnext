# Contributing to Konnext

Thank you for contributing to **Konnext** (`org.konnext.Konnext`, `aka-0x4C3DD/konnext`, `GPL-3.0-or-later`). Both human contributors and AI coding agents follow the same strict engineering, testing, and security standards.

Before participating, please review the [Code of Conduct](CODE_OF_CONDUCT.md) and [Security Policy](SECURITY.md). If you are an AI agent (or driving one), read [AGENTS.md](AGENTS.md) and [GEMINI.md](GEMINI.md) first.

---

## 1. Toolchain & System Dependencies

Konnext uses **Rust Edition `2024`** with a minimum supported toolchain floor of **Rust `1.100`** (`stable` via `rustup`). Always pin and track latest stable dependencies (`cargo info` / `cargo update`) rather than stale versions.

### Linux

Install the canonical Debian/Ubuntu development headers defined in [`.github/actions/setup-linux-deps/action.yml`](.github/actions/setup-linux-deps/action.yml):

```bash
sudo apt-get update
sudo apt-get install -y \
  pkg-config libdbus-1-dev libwayland-dev libxkbcommon-dev libx11-dev \
  libxtst-dev libxi-dev libasound2-dev libudev-dev libpipewire-0.3-dev \
  libclang-dev libfontconfig1-dev xvfb dbus-x11 adb
```

Additional toolsets in [`.github/actions/setup-linux-deps/action.yml`](.github/actions/setup-linux-deps/action.yml):
- **`privileged` (Tier 2):** `dkms`, `build-essential`, `fuse3`, `v4l2loopback-dkms`, `v4l2loopback-utils`, `linux-headers-$(uname -r)`
- **`desktop-session` (Tier 3):** `pipewire`, `pipewire-pulse`, `wireplumber`, `mutter`, `xwayland`, `xdg-desktop-portal`, `xdg-desktop-portal-gnome`, `xdg-desktop-portal-gtk`, `at-spi2-core`, `gir1.2-atspi-2.0`, `python3-gi`
- **`release` / `packaging-lint`:** `desktop-file-utils`, `appstream`, `shellcheck`, `libxml2-utils`, `rpm`, `python3-yaml`, `fuse3`, `libfuse2t64`

### Windows & macOS

- **Windows:** Rust `stable` (`x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc`), MSVC build tools, and Windows 10/11 SDK.
- **macOS:** Rust `stable` (`aarch64-apple-darwin` / `x86_64-apple-darwin`) and Xcode Command Line Tools (`13.0+` deployment target for release bundles).

### Android (`mobile/android`)

Requirements: JDK 21, Android SDK (`compileSdk 35`, `minSdk 29`, `targetSdk 35`), Android NDK, and `cargo-ndk` `4.1.2`:

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install --locked cargo-ndk --version 4.1.2

cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
  -o mobile/android/app/src/main/jniLibs \
  build --release -p konnext-mobile-bridge --features proto-wire
```

Run Android Gradle unit tests, lint, and APKs across all three flavors (`standard` F-Droid pure-FOSS, `full`, and `tv`):

```bash
cd mobile/android
./gradlew --no-daemon \
  testStandardDebugUnitTest testFullDebugUnitTest testTvDebugUnitTest \
  lintStandardDebug lintFullDebug lintTvDebug \
  assembleStandardDebug assembleFullDebug assembleTvDebug
```

Validate the F-Droid recipe and `standard` APK permission boundaries:

```bash
./scripts/ci/validate-fdroid.sh packaging/fdroid/org.konnext.Konnext.yml
```

### iOS / iPadOS (`mobile/ios`)

On macOS with Xcode installed:

```bash
rustup target add aarch64-apple-ios-sim aarch64-apple-ios
cargo build -p konnext-mobile-bridge -p konnext-mobile --target aarch64-apple-ios-sim
cargo build -p konnext-mobile-bridge

mkdir -p mobile/ios/Sources/KonnextMobileBridgeFFI/include mobile/ios/Sources/KonnextMobileBridge
cargo run -p konnext-mobile-bridge --bin uniffi-bindgen --features bindgen-cli -- \
  generate --library target/debug/libkonnext_mobile_bridge.dylib \
  --language swift --out-dir mobile/ios/Sources/KonnextMobileBridge
mv mobile/ios/Sources/KonnextMobileBridge/konnext_mobile_bridgeFFI.h \
  mobile/ios/Sources/KonnextMobileBridgeFFI/include/konnext_mobile_bridgeFFI.h
mv mobile/ios/Sources/KonnextMobileBridge/konnext_mobile_bridgeFFI.modulemap \
  mobile/ios/Sources/KonnextMobileBridgeFFI/include/module.modulemap

cd mobile/ios && KONNEXT_RUST_LIB_DIR="$(pwd)/../../target/debug" swift test
```

---

## 2. Four Real CI Tiers

Every tier in [`.github/workflows/ci.yml`](.github/workflows/ci.yml) and [`.github/workflows/hil.yml`](.github/workflows/hil.yml) is a mandatory merge and release gate. Environment-gated tests compile under Cargo features in `crates/konnext-platform/Cargo.toml` and never use `#[ignore]`.

| Tier | Command | Requirements & Real Coverage |
|---|---|---|
| **Tier 1 (Standard CI)** | **Linux:** `xvfb-run -a dbus-run-session -- cargo test --workspace`<br>**Windows / macOS:** `cargo test --workspace` | Loopback QUIC/TLS, WebDAV/SFTP, PTY, path sandboxes + OS Trash, D-Bus, single-instance IPC, Slint UI tests, PhoneNet & USB ADB framing |
| **Tier 2 (Privileged)** | `xvfb-run -a dbus-run-session -- cargo test --workspace --features konnext-platform/tier-privileged` | Linux with `sudo`/root, loaded `fuse`, `uinput`, and `v4l2loopback` (`exclusive_caps=1`), `/etc/fuse.conf` `user_allow_other` |
| **Tier 3 (Desktop Session)** | `./scripts/ci/run-desktop-session-tests.sh` | Isolated headless GNOME Wayland (`mutter`), PipeWire, WirePlumber, AT-SPI consent, XDG portals, and `Xwayland`; runs `tier-desktop-session` incl. `live_wayland_input_capture_portal_opens_eis` |
| **Tier 4 (HIL)** | `dbus-run-session -- cargo test --workspace --features konnext-platform/tier-hil` | Physical camera, microphone, display, and attached Android/iOS USB devices; fails loudly with `BLOCKED / NOT EXECUTED` when hardware is absent |

Static, license, and packaging gates (must pass with zero warnings):

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo deny check
desktop-file-validate packaging/linux/org.konnext.Konnext.desktop
appstreamcli validate --no-net packaging/linux/org.konnext.Konnext.metainfo.xml
shellcheck scripts/ci/*.sh
./scripts/ci/validate-fdroid.sh packaging/fdroid/org.konnext.Konnext.yml
```

---

## 3. Coding Standards, TDD & Design Rules

- **Strict TDD with real backends:** Write a failing real unit or integration test first, confirm red, then implement.
- **Zero mocks, zero `#[ignore]`, zero `shortcut:`, zero `|| true`:** Never introduce mock structs, fake OS trait backends, `MOCK_BACKEND` toggles, `#[ignore]` attributes (`grep -rn "#\[ignore" crates/ mobile/` must return empty), unresolved `shortcut:` comments, or error-masking `|| true` in scripts/workflows.
- **Security & Capability Gates:** Verify every change affecting crypto, pairing, IPC, files, `PhoneNet`, `adb`, or diagnostic exports against [docs/security/threat-model.md](docs/security/threat-model.md). Keep `unsafe_op_in_unsafe_fn = "deny"` and pedantic Clippy clean.
- **7-Locale `i18n` & Design Tokens:** Keep all 7 locales (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`) synchronized across `konnext-core`, `konnext-mobile`, and `konnext-tv` with `+35%` text-expansion headroom. Follow [design/README.md](design/README.md) OS tokens (no hardcoded ad-hoc colors) and maintain WCAG AA contrast (`>= 4.5:1`) verified by `theme_contrast` tests.

---

## 4. Reporting Bugs & Feature Feedback

- **In-App Workflow (Recommended):** Desktop (`Debug` and `About` pages), Mobile (`konnext-mobile` Settings), and TV (`konnext-tv` Settings) offer **Report Bug** and **Send Feedback** actions that build redacted, pre-filled `https://github.com/aka-0x4C3DD/konnext/issues/new` URLs using [`.github/ISSUE_TEMPLATE/bug_report.yml`](.github/ISSUE_TEMPLATE/bug_report.yml) or [`.github/ISSUE_TEMPLATE/feature_request.yml`](.github/ISSUE_TEMPLATE/feature_request.yml). No GitHub API tokens or automatic remote uploads are used.
- **Redacted Diagnostic Bundles:** To attach verbose diagnostics, enable the opt-in consent toggle (`user_consented`, off by default) and run **Export Redacted Bundle**, which writes `konnext-diagnostics-redacted.txt` (`0600` on Unix) after scrubbing keys, PEM blocks, tokens, `konnext://pair?...` URIs, SAS/OTP codes, user home paths, MACs, emails, and SMS/call metadata.
- **Never attach raw logs:** Do **not** paste or upload unredacted `<config_dir>/logs/konnext.log` or `konnext.log.1` files to GitHub issues.
- **Security Issues:** Report vulnerabilities privately per [SECURITY.md](SECURITY.md) — never as public GitHub issues.

---

## 5. Git & Pull Request Workflow

1. Branch off the active stacked development branch — **never commit or push directly to `main`**.
2. Use **Conventional Commits** via heredoc (`git commit -F -`, never `-m "..."` with backticks):

   ```bash
   git commit -F - <<'EOF'
   feat(core): enforce consent gate on diagnostic bundle export
   EOF
   ```

3. Update [docs/plan.md](docs/plan.md) when milestone status changes and append a **Before / During / End** entry to [docs/journal.md](docs/journal.md).
4. Push your topic branch and verify remote CI (`gh run watch --exit-status`) is green across Linux, Windows, macOS, Android, and iOS before requesting review with [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md).
