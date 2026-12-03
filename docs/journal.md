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
