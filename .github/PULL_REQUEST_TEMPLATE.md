## Summary

- Describe what changed, why, and which phase/milestone or issue this addresses.

## Verification Across 4 CI Tiers

Check every gate run and verified with real exit codes:

- [ ] **Tier 1 (Standard CI):**
  - [ ] `cargo fmt --all -- --check`
  - [ ] `cargo check --workspace --all-targets --all-features`
  - [ ] `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - [ ] `cargo deny check`
  - [ ] `xvfb-run -a dbus-run-session -- cargo test --workspace` (Linux) / `cargo test --workspace` (Windows & macOS)
  - [ ] Packaging & workflow metadata lint (`actionlint`, `shellcheck`, `validate-fdroid.sh`, `desktop-file-validate`, `appstreamcli validate --no-net`)
  - [ ] Mobile / TV checks where applicable (`android-apk` 3-flavor unit/lint/APK + `standard` permission audit; `ios-sim` UniFFI + `swift test` + Simulator typecheck)
- [ ] **Tier 2 (Privileged):** `xvfb-run -a dbus-run-session -- cargo test --workspace --features konnext-platform/tier-privileged` (FUSE / `uinput` / `v4l2loopback`)
- [ ] **Tier 3 (Desktop Session):** `./scripts/ci/run-desktop-session-tests.sh` (Wayland `mutter` + portals + PipeWire + `live_wayland_input_capture_portal_opens_eis` unchanged)
- [ ] **Tier 4 (HIL):** `cargo test --workspace --features konnext-platform/tier-hil` on physical hardware runner (must never pass silently when absent)

## Standing Rules & Quality Checklist

- [ ] **Zero mocks / zero fake backends:** All tests exercise real crypto, loopback networking, filesystems, or OS APIs.
- [ ] **Zero `#[ignore]` tests:** Verified `grep -rn "#\[ignore" crates/ mobile/` is empty.
- [ ] **Zero unresolved `shortcut:` stubs or `|| true` masks:** Verified across `crates/`, `mobile/`, `scripts/`, `.github/`.
- [ ] **Latest stable crates & toolchain:** Rust `1.100+` (Edition `2024`) and current stable dependencies/Actions.

## Security, Redaction & Localization

- [ ] Reviewed STRIDE controls in `docs/security/threat-model.md` (`CapabilitySet::require`, keyring/keystore, canonical path sandboxing, SSRF guards, strict argv execution).
- [ ] Diagnostic reporting and export paths remain tokenless, consent-gated (`user_consented` default `false`), `0600`, and strictly scrubbed of secrets/PII/paths.
- [ ] Updated all 7 locales (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`) and verified native OS contrast (`>= 4.5:1` per `design/README.md`) if UI strings or themes changed.

## Documentation & Journal

- [ ] Updated `docs/plan.md` (if milestone status changed) and any affected docs (`README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `AGENTS.md`).
- [ ] Appended a **Before / During / End** entry to `docs/journal.md`.
- [ ] Verified all Markdown relative links, YAML templates, and `check_reachable.py` pass cleanly.
