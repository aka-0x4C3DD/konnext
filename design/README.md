# Konnext Design System & Jobs Map

Konnext renders via `iced 0.14` (desktop) and `slint 1.19` (mobile/TV) while adapting dynamically at runtime to the user's host OS/desktop environment. All UI tokens live here; screens compose kit primitives and never hardcode ad-hoc hex colors or spacing.

---

## Jobs Map (Phase 1 + Phase 2 Desktop Screens)

| User Job | Screen | The Screen's One Question | Primary Action |
|---|---|---|---|
| Check connected desk status & act quickly | **Overview** | What is connected right now and what can I jump to immediately? | Connect / Open Shelf / Open Drop |
| Find, pair, unpair, & diagnose peers | **Connection** | Which devices are reachable, trusted, and healthy on the network? | Pair via 6-digit SAS / QR / Run Troubleshooter |
| Arrange monitors & pointer edge crossing | **Mouse** | Where does my pointer cross and under what edge gate? | Dock monitor onto edge / Configure portal & gate |
| Remap modifier keys & shortcuts safely | **Keyboard** | How do modifiers and hotkeys translate across OSes without sticking? | Toggle Ctrl/Super swap / Release stuck keys |
| Control a remote desk directly | **Remote** | Can I steer, click, or type on the active peer without moving seats? | Drag virtual trackpad / Send D-pad or keystrokes |
| Inspect unified recent cross-device events | **Activity** (`New`) | What just happened across my connected devices? | Filter by category / Copy item |
| Control & inspect shared clipboard | **Clipboard** | What is syncing right now and what did I copy recently? | Toggle send/receive / Copy history item |
| Mirror notifications, quiet hours, & 2FA OTPs | **Notifications** | Which alerts surface here and what 2FA code just arrived? | Copy OTP / Adjust per-app `Show/Quiet/Hide` rule |
| Send, receive, and stage files across peers | **File Sharing** | Where are my files going and are they BLAKE3-verified? | Pick files / Drop onto File Shelf |
| Post persistent cross-device notes & snippets | **Drop** | What note, link, or quick snippet do I want available everywhere? | Post Drop note / Copy or Delete entry |
| Customize theme, identity, & enabled modules | **General** | How does Konnext look, behave, and which sidebar modules are active? | Choose OS style / Toggle `Modules` visibility |
| Check updates, inspect logs, & compare editions | **About** | Am I on the latest version and where do logs or source live? | `Check now` (GitHub) / `Open log folder` |
| View a peer's screen & annotate it | **Mirroring** (Phase 2) | Is the peer's screen readable here, and can I point at things? | Start/Stop mirror / Laser pointer & pen |
| Share my screen or add virtual displays | **Share screen** (Phase 2) | What am I sharing and which virtual displays exist (max 10)? | Share monitor/window / Add virtual display |
| Browse and move a peer's app windows | **Apps** (Phase 2) | Which windows are on the peer and where should they go? | Move window to monitor / Stream window |
| Sync folders and mount a peer's files | **File Sharing › Konnext Drive & Shared Folders** (Phase 2) | Which folders (max 10) are in sync and are there conflicts? | Add shared folder / Resolve conflict copy |
| Mount a peer's share as a drive | **Mount** (Phase 2) | Which share is mounted over WebDAV, SFTP, or FUSE and is it read-only? | Mount / Unmount |
| Route sound and control media | **Audio** (Phase 2) | Where does sound and mic go and what is playing? | Pick output/mic / Per-app volume / Play-Pause |
| Use a peer camera and share gamepads | **Camera & Controller** (`New`, Phase 2) | Which camera and controller are shared and with whom? | Start virtual camera / Share controller |
| Run a shell on a peer | **Terminal** (Phase 2) | Did the host allow this session and what is it running? | Open terminal / Close session |
| Inspect transport engines & peer diagnostics | **Debug** (Phase 2.5) | Which KVM/file/media engines & transports are live? | View engine health / Peer logs |
| Jump straight to any setting, module, or peer | **Quick Search (`Ctrl/Cmd+K`)** | What setting, page, or device do I want to open right now? | Select matching command/page |
| View remote desktop in its own window | **Standalone Mirror Viewer** (`iced::daemon`, Phase 2.5) | Can I keep the peer's screen floating on a side monitor? | Dock / Resize / Toggle laser & pen |
| Use a peer app in its own OS window | **Remote App Window** (`iced::daemon`, Phase 2.5) | Can this remote app behave like a local window in Dock/taskbar? | Drag / Focus / Close remote app |
| Drop files on the fly without switching pages | **Floating File Shelf** (`iced::daemon`, Phase 2.5) | Can I shake a dragged file to stage it anywhere? | Drop / Copy to / Move to peer |

---

## UI Kit Primitives & Layout Rules

All desktop views (plus Phase 2.5 multi-window `iced::daemon` windows) compose shared kit primitives from `crates/konnext-desktop/src/views/mod.rs` and `src/theme.rs`:

1. **`page_header` + Top-Right `Search [Ctrl][K]` Keycap Pill:**
   - Top bar on every page aligns the `24px` page title and `13px` muted subtitle on the left, with a tactile `Search  [Ctrl] [K]` keycap button on the right triggering `OpenSearch`.
2. **`section_card` + Hairline-Separated `settings_row` (`boxed-list` Pattern):**
   - Section label (`13px` `text_muted`) sits cleanly above a single `card_style()` surface containing adjacent rows separated by `1px` `tokens.border_color` dividers (`[12, 16]` padding per row), pairing a left `title` + `description` with a right-aligned `toggler`, `pick_list`, `badge`, or action button.
3. **Scrollable Grouped Sidebar & Neutral Active Selection:**
   - The sidebar scrolls cleanly (`scrollable`) down to `520px` window height, separates navigation groups with `1px` rules, hides modules disabled in `General › Modules`, shows `New` pills on `Activity` and `Camera & Controller`, and highlights the active page using a calm neutral wash (`text_primary` contrast `>= 12:1`, never colored active nav text) plus a `3px` vertical `accent` indicator bar.
4. **QR Paper-and-Ink Contrast Invariant:**
   - Pairing QR widgets always sit inside a crisp `#FFFFFF` quiet-zone container (`10px` padding, `#DDDDDF` `1px` border) with `#111111` ink modules regardless of Light or Dark mode, preserving scannability (`> 15:1`).
5. **UI States, Accessibility & Localization (`ui-states`, `ui-a11y`, `i18n`):**
   - Every screen implements explicit **First-Use / Empty**, **Loading / Discovering**, **Ready**, **Error (with retry)**, and **Permission / Firewall Hint** states.
   - Weight does not mark state alone; color is always paired with icon/pill/shape and explicit text.
   - Interactive form controls use crisp desktop radii; pills are reserved for status badges and `New` / `This copy` indicators.
   - **7-Language Layout Headroom (`en`, `de`, `es`, `pt-BR`, `ru`, `tr`, `zh-CN`):** buttons, tabs, and sidebar labels must accommodate `+35%` text expansion (`de`/`ru`) without clipping, and system UI font fallback must cover CJK glyphs (`zh-CN`).
   - Every foreground/background token pair meets **WCAG AA (`>= 4.5:1` for text)**, measured via `ui-design/scripts/color.py` and verified automatically in `crates/konnext-desktop/tests/theme_contrast.rs`.

---

## Desktop Design Token Profiles

### 1. GNOME Adwaita (Linux GNOME — Default on `XDG_CURRENT_DESKTOP=GNOME`)
- **Surface Language:** Opaque neutral window canvas, elevated `boxed-list` cards (`12px` radius, `1px` subtle separator), `6px` button radius, headerbar with split sidebar (`240px`), pill switches, `Cancel / Primary` split header actions.
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#fafafa`, Card `#ffffff`, Text `#1e1e1e` (**15.97:1**), Muted `#5e5c64` (**6.31:1**), Accent `#1c71d8` (**4.57:1**), Primary btn `#1c71d8` / `#ffffff` (**4.77:1**), Danger `#c01c28` (**5.85:1**), Success `#1b6b43` (**6.23:1**), Warning `#8a5a00` (**5.68:1**).
  - Dark: Window `#242424`, Card `#303030`, Text `#ffffff` (**15.52:1**), Muted `#9a9996` (**5.45:1**), Accent `#78aeed` (**6.71:1**), Primary btn `#1c71d8` / `#ffffff` (**4.77:1**), Danger `#ff7b63` (**6.11:1**), Success `#57e389` (**9.43:1**), Warning `#f8e45c` (**12.01:1**).

### 2. KDE Breeze (Linux KDE Plasma — Syncs `~/.config/kdeglobals`)
- **Surface Language:** Crisp `4px` radii on cards and controls, `1px` hairline frames, neutral Breeze active selection wash with left accent stripe, server-side titlebar, `OK / Cancel` left-to-right button order.
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#eff0f1`, Card `#fcfcfc`, Text `#232629` (**13.33:1**), Muted `#5d656b` (**5.20:1**), Accent `#1d70b8` (**4.53:1**), Primary btn `#1b6b9e` / `#ffffff` (**5.76:1**), Danger `#b32433` (**5.72:1**).
  - Dark: Window `#1b1e20`, Card `#232629`, Text `#fcfcfc` (**16.33:1**), Muted `#a1a9b1` (**7.04:1**), Accent `#3daee9` (**6.73:1**), Primary btn `#3daee9` / `#1b1e20` (**6.73:1**), Danger `#f44336` (**4.55:1**).

### 3. Windows 11 Fluent 2 (Windows — + System Mica Backdrop)
- **Surface Language:** `8px` card / `4px` control radii, NavigationView left rail (`220px`) with `3px` vertical accent pill, `1px` card stroke, Mica-tinted window backdrop (`window-vibrancy`).
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#f3f3f3`, Card `#ffffff`, Text `#1b1b1b` (**15.52:1**), Muted `#5c5c5c` (**6.03:1**), Accent `#005fb8` (**5.68:1**), Primary btn `#0067c0` / `#ffffff` (**5.67:1**), Danger `#c42b1c` (**5.10:1**).
  - Dark: Window `#202020`, Card `#2c2c2c`, Text `#ffffff` (**16.29:1**), Muted `#b4b4b4` (**7.86:1**), Accent `#60cdff` (**9.06:1**), Primary btn `#60cdff` / `#000000` (**11.67:1**), Danger `#ff99a4` (**8.03:1**).

### 4. macOS HIG (macOS 13+ — + `NSVisualEffectView` Sidebar Vibrancy)
- **Surface Language:** `10px` inset grouped settings boxes, `6px` control radius, translucent vibrant sidebar (`220px`) with traffic-light top safe inset (`12px`), compact `13px` system scale, `Cancel / Primary` right-aligned.
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#f5f5f7`, Card `#ffffff`, Text `#1d1d1f` (**15.46:1**), Muted `#636366` (**5.50:1**), Accent `#0066cc` (**5.11:1**), Primary btn `#0066cc` / `#ffffff` (**5.57:1**), Danger `#d70015` (**4.94:1**).
  - Dark: Window `#1e1e1e`, Card `#2c2c2e`, Text `#f5f5f7` (**15.31:1**), Muted `#a1a1a6` (**6.48:1**), Accent `#409cff` (**5.89:1**), Primary btn `#0060df` / `#ffffff` (**5.62:1**), Danger `#ff6961` (**5.91:1**).

### Optional Subtle Glass Mode
- Toggleable in `General › Appearance` (`Off` by default for crisp native readability; `On` enables translucent card surface washes over OS vibrancy on Windows/macOS and muted alpha surfaces on Linux).
