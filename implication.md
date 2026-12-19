# Nhako-Depot: Audit, Rival Comparison & v0.6.0 Implementation Plan

> Owner: **kimzam30** | Current branch: `dev` (`v0.5.0`, `cd2e798`) | `main`: `v0.4.0` (`9864589`) | Target release: **`v0.6.0`** | Budget: **RM0**

---

## 1. Where the Project Is Right Now

- **Codebase size:** 12,307 lines across 41 Rust/CSS files (`depot`, `depot-helper`, `depot-core`).
- **Build & tests:** `cargo test --workspace` passes 116 / 116 tests. `cargo clippy --workspace --all-targets -- -D warnings` passes with 0 warnings.
- **Git & release drift:**
  - `dev` is at `v0.5.0` (Phases A, B, C, D + Release 0.5.0).
  - `main` is behind at `v0.4.0` (7 commits behind `dev`).
  - 13 commits across `dev` and `main` contain `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
  - Stray `.cache/flatpak/system-cache` folder in repo root.

### Current Status by Area

| Status | Area | Details |
| --- | --- | --- |
| Done | Phase A (Safety & Root Helper) | `src/bin/depot-helper.rs` + Polkit policy + apt dry-run guard |
| Done | Phase B (UI/UX & CI Hardening) | Pinned Actions v5, `cargo audit`, glibc 2.39 check, third-party licence check |
| Done | Phase C (In-App Downloaded App Installer) | `integrate.rs` + `src/ui/install.rs` install AppImage, tar.*, zip with desktop entry + icon + SHA-256 |
| Done | Phase D (Automated GUI Journeys) | `tests/gui/Dockerfile` + `journeys.py` + `run.sh` driving GTK4 via AT-SPI |
| Half Finished | Password Feedback & Loading UX | `pkexec` exit 127 (rejected) is lumped with 126 (cancelled). Needs distinct animations and states. |
| Half Finished | Tarball & AppImage Experience | Works in-app, lacks drop-zone highlight and lacks `.AppImage` / portable `.tar.gz` release builds for Depot itself. |
| Half Finished | Docs & Branches | `README.md` missing v0.5.0 features, `main` behind `dev`, `STATE.md` stale. |
| Not Finished | View Modes (List / Medium / Large) | Hardcoded single `GridView` with `210x190` cards. No settings persistence. |
| Not Finished | 1-Click Auto-Update for Depot | No GitHub Releases checker or 1-click updater yet. |
| Not Finished | Multi-Distro Releases | `release.yml` only builds `.deb` and `.rpm`. Missing `.AppImage`, `.flatpak`, portable `.tar.gz`, AUR `PKGBUILD`. |
| Not Finished | Credits | About window and metainfo missing "Code by kimzam30" and `https://nhako.com`. |
| Not Finished | Manual Checks | Orca checklist (`docs/ORCA-CHECKLIST.md`) and real-machine Fedora `.rpm` verification unticked. |

---

## 2. Engineering, Performance & Gap Audit

1. **Password Rejected vs Cancelled (`src/system.rs`, `src/packagekit.rs`):** `pkexec` exit `127` (rejected/unauthorized) currently maps to `Outcome::Cancelled` instead of a distinct rejected state.
2. **Scroll-Frame Disk I/O & Allocation Churn (`src/ui/widgets.rs`):** `gicon_for` runs `Path::exists()` and `IconTheme::has_icon()` on every `GridView` bind, and `bind_card` destroys and recreates all badge labels on every recycle.
3. **Main-Thread Search/Sort Prep (`src/ui/mod.rs`):** `search_text` and lowercase `sort` keys are built on the GTK main thread in `loaded()`. Moving this to `spawn_blocking` removes main-thread hitches.
4. **Flatpak Sandbox Gap (`crates/depot-core/src/inventory.rs`, `src/system.rs`):** Inside Flatpak (`/.flatpak-info`), host DB paths live under `/run/host/...` and host commands require `flatpak-spawn --host`.
5. **Oversized Modules:** `src/ui/mod.rs` (1,096 lines), `src/ui/remove.rs` (951 lines), and `crates/depot-core/src/integrate.rs` (931 lines) need clean modular splits.

---

## 3. Rival Comparison & Adopted Wins

- **GNOME Software / Bazaar:** Crisp micro-animations, clear state transitions, Flatpak-first distribution.
- **Warehouse:** List / Medium / Large view density options, user-friendly bulk management.
- **Gear Lever:** Drag-and-drop highlight for AppImages, clean app-drawer integration, AppImage + Flatpak distribution.
- **Topgrade:** Unified multi-source updates.

Depot already beats rivals on scan speed (< 100 ms), ~2 MB Rust footprint, and unified Deb/RPM/Pacman/Snap/Flatpak/AppImage/Manual/Dev-tool coverage.

---

## 4. Phased Implementation Tracker (v0.6.0)

### Phase 1: Repo Cleanup, Refactoring & Performance Foundations
- [x] Remove stray `.cache/` folder and add `/.cache/` to `.gitignore`
- [x] Add user settings persistence (`src/settings.rs` at `~/.config/depot/settings.json`)
- [x] Add cached icon resolver and badge reuse optimization in `src/ui/widgets.rs`
- [x] Move search/sort key preparation off the GTK main thread into `spawn_blocking`
- [x] Refactor `src/ui/mod.rs` into `state.rs`, `loading.rs`, `sidebar.rs`, `mod.rs`
- [x] Refactor `src/ui/remove.rs` into `src/ui/remove/mod.rs` and `src/ui/remove/dialog.rs`
- [x] Refactor `crates/depot-core/src/integrate.rs` into `mod.rs`, `archive.rs`, `desktop.rs`
- [x] Verify `cargo fmt --check`, `cargo clippy`, `cargo test --workspace`, metadata validators, and GUI tests

### Phase 2: UI/UX Upgrades (Wait for "ready boss")
- [x] View Switcher (`List` / `Medium` / `Large`) in header bar + phone main menu, persisted in `settings.json`
- [x] Upgraded loading screen with Depot penguin hero animation and view-aware skeletons
- [x] Distinct Password Accepted and Password Rejected states + animations (`pkexec` 127 vs 126, PackageKit `ERROR_NOT_AUTHORIZED`)
- [x] Drag-and-drop visual drop overlay for AppImage / tarball installer
- [x] Credits update ("Code by kimzam30" with `https://github.com/kimzam30` and `https://nhako.com`)
- [x] Extend `tests/gui/journeys.py` and verify

### Phase 3: 1-Click Auto-Update System (Wait for "ready boss")
- [x] Async GitHub Releases checker (on by default, 24h cache, manual "Check for Depot updates" button, opt-out toggle)
- [x] `SHA256SUMS` verification before applying any update
- [x] `adw::Banner` + 1-click installer for `.deb`, `.rpm`, `.AppImage`, portable `.tar.gz`, and Flatpak
- [x] Safe allowlisted `depot` self-upgrade in `depot-helper`
- [x] Unit tests for version comparison, checksum verification, and install-method detection

### Phase 4: Multi-Distro Packaging & CI/Release Pipeline (Wait for "ready boss")
- [x] Flatpak host-bridge support (`/.flatpak-info`, `/run/host`, `flatpak-spawn --host`)
- [x] `packaging/flatpak/dev.kimzam.Depot.yml`
- [x] `packaging/appimage/build-appimage.sh`
- [x] `packaging/tarball/build-tarball.sh`
- [x] `packaging/aur/PKGBUILD`
- [x] Update `.github/workflows/release.yml` to publish `.deb`, `.rpm`, `.AppImage`, `.flatpak`, `.tar.gz`, and `SHA256SUMS`

### Phase 5: Docs, Git Contributor Cleanup, Merge & Release v0.6.0 (Wait for "ready boss")
- [x] Update `README.md`, `docs/GUIDE.md`, `docs/PRIVACY.md`, `NOTICE.md`, `data/dev.kimzam.Depot.metainfo.xml`
- [x] Strip `Co-Authored-By: Claude ...` trailers from git history (`git filter-repo` after backup bundle)
- [x] Full test & validation pass
- [x] Merge `dev` into `main`, bump version to `0.6.0`, tag `v0.6.0`, push (with `kimzam` confirmation for force-push)
- [x] Sync Batcave `STATE.md` and `DECISIONS.md`
