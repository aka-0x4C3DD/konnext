# Konnext CI/CD Failure Investigation & Resolution Specification

- **Repository:** `aka-0x4C3DD/konnext` (`GPL-3.0-or-later`, Rust Edition `2024`, Rust floor `1.100`)
- **Investigation Baseline:** `feat/phase-3-mobile-slint` (`f228b3c8642536c991d15922088fecc7dccfb91d`), `main` (`f94d464c8f46ea699d7760f8cd385c7bd1b2962c`, untouched `Initial commit`)
- **Latest Inspected CI Run:** `#20` / `47464056705` (`2026-12-05T01:52:03Z` -> `02:06:36Z`, `success`)
- **Scope:** Investigation and `/swarm` implementation specification only. No workflow, script, packaging, or Rust source files are modified by this spec commit.

---

## 1. Baseline & Standing Rules Compliance Matrix

### 1.1 Repository & Actions Baseline (`2026-12-05`)

| Dimension | Verified Baseline | Evidence / Command |
|---|---|---|
| `main` branch | `f94d464c8f46ea699d7760f8cd385c7bd1b2962c` (`Initial commit`, `LICENSE` only) | `git rev-parse main` |
| Active topic `HEAD` | `feat/phase-3-mobile-slint` @ `f228b3c8642536c991d15922088fecc7dccfb91d` | `git rev-parse HEAD` |
| GitHub Actions history | `20` total runs (`6` `success`, `11` `failure`, `3` `cancelled`), all intact | `gh run list -R aka-0x4C3DD/konnext --limit 25` |
| Repo Actions Variables | `total_count: 0` (`KONNEXT_HIL_RUNNER_AVAILABLE` unset) | `gh api repos/aka-0x4C3DD/konnext/actions/variables` |
| Git tags | None (`empty`) | `git tag -l` |
| Toolchain | `rustc 1.100.1`, `cargo 1.100.1`, `Cargo.toml:17` `rust-version = "1.100"` | `rustc --version`, `Cargo.toml:15-17` |
| Icon / image assets | `0` `.png`/`.svg`/`.ico`/`.icns` files in repo (`ic_tile.xml` vector only on Android) | `find . -maxdepth 4 \( -name "*.png" -o -name "*.svg" -o -name "*.ico" -o -name "*.icns" \)` |

### 1.2 `GEMINI.md` Standing Rules Compliance Audit

| Standing Rule | Current Status | Findings & Required Action |
|---|---|---|
| Zero `#[ignore]` tests | **PASS** | `grep -rn "#\[ignore" crates/ mobile/` is empty (`0` matches). |
| Zero `shortcut:` stubs | **PASS** | `grep -rn "shortcut:" crates/ scripts/ packaging/ .github/` is empty (`0` matches). |
| Zero mocks / fake backends | **PASS** | No `MOCK_BACKEND` or fake OS trait backends (`dav_server::fakels::FakeLs` is upstream non-locking trait impl alongside real `SandboxDavFs`; `mock_elapsed_time` is Slint's test clock advance). |
| Zero silent masking (`\|\| true`, `return Ok(())`) | **FAIL** | `release.yml` lines **55, 94, 150, 153** mask packaging/install failures with `\|\| true`. (`ci.yml:159,165` `\|\| true` are diagnostic-only inside failure branches that immediately `exit 1`.) |
| Latest stable Rust (`1.100`) & crates | **PARTIAL** | `Cargo.toml:17` pins `1.100`; **`Cargo.toml:63` pins `russh = "0.65"` while `0.66.0` is latest stable** (`rcgen` `0.14.11` patch available under `0.14`). |
| Latest stable GitHub Actions | **PASS (minor gaps)** | `@v7` (`checkout`, `upload-artifact`), `@v6` (`cache`, `setup-java`), `@v8` (`download-artifact`), `@v3` (`softprops/action-gh-release`), `@v4` (`setup-android`), `@v2` (`rust-cache`, `cargo-deny-action`). Flatpak container uses `:freedesktop-24.08` (`:freedesktop-25.08` available); `actionlint` (`v1.7.12`) & `taiki-e/install-action` (`v2.90.14`) are unused. |
| 4-Tier Real CI (`Tier 4` fails `BLOCKED / NOT EXECUTED` when HW absent) | **FAIL** | `ci.yml:204` skips `hil` via `if: vars.KONNEXT_HIL_RUNNER_AVAILABLE == 'true'`, causing run `47464056705` to pass despite `Tier 4` being `skipped`; `release.yml:22-24` invokes `hil.yml` (`[self-hosted, linux, hil]`) unconditionally and queues indefinitely without a HIL runner. |

---

## 2. Log-Verified Root Cause Analysis: All 14 Failed/Cancelled Runs + `47464056705`

### 2.1 Complete 20-Run History Summary

*(Note: `main` at `f94d464` contains only `LICENSE`. "Fixed" below means resolved on the stacked phase branches culminating in `feat/phase-3-mobile-slint` @ `f228b3c`; none of these fixes are on `main` yet.)*

| Run ID | Created (UTC) | Branch | SHA | Conclusion | Root Cause Summary | Status @ `f228b3c` |
|---|---|---|---|---|---|---|
| `47464056705` | `2026-12-05T01:52:03Z` | `feat/phase-3-mobile-slint` | `f228b3c` | `success` | 14 jobs green; 3 `macos-latest` (`macos-26-arm64`) capacity `notice` annotations; `Tier 4` `skipped` (`145496331584`) | **Active structural defects** |
| `47462237273` | `2026-12-05T01:34:47Z` | `feat/phase-3-mobile-slint` | `a75690d` | `failure` | Missing `libfontconfig1-dev` (4 Ubuntu jobs); Mac `#[cfg]` unused imports; Win `EngineCommand` `large_enum_variant` & `Path` separator; Android `minSdk 26` vs API 28; Tier 3 WirePlumber startup race | **Fixed** in `f228b3c` |
| `47265209067` | `2026-12-04T04:15:23Z` | `feat/phase-2.5-desktop-deep-parity` | `930c408` | `success` | Phase 2.5 green baseline | Historical green |
| `47262744996` | `2026-12-04T03:55:35Z` | `feat/phase-2.5-desktop-deep-parity` | `4e85101` | `failure` | Win Clippy `single_match_else`; macOS PTY `stty size` prompt race (`24 80` before resize) | **Fixed** in `930c408` |
| `47260797405` | `2026-12-04T03:39:23Z` | `feat/phase-2.5-desktop-deep-parity` | `c78b725` | `failure` | Mac Clippy `map_unwrap_or`; Win Clippy `borrow_as_ptr`; Win MFT software `SYNCMFT` buffering vs hardware MFT | **Fixed** in `4e85101` / `930c408` |
| `47258986720` | `2026-12-04T03:24:51Z` | `feat/phase-2.5-desktop-deep-parity` | `a164d02` | `cancelled` | Mac `E0382` moved `status.detail` & `unused_async`; Win `E0282` closure type; Linux `DriveSyncPeer` silent drop race; Tier 3 cancelled by concurrency push `c78b725` | **Fixed** in `c78b725` |
| `47257283686` | `2026-12-04T03:11:22Z` | `feat/phase-2.5-desktop-deep-parity` | `f0efb46` | `failure` | Win `!Send` COM pointers across `.await`; Mac `!Send` `AnyObject` across `.await`; 12 Win/Mac Clippy pedantic lints | **Fixed** in `a164d02` |
| `47254541057` | `2026-12-04T02:49:26Z` | `feat/phase-2.5-desktop-deep-parity` | `40445d7` | `failure` | Win `windows 0.101` `HSTRING` `Display` + unused imports; Mac missing `libc` + `objc2-core-media` feature + unused import | **Fixed** in `f0efb46` |
| `47194517993` | `2026-12-03T20:18:25Z` | `feat/phase-2-media-virtual` | `4d932fe` | `success` | Phase 2 green baseline | Historical green |
| `47188222472` | `2026-12-03T19:43:57Z` | `feat/phase-2-media-virtual` | `2ef29e2` | `cancelled` | `Clippy (macos-latest)` timed out acquiring runner (`902s`); `Tier 1 (macos-latest)` hung on `fe80::1` Mount bind (cancelled by user) | Hang **fixed** in `4d932fe`; Mac queue persists |
| `47167798629` | `2026-12-03T17:54:50Z` | `feat/phase-2-media-virtual` | `eb81af7` | `success` | Phase 2 intermediate green | Historical green |
| `47164676407` | `2026-12-03T17:38:20Z` | `feat/phase-2-media-virtual` | `fdba173` | `cancelled` | Mac unused variable `pid`; Tier 3 cancelled by concurrency push `eb81af7` | **Fixed** in `eb81af7` |
| `47159208024` | `2026-12-03T17:09:57Z` | `feat/phase-2-media-virtual` | `81ef25b` | `failure` | Mac/Win unused `MixerUpdateCommand`; Win ConPTY `ESC[6n` DSR stall; Xvfb `RRSetMonitor` without `RRDeleteMonitor` | **Fixed** in `fdba173` |
| `47107725990` | `2026-12-03T12:39:12Z` | `feat/phase-2-media-virtual` | `6b58c4a` | `failure` | `Test (macos-latest)` (`144257881014`) failed to acquire hosted runner after `902s` | Mac pool capacity risk persists |
| `47101831514` | `2026-12-03T12:03:19Z` | `feat/phase-1-desktop-core` | `153b747` | `success` | Phase 1 green baseline | Historical green |
| `47101027233` | `2026-12-03T11:58:23Z` | `feat/phase-1-desktop-core` | `b0ffe42` | `failure` | Win/Mac Clippy `manual_range_contains` in `tray_notify.rs:154` | **Fixed** in `153b747` |
| `47096092560` | `2026-12-03T11:27:23Z` | `feat/phase-1-desktop-core` | `c2507dc` | `failure` | Win Clippy `needless_return` in `os_open.rs:74` | **Fixed** in `b0ffe42` |
| `47095403671` | `2026-12-03T11:23:08Z` | `feat/phase-1-desktop-core` | `94222d6` | `failure` | Win `single_instance.rs` non-Unix `--notify` stub + `unused_async_trait_impl`; `os_open.rs:74` | **Fixed** in `c2507dc` / `b0ffe42` |
| `47090667530` | `2026-12-03T10:54:14Z` | `feat/phase-1-desktop-core` | `8996aae` | `failure` | Win `single_instance.rs` non-Unix `acquire` stub + `unused_async_trait_impl` | **Fixed** in `c2507dc` / `b0ffe42` |
| `47081923993` | `2026-12-03T10:01:43Z` | `chore/phase-0-scaffold` | `26316b3` | `success` | Phase 0 scaffold green baseline | Historical green |

---

### 2.2 Detailed Log-Verified Root Causes for Each Failed & Cancelled Run

1. **Run `47462237273` (`failure`, `feat/phase-3-mobile-slint`, SHA `a75690d`):**
   - `Toolchain Floor (1.100)` (`145490332866`), `Clippy (ubuntu-latest)` (`145490333031`), `Tier 2 - Privileged` (`145490333076`), `Tier 1 - Standard CI (ubuntu-latest)` (`145490333107`): `yeslogic-fontconfig-sys-6.0.2/build.rs:8:62` panicked (`pkg-config --libs --cflags fontconfig` -> `Package 'fontconfig' not found`) because Phase 3 added `slint` (`renderer-software` -> `fontconfig`) without `libfontconfig1-dev` in Ubuntu `apt-get`.
   - `Clippy (macos-latest)` (`145490332886`): `unused import: CallActionCommand` (`crates/konnext-core/tests/phase3_e2e_tdd.rs:18:5`) and `unused imports: CallStateEvent and CallState` (`crates/konnext-core/tests/phone_p3_tdd.rs:19:38`), used only inside `#[cfg(target_os = "linux")]`.
   - `Clippy (windows-latest)` (`145490333144`): `-D clippy::large-enum-variant` on `EngineCommand::SaveConfig(AppConfig)` (`crates/konnext-core/src/engine.rs:222:1`, `277`).
   - `Tier 1 - Standard CI (windows-latest)` (`145490333156`): `uniffi_ios_bridge_keychain_replaykit_ancs_and_fileprovider` panicked at `crates\konnext-mobile-bridge\tests\bridge_tdd.rs:291:5` (`canonical_dest.ends_with("Shared/report.pdf")` failed on Windows `\`).
   - `Android APKs & F-Droid Lint` (`145490333164`): `:app:lintStandardDebug` failed with `KonnextBtHidGamepad.kt:95: Error: Class requires API level 28 (current min is 26): android.bluetooth.BluetoothHidDevice [NewApi]`.
   - `Tier 3 - Desktop Session` (`145490333212`): Exited `78` (`Failure: Not supported` / `BLOCKED/NOT EXECUTED: failed to set konnext-virtual-sink as default sink`, `wireplumber.log`: `A connection to the bus can't be made`) because `pactl set-default-sink` ran once without polling WirePlumber readiness.
   - **Status:** All 6 fixed in `f228b3c`.

2. **Run `47262744996` (`failure`, `feat/phase-2.5-desktop-deep-parity`, SHA `4e85101`):**
   - `Clippy (windows-latest)` (`144805944372`): `-D clippy::single-match-else` at `crates\konnext-platform\src\video_codec\windows.rs:635:23`.
   - `Tier 1 - Standard CI (macos-latest)` (`144805944440`): `real_pty_resize_is_visible_to_the_child` timed out at `crates/konnext-platform/tests/pty_av_cam_tdd.rs:38:5` (`saw "stty size\r\n... 24 80\r\n"`) because `PtySession::resize` ran before the macOS login shell finished startup/prompt output.
   - **Status:** Fixed in `930c408` (`if let ... else` and `settle_prompt`).

3. **Run `47260797405` (`failure`, `feat/phase-2.5-desktop-deep-parity`, SHA `c78b725`):**
   - `Clippy (macos-latest)` (`144799561182`): `-D clippy::map-unwrap-or` at `crates/konnext-platform/tests/tier_hil.rs:343:21, 353:23`.
   - `Clippy (windows-latest)` (`144799561408`): `-D clippy::borrow-as-ptr` (3 errors) at `crates\konnext-net\src\wifi_direct.rs:730:56, 730:81, 742:73`.
   - `Tier 1 - Standard CI (windows-latest)` (`144799561378`): `real_openh264_video_stream_quality_and_keyframe_and_screen_revocation` panicked at `crates\konnext-core\tests\phase25_engine_tdd.rs:306:10` (`video codec: MFT encoder did not produce an immediate frame`) because `MFT_ENUM_FLAG_SYNCMFT` selected a buffering software MFT without draining.
   - **Status:** Fixed in `4e85101` / `930c408` (`MFT_ENUM_FLAG_HARDWARE` + `MFT_MESSAGE_COMMAND_DRAIN`, `.is_ok_and`, `&raw mut`).

4. **Run `47258986720` (`cancelled`, `feat/phase-2.5-desktop-deep-parity`, SHA `a164d02`):**
   - `Tier 1 (macos-latest)` (`144793444299`): `error[E0382]: borrow of moved value: status.detail` at `crates/konnext-desktop/src/state.rs:747:44`.
   - `Tier 1 (windows-latest)` (`144793444459`) & `Clippy (windows-latest)` (`144793444620`): `error[E0282]: type annotations needed` at `crates\konnext-platform\src\video_codec\windows.rs:856:21`.
   - `Clippy (macos-latest)` (`144793444558`): `-D clippy::unused-async` at `crates/konnext-core/src/debug_diag.rs:243:1` (`.await` was `#[cfg(target_os = "linux")]`).
   - `Tier 1 (ubuntu-latest)` (`144793444510`): `engine_drive_sync_peer_transfers_edits_conflicts_and_enforces_files_acl` timed out (`crates/konnext-core/tests/phase2_engine_tdd.rs:25:6`) because `engine_phase2.rs:404` dropped overlapping `DriveSyncPeer` requests without queueing a resync.
   - `Tier 3 - Desktop Session` (`144793444051`, `dur=885s`): Cancelled by `ci.yml:12-14` (`cancel-in-progress: true`) when `c78b725` was pushed (`Canceling since a higher priority waiting request for ci-CI-refs/heads/feat/phase-2.5-desktop-deep-parity exists`).
   - **Status:** Code/race defects fixed in `c78b725`.

5. **Run `47257283686` (`failure`, `feat/phase-2.5-desktop-deep-parity`, SHA `f0efb46`):**
   - `Tier 1 (windows-latest)` (`144787658901`): 4 `Send` future errors (`NonNull<c_void>` / `*mut c_void` COM pointers in Windows MFT held across `.await` at `engine_phase2.rs:717,1302` and `engine.rs:748,875,1711`).
   - `Tier 1 (macos-latest)` (`144787659024`): 2 `Send` errors (`*const UnsafeCell<()>` inside `objc2::runtime::AnyObject` / `ActiveCgDisplay` across `.await` at `engine.rs:748,861,1711`).
   - `Clippy (windows-latest)` (`144787659025`): 6 errors (`too_many_lines` at `battery_power.rs:343`, `doc_markdown` at `win_mac_drivers\windows.rs:2,233,598,759`, `manual_is_variant_and` at `880`).
   - `Clippy (macos-latest)` (`144787659062`): 6 errors (`too_many_lines` at `battery_power.rs:478`, `unused_self` at `camera_gamepad.rs:837`, `doc_markdown` + `explicit_iter_loop` at `win_mac_drivers/macos.rs:123,274,278,291`).
   - **Status:** Fixed in `a164d02` (COM-MTA `MfActor` thread, `Send`/`Sync` safety wrappers, helper splits, Clippy fixes).

6. **Run `47254541057` (`failure`, `feat/phase-2.5-desktop-deep-parity`, SHA `40445d7`):**
   - `Clippy (windows-latest)` (`144778392691`) & `Tier 1 (windows-latest)` (`144778392719`): unused `Command, Stdio` (`battery_power.rs:7:20`) and 5 `E0599: HSTRING doesn't implement std::fmt::Display` (`win_mac_drivers\windows.rs:803,814,821,828,879` on `windows 0.101`).
   - `Clippy (macos-latest)` (`144778392771`) & `Tier 1 (macos-latest)` (`144778392663`): unused `MAX_TITLE_BYTES` (`macos.rs:11:21`), 10 `E0433: cannot find module or crate libc` (`battery_power.rs`, `win_mac_drivers/macos.rs`), and `no method named formatDescription` (`macos.rs:281:32`, missing `objc2-core-media` feature on `objc2-av-foundation`).
   - **Status:** Fixed in `f0efb46`.

7. **Run `47188222472` (`cancelled`, `feat/phase-2-media-virtual`, SHA `2ef29e2`):**
   - `Clippy (macos-latest)` (`144546090592`, `steps: []`, `dur=902s`): HTTP 404 `BlobNotFound` (never started); annotation: `"The job was not acquired by Runner of type hosted even after multiple attempts"` + macOS `arm64` capacity notice.
   - `Tier 1 (macos-latest)` (`144546090483`, `q=304s`, `dur=1298s`): Hung >60s on `mount_arms_expect_offer_and_uses_peer_offered_port_instead_of_local_or_default` and cancelled by user (`@aka-0x4C3DD`), caused by `discovery::local_lan_ips` returning unscoped `fe80::1` from `lo0`.
   - **Status:** Hang fixed in `4d932fe`; Mac runner acquisition risk remains.

8. **Run `47164676407` (`cancelled`, `feat/phase-2-media-virtual`, SHA `fdba173`):**
   - `Clippy (macos-latest)` (`144461365318`): `error: unused variable: pid` at `crates/konnext-platform/tests/pty_av_cam_tdd.rs:148:9` (`pid` asserted only on Linux).
   - `Tier 3` (`144461365567`, `dur=1002s`): Cancelled by `ci.yml:12-14` when `eb81af7` pushed.
   - **Status:** Fixed in `eb81af7`.

9. **Run `47159208024` (`failure`, `feat/phase-2-media-virtual`, SHA `81ef25b`):**
   - `Clippy (macos-latest)` (`144441655284`) & `Clippy (windows-latest)` (`144441655326`): `unused import: MixerUpdateCommand` (`crates/konnext-platform/src/audio_media/mixer.rs:9:59`).
   - `Tier 1 (windows-latest)` (`144441655149`): `real_quic_terminal_session_runs_commands_resizes_and_reports_exit` timed out (`crates\konnext-core\tests\av_pty_tdd.rs:587:9`) because Windows ConPTY stalls awaiting host `ESC[<row>;<col>R` response to `ESC[6n` / `ESC[?6n` DSR queries.
   - `Tier 1 (ubuntu-latest)` (`144441655277`) & `Tier 2 - Privileged` (`144441655241`): `randr_virtual_displays_up_to_ten_then_cleanup` failed (`screen_windows_tdd.rs:364:35`, `X11Error { error_kind: Value, request_name: Some("SetMonitor") }`) because `Xvfb` Xorg 21.1 requires `RRDeleteMonitor` before replacing a virtual monitor.
   - **Status:** Fixed in `fdba173`.

10. **Run `47107725990` (`failure`, `feat/phase-2-media-virtual`, SHA `6b58c4a`):**
    - `Test (macos-latest)` (`144257881014`, `steps: []`, `dur=902s`): HTTP 404 `BlobNotFound` (never acquired runner); annotations: `"The job was not acquired by Runner of type hosted even after multiple attempts"` and `"Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."` (`Clippy (macos-latest)` `144257880922` queued `305s` before passing).
    - **Status:** External GitHub MacCloud `arm64` capacity failure; mitigation specified in §4.5.

11. **Run `47101027233` (`failure`, `feat/phase-1-desktop-core`, SHA `b0ffe42`):**
    - `Clippy (windows-latest)` (`144234516072`) & `Clippy (macos-latest)` (`144234516189`): `-D clippy::manual-range-contains` at `crates/konnext-platform/src/tray_notify.rs:154:26, 154:46`.
    - **Status:** Fixed in `153b747`.

12. **Run `47096092560` (`failure`, `feat/phase-1-desktop-core`, SHA `c2507dc`):**
    - `Clippy (windows-latest)` (`144217330375`): `-D clippy::needless-return` at `crates\konnext-platform\src\os_open.rs:74:9` (`return Ok(());`).
    - **Status:** Fixed in `b0ffe42`.

13. **Run `47095403671` (`failure`, `feat/phase-1-desktop-core`, SHA `94222d6`):**
    - `Clippy (windows-latest)` (`144214917636`): `needless_return` (`os_open.rs:74:9`) + `unused_async_trait_impl` (`single_instance.rs:82:5, 111:5`).
    - `Test (windows-latest)` (`144214917758`): `notify_flag_delivers_task_alert_to_running_instance_socket` failed (`crates\konnext-desktop\tests\cli.rs:48:5`: `CLI --notify IPC requires Unix domain socket support`).
    - **Status:** Fixed in `c2507dc` + `b0ffe42`.

14. **Run `47090667530` (`failure`, `feat/phase-1-desktop-core`, SHA `8996aae`):**
    - `Clippy (windows-latest)` (`144198432970`): `unused_async_trait_impl` (`single_instance.rs:72:5`).
    - `Test (windows-latest)` (`144198433193`): `single_instance_socket_detects_second_launch_and_delivers_raise` failed (`platform_tdd.rs:114:5`) due to non-Unix `single_instance.rs` stub returning `AcquireOutcome::Primary`.
    - **Status:** Fixed in `c2507dc` + `b0ffe42`.

---

### 2.3 Detailed Analysis of Latest Run `47464056705` (All 15 Jobs & macOS `arm64` Annotations)

- **Metadata:** Workflow `CI` | `push` | `feat/phase-3-mobile-slint` | `f228b3c` | `2026-12-05T01:52:03Z` -> `02:06:36Z` (`14m33s`) | Overall `conclusion: success`

| Job ID | Job Name | Conclusion | Queue | Duration | Annotations |
|---|---|---|---:|---:|---|
| `145496329223` | `Format` | `success` | `3.0s` | `7.0s` | `0` |
| `145496329529` | `Packaging Metadata Lint` | `success` | `3.0s` | `11.0s` | `0` |
| `145496329539` | `Cargo Deny` | `success` | `4.0s` | `49.0s` | `0` |
| `145496329615` | `Toolchain Floor (1.100)` | `success` | `4.0s` | `165.0s` | `0` |
| `145496329536` | `Clippy (ubuntu-latest)` | `success` | `4.0s` | `254.0s` | `0` |
| `145496329516` | `Clippy (windows-latest)` | `success` | `4.0s` | `471.0s` | `0` |
| `145496329541` | `Clippy (macos-latest)` | `success` | `5.0s` | `338.0s` | `1` (`notice`) |
| `145496329610` | `Tier 1 - Standard CI (ubuntu-latest)` | `success` | `4.0s` | `405.0s` | `0` |
| `145496329626` | `Tier 1 - Standard CI (windows-latest)` | `success` | `4.0s` | `868.0s` | `0` |
| `145496329583` | `Tier 1 - Standard CI (macos-latest)` | `success` | `5.0s` | `220.0s` | `1` (`notice`) |
| `145496329599` | `Tier 2 - Privileged (FUSE + v4l2loopback)` | `success` | `4.0s` | `428.0s` | `0` |
| `145496330017` | `Tier 3 - Desktop Session (Wayland + Portals + PipeWire)` | `success` | `4.0s` | `589.0s` | `0` |
| `145496329672` | `Android APKs & F-Droid Lint` | `success` | `4.0s` | `648.0s` | `0` |
| `145496329637` | `iOS Simulator & UniFFI` | `success` | `5.0s` | `327.0s` | `1` (`notice`) |
| `145496331584` | `Tier 4 - Hardware-in-the-Loop (self-hosted HIL; BLOCKED without HIL runner)` | `skipped` | `1.0s` | `0.0s` | `0` |

- **Verbatim Annotation on Check-Runs `145496329541`, `145496329583`, and `145496329637`:**
  ```json
  {
    "path": ".github",
    "start_line": 1,
    "end_line": 1,
    "annotation_level": "notice",
    "title": "",
    "message": "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."
  }
  ```
- **Two Structural Findings Revealed by `47464056705`:**
  1. **macOS `arm64` Queue Risk Amplification:** `macos-latest` provisions `macos-26-arm64` (`Cloud: MacCloud`, `Region: westus`). GitHub emits that `notice` unconditionally on `macos-arm64` jobs, and Phase 3 raised concurrent `macos-latest` allocations from **2 to 3** per push (`Clippy`, `Tier 1`, `iOS Simulator & UniFFI`). When MacCloud capacity tightens (runs `47107725990`, `47188222472`), jobs wait `300s+` or fail acquisition at `902s`.
  2. **`Tier 4` `skipped` Policy Violation (`145496331584`):** Because `vars.KONNEXT_HIL_RUNNER_AVAILABLE` is unset, `ci.yml:204` (`if: vars.KONNEXT_HIL_RUNNER_AVAILABLE == 'true'`) skipped `Tier 4`, letting run `47464056705` report `success` instead of failing with `BLOCKED / NOT EXECUTED` as mandated by `GEMINI.md`.

---

## 3. Complete File-by-File Defect Audit

### 3.1 `.github/workflows/ci.yml`
- **Lines 200–205 (`hil` silent skip):** `if: vars.KONNEXT_HIL_RUNNER_AVAILABLE == 'true'` causes `Tier 4` to skip when no HIL runner exists (`GEMINI.md` requires `BLOCKED / NOT EXECUTED` failure).
- **Lines 37–43, 59–66, 81–89, 127–139, 185–196 (5x duplicated Linux `apt-get` lists + missing `adb`):** Header duplication already caused `47462237273` (`libfontconfig1-dev` missing). `adb` (`adb` / `android-sdk-platform-tools`) is not installed before `cargo test` in `test` (Tier 1 tests currently use loopback `AdbClient::with_server_addr` in `crates/konnext-net/tests/phonenet_usb_tdd.rs:417-540`, so CLI `adb` absence is unverified in Tier 1).
- **Lines 159 & 165 (`privileged`):** `dkms status || true` and `ls -la ... || true` are inside error branches immediately followed by `exit 1` (diagnostic only, not masking).
- **Lines 219 & 223 (`android-apk` `cargo-ndk` pin mismatch):** Cache key `cargo-ndk-${{ runner.os }}-4.1.2` hardcodes `4.1.2` while `cargo install --locked cargo-ndk` omits `--version 4.1.2`.
- **Lines 266–270 (`android-apk` vs F-Droid mismatch):** `ci.yml:266` builds only `arm64-v8a` and `x86_64` with `--features proto-wire`; `packaging/fdroid/org.konnext.Konnext.yml:33-34` builds `arm64-v8a`, `armeabi-v7a`, `x86_64` and omits `--features proto-wire` (`konnext-mobile-bridge/Cargo.toml:25-38` requires `proto-wire` for Android `konnext-proto`/`konnext-net`!). Also `ci.yml:270` omits `--features proto-wire` on `x86_64-linux-android` check.
- **Lines 289–295 (`android-apk` lint/release coverage):** Runs only `lintStandardDebug` (skips `lintFullDebug`, `lintTvDebug`, `assembleStandardRelease`); `mobile/android/app/build.gradle.kts:84` disables `checkReleaseBuilds`.
- **Lines 104–119 (`packaging-lint` gaps):** `.github/actionlint.yaml` exists, but `actionlint` is never invoked; `packaging/windows/main.wxs` (XML), `packaging/rpm/konnext.spec`, and `packaging/flatpak/org.konnext.Konnext.yml` are never linted.
- **Lines 46–52, 70–76, 330–333 (`macos-latest` concurrency):** 3 concurrent `macos-latest` (`arm64`) jobs per push amplify runner acquisition risk.

### 3.2 `.github/workflows/hil.yml`
- **Line 21 (`runs-on: [self-hosted, linux, hil]`):** Linux-only — never exercises `windows_hil` (`crates/konnext-platform/tests/tier_hil.rs:172-293`) or `macos_hil` (`tier_hil.rs:295-361`); hangs in `queued` state indefinitely if invoked when no `[self-hosted, linux, hil]` runner is online.
- **Lines 22–38 (missing setup & unsafe command check):** No Linux dev headers (`pkg-config`, `libfontconfig1-dev`, `libdbus-1-dev`, `libwayland-dev`, `libxkbcommon-dev`, `libx11-dev`, `libxtst-dev`, `libxi-dev`, `libasound2-dev`, `libudev-dev`, `libpipewire-0.3-dev`, `libclang-dev`) or `adb` installation before `cargo test --workspace --features konnext-platform/tier-hil`. Line 28 checks `command -v xvfb-run` without checking `command -v dbus-run-session`, so if `xvfb-run` exists without `dbus-x11`, line 29 fails with `command not found` instead of hitting line 35 `BLOCKED/NOT EXECUTED`.

### 3.3 `.github/workflows/release.yml`
- **Lines 22–24 (`hil-gate`):** Unconditionally calls `./.github/workflows/hil.yml`; hangs forever in `queued` when no self-hosted HIL runner exists instead of failing immediately with `BLOCKED / NOT EXECUTED`.
- **Line 55 (`|| true` mask #1 + missing `libfontconfig1-dev` + unpinned tools):** `sudo apt-get install -y ... || true` silently masks apt failures AND omits `libfontconfig1-dev` (guaranteed build failure on line 59). Line 56 runs uncached, unpinned `cargo install --locked cargo-deb cargo-generate-rpm`.
- **Lines 72–76 & `crates/konnext-desktop/Cargo.toml:32-47`:** `.deb` (`[package.metadata.deb]` resolves `assets` crate-relative `../../packaging/...` and uses `depends = "$auto"`) and `.rpm` (`[package.metadata.generate-rpm]` resolves `assets` workspace-relative `packaging/...` and uses `[package.metadata.generate-rpm.requires]` + `auto-req`, not `depends`) omit desktop icon installation and runtime shared library dependencies.
- **Line 94 (`|| true` mask #2 + guaranteed AppImage failure):** `appimagetool ... || true` suppresses exit failure; because `packaging/linux/org.konnext.Konnext.desktop:7` sets `Icon=org.konnext.Konnext` and zero icons exist in the repo (`AppDir/` has no `.DirIcon` or `org.konnext.Konnext.{png,svg}`), `appimagetool` fails and `linux-*` uploads silently without `.AppImage`. Lines 87–90 fetch unverified `/download/continuous/`.
- **Lines 100–119 (`flatpak`):** Builds `x86_64` (`ubuntu-24.04`) only (no `aarch64` on `ubuntu-24.04-arm`); uses `:freedesktop-24.08` (vs `25.08`); fails offline inside `flatpak-builder` due to missing Cargo sources (`packaging/flatpak/org.konnext.Konnext.yml` §3.5).
- **Lines 120–158 (`windows` `|| true` masks #3 & #4 + `aarch64` + WiX `-arch`):**
  - Line 150: `dotnet tool install --global wix || true` masks WiX install failure.
  - Line 153: `wix build packaging/windows/main.wxs -d BinPath=$bin -o $msi || true` masks MSI build failure AND omits `-arch x64`/`-arch arm64` (needed for `ProgramFiles64Folder`).
  - Line 131 & 139: `aarch64-pc-windows-msvc` runs on `x86_64` `windows-latest` without `ilammy/msvc-dev-cmd` (`arch: x64_arm64` / `VC.Tools.ARM64`) or native `windows-11-arm`; `openh264 = "0.9.10"` (`openh264-sys2`) compiles C++ via `cc::Build` and requires ARM64 MSVC `cl.exe`/`link.exe`/CRT.
- **Lines 159–185 (`macos`):** `packaging/macos/Info.plist:22` specifies `LSMinimumSystemVersion` `13.0`, but `release.yml:171-172` omits `MACOSX_DEPLOYMENT_TARGET=13.0` (binaries link against runner macOS 15/26 SDK floor). Missing `.icns` (`CFBundleIconFile`), `lipo -archs` / `codesign --verify --strict` / `hdiutil verify`, and uses deprecated `codesign --deep`.
- **Lines 187–188 (Omitted Phase 3 mobile artifacts):** Comment defers Android (`.apk`, TV `.apk`, F-Droid) and iOS (`.xcframework` / `.ipa`) despite Phase 3 completion; `publish-release` (`line 241`) omits them.
- **Lines 190–216 (`obs-publish`):** Does not check `vars.OBS_PROJECT != ''`, leaves `_service` `revision` at `main` instead of `${GITHUB_REF_NAME}`, and never runs `osc service manualrun` (with `mode="manual"`).
- **Lines 217–238 (`copr-publish`):** Does not check `vars.COPR_PROJECT != ''`; packs `git archive` without vendored Cargo crates; passes `konnext.spec` whose hardcoded `Version: 0.1.0` breaks on any tag `!= v0.1.0`.
- **Lines 239–253 (`publish-release`):** No `SHA256SUMS` / `BLAKE3SUMS` manifest; `workflow_dispatch` lacks `dry_run` / `prerelease` controls for safe non-public verification.

### 3.4 `scripts/ci/*` & `.github/actionlint.yaml`
- `scripts/ci/run-desktop-session-tests.sh` (lines 1–217): `shellcheck`-clean; WirePlumber `wait_for` (`159-162`) fixed `47462237273`. Works cleanly in `47464056705`.
- `scripts/ci/answer-portal-consent.py` (lines 1–90): AT-SPI consent automation works cleanly in `47464056705`.
- `scripts/ci/validate-fdroid.sh` (lines 1–373): Validates YAML/schema cleanly, but does **not** enforce alignment of `Builds[*].prebuild` `--features proto-wire` / ABI list with `ci.yml`/`mobile/android/app/build.gradle.kts`.
- `.github/actionlint.yaml` (lines 1–4): Configured for `self-hosted-runner: labels: [hil]`, but `actionlint` is not installed/run in `ci.yml` `packaging-lint`.

### 3.5 `packaging/*` & `Cargo.toml`
- **`packaging/linux/org.konnext.Konnext.desktop` & `org.konnext.Konnext.metainfo.xml`:** `.desktop:7` sets `Icon=org.konnext.Konnext`, while **zero icon assets exist in the repo**. `.metainfo.xml` also lacks `<icon>`/`<screenshots>` (acceptable for CLI validation, needed for software centers/Flathub).
- **`packaging/flatpak/org.konnext.Konnext.yml` (lines 1–32):**
  1. Line 26 runs `cargo build --release --offline -p konnext-desktop` inside networkless `flatpak-builder`, but lines 30–32 only supply `- type: dir; path: ../..` with **no `cargo-sources.json` or vendored crates**.
  2. Installs no icon to `/app/share/icons/hicolor/{scalable,256x256,512x512}/apps/`.
  3. Targets `runtime-version: '24.08'` instead of `'25.08'`, lacks `CARGO_NET_OFFLINE: "true"`, and needs verification of Rust `1.100+`, `libclang.so` (because `pipewire-sys 0.10.1` and `libspa-sys 0.10.1` both invoke `bindgen 0.72.1` / `clang-sys` + `system-deps 7.0.8` at build time), and native headers (`libpipewire-0.3`, `libspa-0.2`, `libudev`, `libxtst`, `libxi`, `fontconfig`) inside the Freedesktop SDK (`--device=dri` and `--talk-name` portals already set).
  4. Built for `x86_64` only in `release.yml` (`aarch64` missing).
- **`packaging/windows/main.wxs` (lines 1–23):** Line 11 uses `<StandardDirectory Id="ProgramFiles64Folder">` which fails or mis-targets `x86` when `wix build` is invoked without `-arch x64` / `-arch arm64`. No icon (`<Icon Id="icon.ico" .../>` + `ARPPRODUCTICON`).
- **`packaging/macos/Info.plist` (lines 1–32):** Has `LSMinimumSystemVersion` `13.0` (`21-22`), missing `CFBundleIconFile` (`Konnext.icns`).
- **`packaging/rpm/konnext.spec` (lines 1–40):**
  1. Line 2 hardcodes `Version: 0.1.0` (breaks `rpmbuild -bs` in `copr-publish` and OBS builds for any tag `!= v0.1.0`).
  2. Lines 9–11 list only `cargo`, `rust >= 1.100`, `desktop-file-utils` — missing all 12 native C dependencies (`pkgconfig(dbus-1)`, `pkgconfig(wayland-client)`, `pkgconfig(xkbcommon)`, `pkgconfig(x11)`, `pkgconfig(xtst)`, `pkgconfig(xi)`, `pkgconfig(alsa)`, `pkgconfig(libudev)`, `pkgconfig(libpipewire-0.3)`, `pkgconfig(fontconfig)`, `clang-devel` / `llvm-devel`, `openssl-devel` if needed).
  3. Line 19 runs `%autosetup -n %{name}-%{version}` (extracts `Source0` only, ignoring any `Source1: vendor.tar.zst`) and line 22 runs `cargo build --release --locked -p konnext-desktop` without `--offline` or `Source1: vendor.tar.zst` + `.cargo/config.toml` (fails in offline COPR/OBS mock chroots).
  4. `%install` / `%files` omit icon files.
- **`packaging/obs/_service` (lines 1–16):** Lines 2, 9, 13 set `mode="manual"` and line 5 hardcodes `<param name="revision">main</param>`, has no `<service name="set_version" mode="manual"/>` (leaving `konnext.spec` `Version:` stuck at `0.1.0` on OBS), and uses `obs-service-cargo_vendor` (producing `vendor.tar.zst` + optional `cargo_config`), while `release.yml:210-215` never updates `revision` or runs `osc service manualrun`.
- **`packaging/fdroid/org.konnext.Konnext.yml` (lines 1–41):** Line 34 omits `--features proto-wire` (unlike `ci.yml:268`, leaving Android bridge without `konnext-proto`/`konnext-net` wire framing); line 26 references `commit: v0.1.0` (no tag exists yet); `mobile/android/app/src/main/AndroidManifest.xml:30-34` lacks `android:icon` / `mipmap-*` launcher icon.
- **`Cargo.toml:63`:** `russh = { version = "0.65", default-features = false, features = ["ring", "flate2"] }` -> **`0.66.0`** is latest stable (`crates.io` verified `2026-12-05`; `0.66.0` fixes `GHSA-x27v-4rm5-89m6` & `GHSA-x28r-6p66-v6mv`, removes `tokio/rt-multi-thread`, and feature-gates `cipher-aes-*`, `kex-dh`, `kex-ecdh`, `key-rsa`, `key-encryption` out of `default-features = false`).

---

## 4. Concrete Implementation Specification for `/swarm`

All changes below must obey `GEMINI.md`: zero mocks, zero `#[ignore]`, zero `shortcut:` stubs, zero `|| true` or silent `return Ok(())` masking, Rust `1.100`, latest stable crates & GitHub Actions (`@v7`/`@v6`/`@v8`/`@v3`).

### 4.1 Shared Linux System Dependencies Composite Action
Create `.github/actions/setup-linux-deps/action.yml`:
- Inputs: `install-tools` (`none` | `headless` | `privileged` | `desktop-session` | `release` | `hil`).
- Installs the canonical base headers in one place (never drifting again):
  `pkg-config libdbus-1-dev libwayland-dev libxkbcommon-dev libx11-dev libxtst-dev libxi-dev libasound2-dev libudev-dev libpipewire-0.3-dev libclang-dev libfontconfig1-dev`
- Optionally adds:
  - `headless` (`Tier 1` & `hil`): `xvfb dbus-x11 adb`
  - `privileged` (`Tier 2`): `xvfb dbus-x11 dkms build-essential fuse3 v4l2loopback-dkms v4l2loopback-utils "linux-headers-$(uname -r)"`
  - `desktop-session` (`Tier 3`): `dbus-daemon dbus-x11 systemd pipewire pipewire-bin pipewire-alsa pipewire-pulse pulseaudio-utils alsa-utils wireplumber mutter xwayland xdg-desktop-portal xdg-desktop-portal-gnome xdg-desktop-portal-gtk at-spi2-core gir1.2-atspi-2.0 python3-gi libegl-mesa0 libgl1-mesa-dri`
  - `release`: `rpm desktop-file-utils appstream fuse3 libfuse2t64` (note: check `libfuse2t64 || libfuse2` fallback only via explicit package resolution or `ubuntu-24.04` / `ubuntu-24.04-arm` standard repo package `libfuse2t64`, no `|| true`!)
- Consumers: `ci.yml` (`msrv`, `clippy`, `test`, `privileged`, `desktop-session`), `hil.yml`, `release.yml` (`linux`).

### 4.2 Enforce Tier 4 `BLOCKED / NOT EXECUTED` Gate (`ci.yml`, `hil.yml`, `release.yml`)
1. **In `.github/workflows/ci.yml`:** Replace lines 200–205 with two mutually exclusive jobs:
   - `hil`:
     - `if: vars.KONNEXT_HIL_RUNNER_AVAILABLE == 'true'`
     - `uses: ./.github/workflows/hil.yml`
     - `with: { os: linux }` (and optional separate `hil-windows` / `hil-macos` jobs gated by `vars.KONNEXT_HIL_WINDOWS_AVAILABLE == 'true'` / `vars.KONNEXT_HIL_MACOS_AVAILABLE == 'true'` passing `with: { os: windows }` / `with: { os: macos }`).
   - `hil-blocked`:
     - `name: Tier 4 - Hardware-in-the-Loop (BLOCKED without HIL runner)`
     - `if: vars.KONNEXT_HIL_RUNNER_AVAILABLE != 'true'`
     - `runs-on: ubuntu-latest`
     - Step fails immediately:
       ```bash
       printf 'BLOCKED / NOT EXECUTED: Tier 4 HIL requires a self-hosted runner with physical hardware (KONNEXT_HIL_RUNNER_AVAILABLE != true)\n' >&2
       exit 1
       ```
2. **In `.github/workflows/release.yml`:**
   - Replace `hil-gate` (`lines 22-24`) with two mutually exclusive gate jobs:
     - `hil-gate`: `if: vars.KONNEXT_HIL_RUNNER_AVAILABLE == 'true'`, calling `./.github/workflows/hil.yml` (`with: { os: linux }`).
     - `hil-gate-blocked`: `if: vars.KONNEXT_HIL_RUNNER_AVAILABLE != 'true' && !(github.event_name == 'workflow_dispatch' && inputs.dry_run)`, running on `ubuntu-latest` and failing immediately with `BLOCKED / NOT EXECUTED` (`exit 1`). Thus `push` tags (`refs/tags/v*`) and `workflow_dispatch` with `dry_run=false` strictly fail when no HIL runner is online, while `workflow_dispatch` with `dry_run=true` skips `hil-gate-blocked` so `gh run watch --exit-status` reflects packaging job results cleanly.
   - Downstream build/packaging jobs (`linux`, `flatpak`, `windows`, `macos`, `android-release`, `ios-release`) must declare `needs: [hil-gate, hil-gate-blocked]` and:
     ```yaml
     if: ${{ !cancelled() && (needs.hil-gate.result == 'success' || (github.event_name == 'workflow_dispatch' && inputs.dry_run && needs.hil-gate.result == 'skipped' && needs.hil-gate-blocked.result == 'skipped')) }}
     ```
     (Explicit `!cancelled()` prevents GitHub Actions' implicit `success()` from skipping packaging jobs when `hil-gate` is skipped during `dry_run=true`.)
   - Downstream publishing jobs must prepend `!cancelled() &&` (because `hil-gate-blocked` is listed in `needs:` and evaluates to `skipped` whenever `hil-gate` succeeds — without `!cancelled()`, GitHub Actions' implicit `success()` skips all three publishing jobs on every real release!), explicitly guard `!(github.event_name == 'workflow_dispatch' && inputs.dry_run)` (so even `workflow_dispatch` against a `refs/tags/v*` ref with `dry_run=true` never publishes), and explicitly check every job in `needs:`:
     - `publish-release`: `needs: [hil-gate, hil-gate-blocked, linux, flatpak, windows, macos, android-release, ios-release]` with:
       ```yaml
       if: ${{ !cancelled() && !(github.event_name == 'workflow_dispatch' && inputs.dry_run) && (startsWith(github.ref, 'refs/tags/v') || (github.event_name == 'workflow_dispatch' && !inputs.dry_run)) && needs.hil-gate.result == 'success' && (needs.hil-gate-blocked.result == 'skipped' || needs.hil-gate-blocked.result == 'success') && needs.linux.result == 'success' && needs.flatpak.result == 'success' && needs.windows.result == 'success' && needs.macos.result == 'success' && needs.android-release.result == 'success' && needs.ios-release.result == 'success' }}
       ```
     - `obs-publish`: `needs: [hil-gate, hil-gate-blocked, linux]` with:
       ```yaml
       if: ${{ !cancelled() && !(github.event_name == 'workflow_dispatch' && inputs.dry_run) && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && vars.OBS_ENABLED == 'true' && vars.OBS_PROJECT != '' && needs.hil-gate.result == 'success' && (needs.hil-gate-blocked.result == 'skipped' || needs.hil-gate-blocked.result == 'success') && needs.linux.result == 'success' }}
       ```
     - `copr-publish`: `needs: [hil-gate, hil-gate-blocked, linux]` with:
       ```yaml
       if: ${{ !cancelled() && !(github.event_name == 'workflow_dispatch' && inputs.dry_run) && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && vars.COPR_ENABLED == 'true' && vars.COPR_PROJECT != '' && needs.hil-gate.result == 'success' && (needs.hil-gate-blocked.result == 'skipped' || needs.hil-gate-blocked.result == 'success') && needs.linux.result == 'success' }}
       ```
       (Requiring `github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')` ensures `workflow_dispatch` never publishes to OBS/COPR even if manually dispatched on a tag ref.)
3. **In `.github/workflows/hil.yml`:**
   - Declare identical `inputs` (`os` string default `'linux'`, `runner_labels` string default `''`) on **both** `on.workflow_call.inputs` and `on.workflow_dispatch.inputs` (so manual `gh workflow run hil.yml` and `actionlint` never resolve `inputs.*` to empty/null), and set:
     ```yaml
     runs-on: ${{ fromJSON(inputs.runner_labels != '' && inputs.runner_labels || format('["self-hosted", "{0}", "hil"]', inputs.os)) }}
     ```
     so callers passing `with: { os: linux }` / `windows` / `macos` automatically target `["self-hosted", "<os>", "hil"]`, while a non-empty custom `runner_labels` JSON array overrides `inputs.os` when supplied.
   - Gate Linux-only setup and session checks with `if: runner.os == 'Linux'`:
     - Invoke `./.github/actions/setup-linux-deps` (`install-tools: headless`, which includes `libfontconfig1-dev` and `adb`).
     - Log `adb version` before `cargo test` so `adb` availability is explicitly recorded.
     - Require **both** `dbus-run-session` and `xvfb-run` (or Wayland display) explicitly:
       ```bash
       if ! command -v dbus-run-session >/dev/null 2>&1; then
         printf 'BLOCKED / NOT EXECUTED: dbus-run-session missing on HIL runner\n' >&2
         exit 1
       fi
       if command -v xvfb-run >/dev/null 2>&1; then
         xvfb-run -a dbus-run-session -- cargo test --workspace --features konnext-platform/tier-hil
       else
         dbus-run-session -- cargo test --workspace --features konnext-platform/tier-hil
       fi
       ```
   - Add a separate `if: runner.os != 'Linux'` step running `cargo test --workspace --features konnext-platform/tier-hil` directly on Windows/macOS HIL runners.

### 4.3 `ci.yml` Hardening, `adb`, `actionlint`, Android/F-Droid Alignment & macOS Queue Reduction
1. **Install `adb` in Tier 1 (`test`):** Already covered by `setup-linux-deps` (`install-tools: headless`) on Ubuntu; add `adb version` check. On `windows-latest`/`macos-latest`, keep `cargo test --workspace` (and optionally check `--features proto-wire` in `test` or keep in `clippy --all-features` + `android-apk`/`ios-sim`).
2. **Pin `cargo-ndk` accurately in `android-apk` (`ci.yml:216-224`):** Use `taiki-e/install-action@v2` (`tool: cargo-ndk@4.1.2`) or `cargo install --locked cargo-ndk@4.1.2` so the `actions/cache@v6` key (`cargo-ndk-${{ runner.os }}-4.1.2`) matches the installed version.
3. **Align `android-apk` ABIs, lint flavors & release checks (`ci.yml:265-299`):**
   - Add `armv7-linux-androideabi` target to `dtolnay/rust-toolchain@stable` and build `-t arm64-v8a -t armeabi-v7a -t x86_64` with `--features proto-wire`.
   - Run `cargo check -p konnext-mobile -p konnext-tv -p konnext-mobile-bridge --features proto-wire` on both `aarch64-linux-android` and `x86_64-linux-android`.
   - Expand Gradle step (`line 292`) to run `lintStandardDebug lintFullDebug lintTvDebug` and `assembleStandardRelease` (unsigned release APK smoke check, verifying `checkReleaseBuilds` or ProGuard rules don't break).
   - Align `packaging/fdroid/org.konnext.Konnext.yml:34` to include `--features proto-wire`, and extend `scripts/ci/validate-fdroid.sh` to assert `--features proto-wire` and the 3 ABIs (`arm64-v8a`, `armeabi-v7a`, `x86_64`) are present in `Builds[*].prebuild`.
4. **Expand `packaging-lint` (`ci.yml:104-119`):**
   - Install/run `rhysd/actionlint@v1.7.12` (or via `taiki-e/install-action@v2` `tool: actionlint`) reading `.github/actionlint.yaml`.
   - Validate `packaging/windows/main.wxs`, `packaging/obs/_service`, and `packaging/linux/org.konnext.Konnext.metainfo.xml` via `xmllint --noout`.
   - Validate `packaging/rpm/konnext.spec` (`rpmspec -P packaging/rpm/konnext.spec >/dev/null` via `rpm` package).
   - Validate `packaging/flatpak/org.konnext.Konnext.yml` (`flatpak-builder-lint` is **not** in Ubuntu `apt`; run `flatpak-builder-lint manifest packaging/flatpak/org.konnext.Konnext.yml` inside `ghcr.io/flathub-infra/flatpak-github-actions:freedesktop-25.08` — or install via `pipx install git+https://github.com/flathub-infra/flatpak-builder-lint.git` with `flatpak`/`appstream` — and check desktop/icon references).
   - Validate `packaging/icons/org.konnext.Konnext.{svg,ico}`, `org.konnext.Konnext-{256,512}.png`, and `Konnext.icns` existence.
5. **Reduce macOS `arm64` Queue Contention (`ci.yml:46-76, 330-333`):**
   - Merge `Clippy (macos-latest)` and `Tier 1 - Standard CI (macos-latest)` into a single `macos-ci` job (or keep Ubuntu/Windows separate and run `Clippy` + `Tier 1` sequentially inside one `macos-latest` runner, sharing `Swatinem/rust-cache@v2` and `target/`). This drops concurrent `macos-latest` (`macos-26-arm64`) allocations per CI push from **3 -> 2** (reducing MacCloud acquisition timeouts like `47107725990`/`47188222472`).

### 4.4 Application Icon Assets (`packaging/icons/` & Android Launcher)
Create genuine vector/raster icons (matching `org.konnext.Konnext` brand palette in `design/README.md`):
- `packaging/icons/org.konnext.Konnext.svg` (scalable primary vector)
- `packaging/icons/org.konnext.Konnext-256.png` and `packaging/icons/org.konnext.Konnext-512.png`
- `packaging/icons/org.konnext.Konnext.ico` (Windows multi-size 16/32/48/256 ICO)
- `packaging/icons/Konnext.icns` (macOS iconset)
- Also add Android launcher `mipmap-anydpi-v26/ic_launcher.xml` / PNGs and `android:icon="@mipmap/ic_launcher"` in `mobile/android/app/src/main/AndroidManifest.xml`.

### 4.5 Fix `release.yml` (Zero `|| true`, All Targets, Phase 3 Mobile, Checksums, Dry-Run)
1. **Remove ALL 4 `|| true` masks (`release.yml:55, 94, 150, 153`):**
   - **Line 55 (`linux`):** Replace inline apt list with `./.github/actions/setup-linux-deps` (`install-tools: release`), which includes `libfontconfig1-dev` and fails loudly on error. Install `cargo-deb@3.8.0` and `cargo-generate-rpm@0.21.1` via `taiki-e/install-action@v2` (pinned + cached).
   - **Line 94 (`Package AppImage`):** Remove `|| true`; copy `packaging/icons/org.konnext.Konnext.svg` and `-256.png` into `AppDir/org.konnext.Konnext.png` (and `AppDir/.DirIcon` + `AppDir/usr/share/icons/hicolor/scalable/apps/` + `256x256/apps/`). Pin `appimagetool` release (`1.9.1` with published SHA-256 verification: `x86_64` `ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0`, `aarch64` `f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158`) before running `appimagetool`, and assert `test -s dist/${{ env.BIN_NAME }}-linux-${{ matrix.arch }}.AppImage`.
   - **`.deb` / `.rpm` metadata (`crates/konnext-desktop/Cargo.toml:32-47`):** Respect the path-root difference when adding icon assets (`usr/share/icons/hicolor/...`) and runtime dependencies: `[package.metadata.deb]` resolves `assets` crate-relative (`../../packaging/...`) and uses `depends = "$auto"`, whereas `[package.metadata.generate-rpm]` resolves `assets` workspace-relative (`packaging/...`) and uses `[package.metadata.generate-rpm.requires]` + default `auto-req` (not `depends = "$auto"`).
   - **Lines 150 & 153 (`windows` WiX):** Remove both `|| true` occurrences. Install latest stable WiX `7.0.1` (`dotnet tool install --global wix --version 7.0.1`) and explicitly accept the WiX v7 OSMF EULA in CI (`wix eula accept wix7`, or pass `-acceptEula wix7` to `wix build`, preventing error `WIX7015` under GPL-3.0-or-later OSS builds). Pass `-arch x64` (`x86_64`) or `-arch arm64` (`aarch64`), pass `-d IconPath=packaging/icons/org.konnext.Konnext.ico`, update `packaging/windows/main.wxs` (`xmlns="http://wixtoolset.org/schemas/v4/wxs"`) with `<Icon Id="KonnextIcon" SourceFile="$(var.IconPath)" />` + `<Property Id="ARPPRODUCTICON" Value="KonnextIcon" />`, verify schema compatibility under `wix 7.0.1`, and assert `test -s $msi`.
2. **Windows `aarch64` `openh264-sys2` C++ Build (`release.yml:120-158`):**
   - Switch `aarch64-pc-windows-msvc` matrix entry to `runner: windows-11-arm` (preferred native ARM64 MSVC runner) **or** on `windows-latest` run `ilammy/msvc-dev-cmd@v1` with `arch: x64_arm64` (checking `cl.exe` ARM64 target availability) so `openh264-sys2` (`0.9.10`) C++ compilation links cleanly without missing ARM64 CRT/linker.
3. **Flatpak `x86_64` + `aarch64` + Offline Cargo + `bindgen`/`libclang` (`release.yml:100-119`, `packaging/flatpak/org.konnext.Konnext.yml`):**
   - Upgrade container image to `ghcr.io/flathub-infra/flatpak-github-actions:freedesktop-25.08` (and manifest `runtime-version: '25.08'`, verifying `org.freedesktop.Sdk.Extension.rust-stable` provides `rustc >= 1.100` — if `rust-stable` on `25.08` lags `1.100`, install/bundle rustup `1.100` or verify in CI before `flatpak-builder`).
   - Account for `pipewire-sys 0.10.1` and `libspa-sys 0.10.1` invoking `bindgen 0.72.1` (`clang-sys` -> `libclang.so`) and `system-deps 7.0.8` at build time: verify `libclang.so`, `libpipewire-0.3`, `libspa-0.2`, `libudev`, `libxtst`, `libxi`, and `fontconfig` inside `org.freedesktop.Sdk//25.08`, and add the matching `org.freedesktop.Sdk.Extension.llvm*` (e.g., `org.freedesktop.Sdk.Extension.llvm21`) + `LIBCLANG_PATH` (`/usr/lib/sdk/llvm*/lib`) / `append-path` alongside `org.freedesktop.Sdk.Extension.rust-stable` in `packaging/flatpak/org.konnext.Konnext.yml` if `libclang.so` is absent from the base SDK.
   - Parameterize `flatpak` job matrix: `x86_64` on `ubuntu-24.04` and `aarch64` on `ubuntu-24.04-arm`.
   - Solve offline Cargo inside `flatpak-builder`: either commit `packaging/flatpak/cargo-sources.json` generated via `flatpak-cargo-generator.py Cargo.lock` (referenced in `sources:` + `CARGO_NET_OFFLINE: "true"` in `build-options.env`) **or** run `cargo vendor` + `.cargo/config.toml` in CI staging directory fed to `flatpak-builder` (`cargo-sources.json` preferred for Flathub compliance).
   - Install `org.konnext.Konnext.svg` & `-256.png` into `/app/share/icons/hicolor/...` in `build-commands`, and run `flatpak-builder-lint` on manifest & `repo` inside the `freedesktop-25.08` container.
4. **macOS Universal (`release.yml:159-185`, `packaging/macos/Info.plist`):**
   - Export `MACOSX_DEPLOYMENT_TARGET=13.0` before `cargo build` on both `aarch64-apple-darwin` and `x86_64-apple-darwin`.
   - Copy `packaging/icons/Konnext.icns` into `stage/Konnext.app/Contents/Resources/Konnext.icns` and add `<key>CFBundleIconFile</key><string>Konnext</string>` to `packaging/macos/Info.plist`.
   - Sign without deprecated `--deep` (`codesign --force --sign - stage/Konnext.app`), verify `lipo -archs` contains `x86_64` and `arm64`, verify `codesign --verify --strict stage/Konnext.app`, and verify `hdiutil verify dist/konnext-macos-universal.dmg`.
5. **RPM / OBS / COPR (`packaging/rpm/konnext.spec`, `packaging/obs/_service`, `release.yml:190-238`):**
   - **`packaging/rpm/konnext.spec`:**
     - Keep plain `Version: 0.1.0` in `packaging/rpm/konnext.spec` (which `obs-service-set_version` cleanly rewrites via `r'^Version:([ \t\f\v]*)[^%\n\r]*'` to `Version: <tag_version>`). **Do NOT** replace `0.1.0` with a `%`-prefixed macro such as `Version: %{?_version}%{!?_version:0.1.0}` alongside `obs-service-set_version`: `set_version`'s `_replace_tag` regex explicitly stops before `%` (`# keep inline macros for rpm`), so combining `%`-prefixed `Version:` with `set_version` prepends the tag version before the macro (`Version: 1.2.3%{?_version}%{!?_version:0.1.0}` -> `1.2.30.1.0`), breaking `Source0`/`%autosetup`.
     - Add `Source1: vendor.tar.zst` (containing `vendor/` and `.cargo/config.toml`, plus optional `Source2: cargo_config` if generated separately by `obs-service-cargo_vendor`), extract `Source1` in `%prep` via `%autosetup -n %{name}-%{version} -a 1` (and verify/create `.cargo/config.toml` pointing `crates-io` to `vendor/` in `%prep`), and change `%build` to `cargo build --release --offline --locked -p konnext-desktop`.
     - Add all 12 native C `BuildRequires`: `pkgconfig(dbus-1)`, `pkgconfig(wayland-client)`, `pkgconfig(xkbcommon)`, `pkgconfig(x11)`, `pkgconfig(xtst)`, `pkgconfig(xi)`, `pkgconfig(alsa)`, `pkgconfig(libudev)`, `pkgconfig(libpipewire-0.3)`, `pkgconfig(fontconfig)`, `clang-devel`, `gcc-c++`, plus `appstream` for `%check` (`appstreamcli validate --no-net`).
     - Install icons under `%{_datadir}/icons/hicolor/...` and list them in `%files`.
   - **`packaging/obs/_service` & `release.yml` `obs-publish`:** Add `<service name="set_version" mode="manual"/>` to `packaging/obs/_service` (between `recompress` and `cargo_vendor`) so OBS rewrites plain `Version: 0.1.0` in `konnext.spec` to match the tag alongside `obs-service-cargo_vendor`'s `vendor.tar.zst` + `cargo_config` output (never mixing `%`-prefixed `Version:` macros with `set_version`), and update `<param name="revision">` -> `${GITHUB_REF_NAME}`. Guard `obs-publish` `if:` per §4.2.2 (`!cancelled() && !(github.event_name == 'workflow_dispatch' && inputs.dry_run) && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && vars.OBS_ENABLED == 'true' && vars.OBS_PROJECT != '' && needs.hil-gate.result == 'success' && (needs.hil-gate-blocked.result == 'skipped' || needs.hil-gate-blocked.result == 'success') && needs.linux.result == 'success'`) and run `osc service manualrun` before `osc addremove && osc ci`.
   - **`release.yml` `copr-publish`:** Guard `if:` per §4.2.2 (`!cancelled() && !(github.event_name == 'workflow_dispatch' && inputs.dry_run) && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && vars.COPR_ENABLED == 'true' && vars.COPR_PROJECT != '' && needs.hil-gate.result == 'success' && (needs.hil-gate-blocked.result == 'skipped' || needs.hil-gate-blocked.result == 'success') && needs.linux.result == 'success'`); generate `vendor.tar.zst` (packing `vendor/` + `.cargo/config.toml` from `cargo vendor --locked`) alongside `konnext-${VERSION}.tar.gz`, and rewrite `Version:` in the working spec copy via `sed -i "s/^Version:.*/Version: ${VERSION}/" packaging/rpm/konnext.spec` prior to `rpmbuild -bs`.
6. **Add Phase 3 Android & iOS Release Jobs (`release.yml:187-188`):**
   - `android-release`: builds `standard`, `full`, and `tv` APKs (`assembleStandardRelease`, `assembleFullRelease`, `assembleTvRelease` — unsigned/debug-keystore-free or CI-keystore-signed when `ANDROID_KEYSTORE_BASE64` secret exists, clearly named `-unsigned.apk` otherwise), with `arm64-v8a`, `armeabi-v7a`, `x86_64` JNI libs compiled with `--features proto-wire`, plus `./scripts/ci/validate-fdroid.sh` check.
   - `ios-release` (`macos-latest`): builds `konnext-mobile-bridge` for `aarch64-apple-ios` & `aarch64-apple-ios-sim`, packages `KonnextMobileBridge.xcframework` (`xcodebuild -create-xcframework`) + SwiftPM source bundle (and unsigned `.ipa` if Xcode project/scheme is added, else documented `KonnextMobileBridge.xcframework.zip` + `KonnextIos-swiftpm.tar.gz`).
   - Add `android-release` and `ios-release` to `publish-release` `needs:` and `if:` per §4.2.2.
7. **`publish-release` Checksums & Safe Dispatch (`release.yml:239-253`):**
   - Generate `SHA256SUMS` (and `BLAKE3SUMS`) across all downloaded `artifacts/**/*` before uploading via `softprops/action-gh-release@v3`.
   - Add `workflow_dispatch` inputs:
     - `dry_run` (`boolean`, default `true`): skips `hil-gate-blocked` (so `gh run watch --exit-status` reflects packaging job results) and runs all build/package/integrity checks without invoking `obs-publish`, `copr-publish`, or `publish-release`.
     - `prerelease` (`boolean`, default `false`): marks non-dry-run dispatched or tag releases as pre-release (`draft: true` when `workflow_dispatch` or `-` tag) so `/releases/latest` (queried by `crates/konnext-platform/src/updater.rs:15`) is never altered.
     - `test_tag` (`string`, default `''`): explicit tag name for `workflow_dispatch` non-dry-run draft pre-release tests (when HIL is online), preventing `softprops/action-gh-release@v3` from publishing under a branch name (`refs/heads/...`).
   - Add a fast-fail validation step immediately before `softprops/action-gh-release@v3` refusing to publish under a branch name when `test_tag` is omitted:
     ```yaml
     - name: Validate workflow_dispatch test_tag
       if: ${{ github.event_name == 'workflow_dispatch' && !inputs.dry_run && inputs.test_tag == '' }}
       run: |
         printf 'ERROR: workflow_dispatch with dry_run=false requires a non-empty inputs.test_tag\n' >&2
         exit 1
     ```
   - Configure `softprops/action-gh-release@v3` parameters explicitly (passing `target_commitish` as `github.sha` on `workflow_dispatch` so draft pre-releases tag the dispatched commit rather than defaulting to `main` @ `f94d464`):
     ```yaml
     tag_name: ${{ inputs.test_tag != '' && inputs.test_tag || github.ref_name }}
     target_commitish: ${{ github.event_name == 'workflow_dispatch' && github.sha || '' }}
     draft: ${{ github.event_name == 'workflow_dispatch' || contains(github.ref_name, '-') }}
     prerelease: ${{ inputs.prerelease || contains(github.ref_name, '-') }}
     generate_release_notes: true
     files: artifacts/**/*
     ```
8. **Update `Cargo.toml:63` (`russh 0.66.0` Feature Audit & `rcgen`):**
   - Bump `russh = "0.65"` -> `"0.66"` (and `rcgen` `0.14.10` -> `0.14.11` via `cargo update -w`).
   - Verified `russh 0.66.0` compatibility across `crates/konnext-net/src/mount_servers.rs` (`lines 937-943, 1519-1529`) and `crates/konnext-net/tests/mount_net_tdd.rs` (`lines 444-555`): `SftpServer` uses an Ed25519 host key (`Ed25519Keypair`) and `MethodKind::Password`, and `mount_net_tdd.rs` uses Ed25519 host-key pinning + `authenticate_password`. `russh 0.66.0` drops `tokio/rt-multi-thread` from `russh` (`Cargo.toml:46` already enables `rt-multi-thread` directly on `tokio`) and moves `cipher-aes-*`, `kex-dh`, `kex-ecdh`, `kex-mlkem*`, `key-ecdsa`, `key-mldsa`, `key-rsa`, `key-encryption`, and `hash-sha1` under default features:
     - `russh = { version = "0.66", default-features = false, features = ["ring", "flate2"] }` provides Ed25519 + Curve25519 + ChaCha20-Poly1305.
     - If broader interoperability with external `sshfs`/OpenSSH clients requiring AES-GCM/AES-CTR or NIST-P256 ECDH is desired, add `"cipher-aes-gcm"`, `"cipher-aes-ctr"`, `"kex-ecdh"` while keeping `key-rsa` disabled.
   - Verify with `cargo test -p konnext-net` (including `mount_net_tdd`), `cargo test --workspace`, and `cargo deny check`.

---

## 5. Concrete Verification Procedures (Post-`/swarm` Implementation)

### 5.1 Verify `ci.yml` (Local Static + Remote All-Runner Verification)
1. **Local pre-push checks:**
   ```bash
   actionlint -config-file .github/actionlint.yaml
   shellcheck scripts/ci/*.sh
   desktop-file-validate packaging/linux/org.konnext.Konnext.desktop
   appstreamcli validate --no-net packaging/linux/org.konnext.Konnext.metainfo.xml
   ./scripts/ci/validate-fdroid.sh packaging/fdroid/org.konnext.Konnext.yml
   xmllint --noout packaging/windows/main.wxs packaging/obs/_service packaging/linux/org.konnext.Konnext.metainfo.xml
   rpmspec -P packaging/rpm/konnext.spec >/dev/null
   # Run flatpak-builder-lint inside ghcr.io/flathub-infra/flatpak-github-actions:freedesktop-25.08 (or pipx install)
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets --all-features -- -D warnings
   cargo deny check
   ```
2. **Remote CI verification:**
   - Push the `/swarm` topic branch and run `gh run watch <run-id> --exit-status`.
   - Confirm `Format`, `Toolchain Floor (1.100)`, `Cargo Deny`, `Packaging Metadata Lint` (incl. `actionlint`, `xmllint` on `main.wxs`/`_service`/`metainfo.xml`, `rpmspec`, `flatpak-builder-lint` in `freedesktop-25.08`), `Clippy` (`ubuntu`/`windows`), `Tier 1` (`ubuntu`/`windows`), `macos-ci` (`Clippy` + `Tier 1`), `Tier 2 - Privileged`, `Tier 3 - Desktop Session`, `Android APKs & F-Droid Lint` (3 ABIs + 3 lint flavors), and `iOS Simulator & UniFFI` all conclude `success` (max **2** concurrent `macos-latest` jobs).
   - Confirm `Tier 4` (`hil-blocked`) **executes and fails** with `BLOCKED / NOT EXECUTED` when `KONNEXT_HIL_RUNNER_AVAILABLE` is unset (never `skipped`).

### 5.2 Verify `release.yml` Safely (Non-Public `workflow_dispatch` & Optional Draft Pre-Release)
1. **Non-public `workflow_dispatch` dry-run (default path):**
   ```bash
   gh workflow run release.yml --ref <swarm-topic-branch> -f dry_run=true
   gh run watch <run-id> --exit-status
   ```
   - Verify `hil-gate` and `hil-gate-blocked` are both `skipped` (only permitted on `workflow_dispatch` with `dry_run=true` so `gh run watch --exit-status` reflects packaging results), all 6 packaging jobs (`linux`, `flatpak`, `windows`, `macos`, `android-release`, `ios-release`) execute and succeed, and `obs-publish`, `copr-publish`, and `publish-release` are `skipped`, leaving public GitHub Releases untouched (`curl -fsSL https://api.github.com/repos/aka-0x4C3DD/konnext/releases/latest` unchanged).
   - Inspect downloaded workflow artifacts:
     - `linux-x86_64` & `linux-aarch64`: non-empty `.tar.gz`, `.deb` (`dpkg-deb -I`), `.rpm` (`rpm -qpi`), `.AppImage` (`--appimage-extract` confirms desktop file + icon present).
     - `linux-flatpak-x86_64` & `linux-flatpak-aarch64`: non-empty `.flatpak` + `flatpak-builder-lint` pass.
     - `windows-x86_64` & `windows-aarch64`: non-empty `.zip` & `.msi` (valid PE/ARM64 binary + WiX `7.0.1` MSI metadata).
     - `macos-universal`: `lipo -archs` outputs `x86_64 arm64`, `otool -l` confirms `LC_BUILD_VERSION` minos `13.0`, `codesign --verify --strict` & `hdiutil verify` pass.
     - `android-release`: `standard`, `full`, and `tv` `.apk` files containing `arm64-v8a`, `armeabi-v7a`, and `x86_64` `libkonnext_mobile_bridge.so`.
     - `ios-release`: `KonnextMobileBridge.xcframework` + SwiftPM archive.
2. **Optional non-public draft/pre-release verification (requires live HIL runner):**
   - Because `dry_run=false` never bypasses Tier 4 (`hil-gate-blocked` strictly fails if `KONNEXT_HIL_RUNNER_AVAILABLE != 'true'`), run `gh workflow run release.yml --ref <swarm-topic-branch> -f dry_run=false -f prerelease=true -f test_tag=v0.1.0-rc.1` (or push an annotated `-rc` tag like `v0.1.0-rc.1`) **only when a real self-hosted HIL runner is online** (`KONNEXT_HIL_RUNNER_AVAILABLE == 'true'`). Verify `hil-gate` passes, `obs-publish` and `copr-publish` remain skipped on `workflow_dispatch`, `publish-release` attaches `SHA256SUMS` + all assets to the `draft: true` / `prerelease: true` release, `/releases/latest` is unaffected, and delete the test draft release afterward.

### 5.3 Verify `hil.yml` Execution & `BLOCKED / NOT EXECUTED` Behavior
1. **Hardware absent (mandatory failure gate):**
   - Locally or on any cloud VM:
     ```bash
     cargo test --workspace --features konnext-platform/tier-hil
     ```
     Must exit non-zero with `BLOCKED/NOT EXECUTED: ...` on `physical_camera_present`, `physical_audio_device_present`, `physical_monitor_connected`, `physical_bluetooth_radio_present`, `physical_wifi_direct_radio_present`, `hil_mobile_device_usb_and_phonenet_probe` (and Windows/macOS equivalents).
   - In GitHub Actions with `KONNEXT_HIL_RUNNER_AVAILABLE != 'true'`: `hil-blocked` must fail immediately with `BLOCKED / NOT EXECUTED` (never hang queued on `[self-hosted, linux, hil]` and never report `skipped`).
2. **Real self-hosted HIL runner online (`KONNEXT_HIL_RUNNER_AVAILABLE == 'true'`):**
   - On a registered `[self-hosted, linux, hil]` machine with physical USB/PCI camera, ALSA card, connected monitor, BT + Wi-Fi Direct radios, and USB-attached Android/iOS device (`adb devices -l` shows `device`):
     ```bash
     gh workflow run hil.yml --ref <swarm-topic-branch>
     gh run watch <run-id> --exit-status
     ```
   - Verify `setup-linux-deps` (`headless` incl. `libfontconfig1-dev` + `adb`) succeeds, `adb version` logs cleanly, `xvfb-run -a dbus-run-session -- cargo test --workspace --features konnext-platform/tier-hil` runs, and 100% of Tier 4 tests pass. (On Windows/macOS HIL runners, verify the `if: runner.os != 'Linux'` step runs `cargo test --workspace --features konnext-platform/tier-hil` directly without `dbus-run-session`/`xvfb-run`.)
