# AGENTS.md

Master instructions for every coding agent in this repository (`aka-0x4C3DD/konnext`). Claude Code reads this file via `@AGENTS.md` in [CLAUDE.md](CLAUDE.md); Codex, Cursor, and Gemini CLI also load [GEMINI.md](GEMINI.md) (which preserves all owner rules). Keep must-follow rules inside the first 32 KiB.

Two sections: **Section 1** defines reusable engineering mechanics; **Section 2** defines Konnext's product identity, constraints, and status. When they conflict, Section 1 wins on mechanics and Section 2 wins on product. **Find the moment you are in inside [§ 1.4 Task Router](#14-task-router) before every new task** and open the linked files fresh — never rely on memory or prior summaries.

---

# 1. How We Build (Engineering Mechanics)

## 1.1 Working Rules & Owner Receipts

- **Read entry files before planning:** Read [AGENTS.md](AGENTS.md) and [GEMINI.md](GEMINI.md) before writing any plan or code.
- **Always use latest stable dependencies & toolchains:** Pin Cargo dependencies, `rustup` toolchains (`stable`, floor `1.100`), and GitHub Actions (`actions/checkout@v7`, `actions/cache@v6`, `actions/setup-java@v6`, etc.) to their latest stable releases (verify with `cargo info` / `cargo update` / `gh release view` before choosing versions; no outdated pins). *(Owner rule, 2026-12-03.)*
- **Zero mocks & zero unverified stubs:** Never write mock structs, fake trait backends, or `MOCK_BACKEND` toggles, and never ship unresolved `shortcut:` comments, `|| true` error masks, or unverified remote CI runners. Every test exercises real crypto, real loopback networking, real filesystem sandboxes, and real OS/compositor APIs. **Zero `#[ignore]` tests anywhere** (`grep -rn "#\[ignore" crates/ mobile/` must stay empty); privileged, desktop-session, or hardware tests compile under `tier-*` Cargo features and fail loudly with `BLOCKED / NOT EXECUTED` if missing. *(Owner rule, 2026-12-03.)*
- **Strict TDD (`test-driven-development`):** Write a failing real unit/integration test first, watch it fail red, then implement; tests and updated docs land in the same change.
- **Apply `ponytail` (`full`) on every coding turn:** Write the smallest complete diff, avoid premature "for later" code, annotate temporary tracked limits only with `shortcut: <limit>, <when to upgrade>` (never ship unresolved), and end coding replies with 1–2 lines noting anything skipped/unchecked and any risk. *(Receipt: missed on `feat/phase-1-detect`, 2026-11-29.)*
- **Never expose secrets or bypass consent in diagnostics/reporting:** Issue reporting uses tokenless browser-opened `https://github.com/aka-0x4C3DD/konnext/issues/new` URLs (zero GitHub API tokens or silent remote uploads). Diagnostic bundle export (`konnext-diagnostics-redacted.txt`) requires explicit `user_consented == true` (default `false`), writes `0600` atomically without following symlinks, and scrubs PEM blocks, tokens, secrets, `konnext://pair?...` URIs, 6-digit SAS / 4–8-digit OTPs, local user paths, MACs, emails, and SMS/phone payloads. *(Receipt: pre-Phase 4 diagnostic pipeline hardening, 2026-12-06.)*
- **Maintain the Run Journal:** After every coding run, update [docs/plan.md](docs/plan.md) when milestone status changes and append a concise **Before / During / End** entry to [docs/journal.md](docs/journal.md). *(User rule, 2026-11-29.)*
- **Git commits & branch discipline:** Work on stacked non-`main` topic branches (`main` is protected; never commit or push directly to `main`; PRs only on request). Commit verified work with Conventional Commits via heredoc (`git commit -F -`, never `-m "..."` with backticks); push completed phases to `origin` and watch remote CI (`gh run watch --exit-status`) to 100% green across Linux, Windows, and macOS. *(User rule, 2026-12-03.)*
- **Verify command logs directly:** Read exit codes and test counts from the actual command output; re-run gates yourself rather than trusting inherited claims.

## 1.2 Real CI Tiers (Mandatory Merge & Release Gates)

Features are declared in `crates/konnext-platform/Cargo.toml`; run tier checks via `cargo test --workspace --features konnext-platform/tier-<name>`. Feature-gated tests must keep identical assertions to the real scenario; weakening a gated test to make a tier pass is forbidden.

| Tier | Cargo feature | Runs | Real resources exercised |
|---|---|---|---|
| **1 Standard CI** | *(none — default)* | `ubuntu` / `windows` / `macos` runners (`xvfb-run -a dbus-run-session` on Linux) + `android-apk` + `ios-sim` | Loopback QUIC/TLS, WebDAV/SFTP servers, PTY, filesystem sandboxes + Trash, D-Bus, IPC, Android 3-flavor APKs, iOS UniFFI + SwiftPM |
| **2 Privileged** | `tier-privileged` | Linux runner with `sudo`/root | Real `/dev/fuse` mount, `/dev/uinput`, and `v4l2loopback` virtual camera E2E |
| **3 Desktop-session** | `tier-desktop-session` | `./scripts/ci/run-desktop-session-tests.sh` (isolated Wayland `mutter` + portals + PipeWire) | `live_wayland_input_capture_portal_opens_eis` (body unchanged), screen capture, audio, input, clipboard, display, camera permission flows |
| **4 Hardware-in-the-loop** | `tier-hil` | Self-hosted runner (`hil.yml`) with physical devices | Physical camera/mic/display and attached Android/iOS USB hardware. Fails loudly with **BLOCKED / NOT EXECUTED** when hardware is absent; never reports a pass. |

## 1.3 Stack Choices & Precedence

- **Precedence:** current session owner instruction > [GEMINI.md](GEMINI.md) / [AGENTS.md](AGENTS.md) > user-level instructions > skill defaults.
- **Core Stack:** Rust Edition `2024`, Rust `1.100+` (`stable`) · `iced 0.14` (`iced::daemon` desktop UI) · `slint 1.19.1` (mobile/TV UI) · `quinn 0.11` + `rustls 0.23` + `spake2 0.4` + `blake3 1.8` + `postcard 1.2` · `jni 0.22.4` + `uniffi 0.33.0`.
- **API Verification:** Before calling into `iced`, `slint`, `quinn`, `ashpd`, `reis`, or OS bindings, verify current signatures via `context7` (`resolve-library-id` + `query-docs`) rather than guessing from memory.

## 1.4 Task Router

At the start of every task, match every row that applies to what you are doing and open its files before acting.

| When you are… | Rule that applies | Open |
|---|---|---|
| Starting a session or planning a phase | Read entry files first; follow stacked phase milestones and TwinDesk parity scope | [GEMINI.md](GEMINI.md) · [docs/plan.md](docs/plan.md) |
| Writing, fixing, refactoring, or choosing deps | Read touched code first; shortest complete diff; latest stable crates (`cargo info`/`cargo update`); verify crate APIs via `context7` | `ponytail` + `rust-pro` · [Cargo.toml](Cargo.toml) · [deny.toml](deny.toml) |
| Adding or changing behavior | Strict TDD with real tests (zero mocks, zero `#[ignore]`, zero `shortcut:`); tests & docs land together | `test-driven-development` · [CONTRIBUTING.md](CONTRIBUTING.md) |
| Touching crypto, auth, pairing, IPC, files, PhoneNet, or daemon | Verify STRIDE controls, default-deny `CapabilitySet::require`, OS keyring/biometric keystore, SSRF guard, and canonical path sandboxing | [docs/security/threat-model.md](docs/security/threat-model.md) · [SECURITY.md](SECURITY.md) · `threat-modeling-expert` + `cc-skill-security-review` + `auth-implementation-patterns` |
| Touching diagnostic redaction, log export, URL launcher, or issue reporting | Pure-`std` secret/PII/path redaction, `user_consented` default `false`, `0600` atomic bundle export, strict RFC 3986 `%XX` + `REPO_URL_PREFIX` URL validation, tokenless `issues/new` links | [docs/security/threat-model.md](docs/security/threat-model.md) · [SECURITY.md](SECURITY.md) · [.github/ISSUE_TEMPLATE/bug_report.yml](.github/ISSUE_TEMPLATE/bug_report.yml) |
| Building or styling desktop, mobile, or TV screens/themes | Check Jobs Map; use native OS tokens (Adwaita/Breeze/Fluent/HIG/Material 3/Cupertino/TV Dark); verify WCAG AA (`>= 4.5:1`) via `color.py`; cover all states + 7 locales (`+35%` headroom) | [design/README.md](design/README.md) · `ui-design` + `ui-states` + `ui-a11y` |
| Editing contributor docs, README, issue/PR templates, or agent instructions | Keep must-follow entry rules in first 32 KiB; preserve all owner rules in [GEMINI.md](GEMINI.md); keep [CLAUDE.md](CLAUDE.md) strictly `@AGENTS.md`; verify YAML, relative links, and `check_reachable.py` | [README.md](README.md) · [CONTRIBUTING.md](CONTRIBUTING.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [.github/PULL_REQUEST_TEMPLATE.md](.github/PULL_REQUEST_TEMPLATE.md) |
| Editing CI/CD workflows, packaging, or reviewing CI failures | Keep toolchain floor `1.100`, latest Action tags, zero `|| true`, zero warnings, and all 4 CI tier + packaging gates green | [.github/workflows/ci.yml](.github/workflows/ci.yml) · [.github/workflows/hil.yml](.github/workflows/hil.yml) · [.github/workflows/release.yml](.github/workflows/release.yml) · [.github/actions/setup-linux-deps/action.yml](.github/actions/setup-linux-deps/action.yml) · [docs/ci-cd-resolution-spec.md](docs/ci-cd-resolution-spec.md) |
| Starting a task or saving work in Git | Branch per milestone off stacked branch; Conventional Commits via `git commit -F -` heredoc (never commit/push directly to `main`) | `create-branch` + `commit` |
| Reviewing changes or a PR | Full plain-English quality & lean review with concrete failure cases and 4-tier verification audit | `ponytail-review` · [.github/PULL_REQUEST_TEMPLATE.md](.github/PULL_REQUEST_TEMPLATE.md) |
| Finishing a run or completing a phase | Update [docs/plan.md](docs/plan.md), append **Before / During / End** to [docs/journal.md](docs/journal.md), commit verified work, push branch to `origin`, watch `gh run watch --exit-status` across all OS runners | [docs/plan.md](docs/plan.md) · [docs/journal.md](docs/journal.md) · `commit` + `git-pushing` |

## 1.5 Documentation Index

Every repository doc under `docs/` and `design/` must stay reachable from [AGENTS.md](AGENTS.md) / [GEMINI.md](GEMINI.md):

- [docs/plan.md](docs/plan.md) — Master architecture, dependency pins, 30-module sidebar hierarchy, 4-tier CI gates, and 7-phase roadmap.
- [docs/journal.md](docs/journal.md) — Chronological **Before / During / End** engineering run log.
- [docs/security/threat-model.md](docs/security/threat-model.md) — STRIDE threat matrix and mandatory controls for Phases 1–3, PhoneNet, diagnostic redaction, and Android flavor isolation.
- [docs/ci-cd-resolution-spec.md](docs/ci-cd-resolution-spec.md) — Historical GitHub Actions RCA, packaging hardening baseline, and multi-arch release workflow specifications.
- [design/README.md](design/README.md) — Jobs Map, UI kit primitives, adaptive mobile/tablet and 10-foot TV rules, and WCAG AA measured palettes.
- [README.md](README.md) · [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [LICENSE](LICENSE) — User overview, contributor setup, vulnerability disclosure, community standards, and `GPL-3.0-or-later` license.

---

# 2. This App — Konnext

## 2.1 Product Identity

- **Name / ID:** **Konnext** (`org.konnext.Konnext`, desktop binary `konnext`, Phase 4 system daemon `konnextd`).
- **Repository & License:** `aka-0x4C3DD/konnext` · `GPL-3.0-or-later` (mobile Slint binaries align with `GPL-3.0-only`).
- **Core Journey:** Connects Linux, Windows, macOS, Android, Android TV, and iOS/iPadOS devices into one encrypted local/mesh desk without cloud accounts — sharing mouse/keyboard KVM, clipboard (with concealed-MIME & OTP guards), files/Drive/Mount, Drop notes, notifications, screen mirroring/virtual displays, audio/camera/gamepad, remote terminal, and phone telephony/tunnels over mutual-TLS QUIC, BLE GATT, and Wi-Fi Direct.

## 2.2 Scope & TwinDesk v3.3.2 Parity

- **In Scope:** 1:1 feature parity across the 30 TwinDesk `v3.3.2` modules (`Global`, `Computer-scoped`, and `Phone-scoped`), native `iced 0.14` desktop apps, `slint 1.19.1` Mobile (`Material 3` / `Cupertino`) & Android TV apps, and 7-language `i18n` (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`).
- **Explicitly Excluded:** `Konnext Web` (`TwinDesk Web`) and legacy Electron/WebRTC wire compatibility (`konnext-compat-twindesk` dropped). Konnext speaks its native QUIC/SPAKE2/BLAKE3/BLE/P2P protocol exclusively.

## 2.3 Security & Architecture Invariants

- **Capabilities:** Unpaired peers start at `CapabilitySet::empty()`. Pairing defaults to `CapabilitySet::default_desk()` (`Kvm | Clipboard | Files`). Sensitive capabilities (`Screen`, `Audio`, `Camera`, `Power`, `Unlock`, `Terminal`, `Telephony`, `PhoneNet`) remain opt-in and checked via `CapabilitySet::require(cap)` at dispatch.
- **Filesystem & Network Bounds:** Receive/Drive paths canonicalize inside the sandbox root and delete via OS Trash (`trash`, never `unlink`); transfers verify streaming BLAKE3 into `.konnext.part` before atomic rename. `PhoneNet` listeners bind strictly to loopback (`127.0.0.1` / `::1`) and block SSRF targets (loopback/link-local metadata/private ranges).
- **Android Manifest Isolation:** `standard` (`org.konnext.Konnext`, F-Droid FOSS) excludes `SEND_SMS`, `READ_SMS`, `READ_CALL_LOG`, `REQUEST_INSTALL_PACKAGES`, and `BIND_ACCESSIBILITY_SERVICE`; those permissions reside strictly in `full` (`org.konnext.Konnext.full`).
- **Diagnostic Privacy:** Logs roll in `<config_dir>/logs/konnext.log` / `konnext.log.1` (`2 MiB`, `0600`). Public issue templates and in-app reporting NEVER embed GitHub tokens or upload raw logs; redacted bundle export (`konnext-diagnostics-redacted.txt`) requires explicit opt-in consent (`user_consented == true`).

## 2.4 Status

Phases 0, 1, 2, 2.5, 3, and CI/CD & Multi-Platform Release Hardening (`fix/ci-cd-hardening`) are complete and verified across 26 desktop/phone views, mobile/TV Slint apps, Android/iOS bridges, and 4-tier CI.
Active pre-Phase 4 hardening branch adds OSS contributor documentation, GitHub issue/PR templates, and consent-gated secret-redacted diagnostic reporting across desktop, mobile, and TV.
Next: Phase 4 (`feat/phase-4-mesh-pro-extras` — Mesh `Multi-device`, `Deck`, `ReZume`, `konnextd`, `Phone unlock`, `AirPlay & SMB`, `Konnext iPhone`) and Phase 5 release distribution; see [docs/plan.md](docs/plan.md).
