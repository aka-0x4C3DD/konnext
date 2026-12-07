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

### Phase 3 Desktop Phone-Scoped Screens & Mobile/TV Apps

| User Job | Screen / App | The Screen's One Question | Primary Action |
|---|---|---|---|
| Read & reply to SMS/MMS/RCS and phone chat alerts | **Messages** (Desktop Phone Scope) | Which phone conversations need a reply and what does this APK flavor allow? | Send SMS / Inline app reply (WhatsApp/Instagram/Telegram) |
| Place, answer, & route phone calls cleanly | **Calls** (Desktop Phone Scope) | Is a call ringing or active right now and where is audio routed? | Dial / Answer / Reject / Hang up / Toggle BT HFP |
| Browse phone gallery & run incremental backups | **Photos** (Desktop Phone Scope) | Which phone albums are backed up to my desk with verified BLAKE3 hashes? | Select albums & folder / Start Backup |
| Monitor phone storage & sync phone files quietly | **Phone Files** (Desktop Phone Scope) | How much space is free on the phone and what files can I pull? | Toggle quiet auto-mount / Download or browse files |
| Mirror phone display & zoom/touch comfortably | **Phone Screen** (Desktop Phone Scope) | Can I view, tap, and pinch-zoom my phone screen (`1.0x–5.0x`) from my desk? | Start mirror / Pinch-Zoom touchpad / Tap & swipe |
| Pop out phone apps, push APKs, & pair wireless `adb` | **Phone Apps** (Desktop Phone Scope) | Which apps can open in an OS window, install via APK push, or pair wirelessly? | Pop out OS Window / Push BLAKE3 APK / Pair `adb` (`ip:port` + 6-digit code) |
| Pair, tunnel internet, & manage desk peers on the go | **Konnext Mobile (`konnext-mobile` — Material 3 / Cupertino)** | Is my phone or tablet paired safely, tunneling via PhoneNet, or backing up albums? | Pair QR/SAS / Toggle PhoneNet / Touchpad Pinch-Zoom / Start Photo Backup |
| Navigate via D-pad & view desk streams/files on TV | **Konnext TV (`konnext-tv` — Android TV)** | What screen or file shelf is on my TV right now and where is D-pad focus? | Navigate via D-pad / View Screen / Accept File Shelf / Pair QR+SAS |

### Phase 4 Desktop Screens (`Multi-device`, `Deck`, `ReZume`, `Login & admin`/`UAC`, `Phone unlock`, `AirPlay & SMB`, `Konnext iPhone`)

| User Job | Screen / App | The Screen's One Question | Primary Action |
|---|---|---|---|
| Arrange up to 10 mesh screens, matrix shares, & wake sleeping PCs | **Multi-device** (`Mesh` Global) | Which mesh peers share screens/clipboard/power and who manages them? | Snap Screen Map / Toggle Matrix / Approve Manager / Wake-on-LAN |
| Control media, dev CI/agents/quotas, OBS, & brightness/mixer from one pad | **Deck** (Computer Scope) | Which preset pad and live telemetry/OBS controls do I need right now? | Switch Preset / Apply Layout Space / Trigger Tile / Control OBS |
| Hand off browser tabs, timestamped YouTube videos, & live documents | **ReZume** (Computer Scope) | What tab, video, or TLS-WebDAV document can I pick up seamlessly? | Stage Offer / Accept or Decline Preview / Select Window / Live Edit |
| Configure `konnextd` system service elevation & portable mode status | **Login & admin / UAC** (Computer Scope) | Is `konnextd` authorized for login/greeter/UAC control or running Portable? | Select `Off` / `Simple` / `SystemWide` / Probe IPC & Readiness |
| Lock automatically when walking away & unlock via phone biometrics | **Phone unlock** (Computer Scope) | Is my phone within BLE RSSI range and ready to verify biometric unlock? | Configure Proximity RSSI & Grace / Send Challenge / Approve or Deny |
| Receive AirPlay mirroring/audio & expose sandboxed SMB2 shares to iOS | **AirPlay & SMB** (Computer Scope) | Are AirPlay streaming and local SMB2 shares active with PIN/token security? | Toggle AirPlay / Set 4-digit PIN / Toggle SMB / Regenerate Password |
| Sideload `.ipa` builds on free Apple ID & relay USB iPhone screen/touch | **Konnext iPhone** (Computer Scope) | Is my iPhone connected over `usbmuxd` or ready for 7-day IPA signing? | Sign & Stage IPA / Probe USB Devices / Toggle USB Stream & Mesh Share |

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
6. **Desktop Phone Scope & Incoming Call Popup (`PageScope::Phone`):**
   - The 6 Desktop Phone pages (`Messages`, `Calls`, `Photos`, `Phone Files`, `Phone Screen`, `Phone Apps`) remain hidden from the desktop sidebar and `Ctrl/Cmd+K` Quick Search unless a paired `Android` or `iOS` peer is active/selected.
   - Whenever `CallState::Ringing` arrives, an accessible top Incoming Call Popup Banner (`Answer` / `Decline` + caller identity + `BT HFP` badge) appears regardless of active page without stealing destructive keyboard focus.
7. **Adaptive Mobile & Tablet Layout Rules (`< 600dp` vs `>= 600dp`):**
   - **Compact Width (`< 600dp`, phones):** Single-column scrolling layout (`16dp` horizontal margin, `12dp` card gap), `4`-item bottom navigation bar (`Overview`, `Remote`, `Files`, `Settings`, `80dp` height, minimum `48x48dp` hit targets), full-width cards (`16dp` corner radius in Material 3; `12pt` inset grouped corners in Cupertino), and safe-area-inset primary actions.
   - **Expanded Width (`>= 600dp`, Android tablets, foldables, iPad):** Left navigation rail (`88dp` compact / `220dp` expanded with `+35%` 7-language label headroom) paired with a two-column split workspace (`40%` peer/thread/album list + `60%` detail/control pane), rendering QR + 6-digit SAS side-by-side and Pinch-Zoom touchpad + ISO/US virtual keyboard together.
8. **Android TV 10-Foot & D-Pad Focus Rules:**
   - **10-Foot Legibility & Safe Overscan:** `1920x1080` baseline canvas with `48px` horizontal / `36px` vertical TV overscan padding, `18sp` minimum body text, `24sp` card headings, and `32sp` screen headers.
   - **Unmistakable D-pad Focus Ring:** Focused `FocusScope` elements must display a `3px` high-contrast focus border (`#ffd54f`, **13.39:1** on window / **11.98:1** on card) and `1.04x` scale/elevation cue — never color-only or subtle opacity shifts.
   - **Deterministic Spatial Navigation:** `Up`/`Down`/`Left`/`Right` traverse the rail and 4 TV canvases (`Screen Viewer`, `File Shelf Receiver`, `Remote Cursor Pad`, `Pairing (QR + 6-digit SAS)`) plus `Settings` with zero focus traps; `Return`/`Enter` activates, and `Escape`/`Back` returns cleanly to the TV rail.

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

---

## Mobile & TV Design Token Profiles (`slint 1.19` — Measured via `color.py`)

All hex tokens below were measured directly with `ui-design/scripts/color.py` and satisfy WCAG AA (`>= 4.5:1` for all text, controls, status tones, and TV focus indicators). Pairing QR codes retain `#111111` ink on `#ffffff` quiet zone (**18.88:1**) across all mobile and TV themes.

### 1. Material 3 (Android 10+ — `konnext-mobile`)
- **Surface Language:** `16dp` rounded surface cards (`1px` tonal outline), pill status badges, bottom bar `< 600dp` / navigation rail `>= 600dp`, Material Ripple touch feedback (`>= 48dp` targets).
- **Light Mode Measured Contrast (`color.py`):**

| Token / Pair | Foreground | Background | Measured Contrast |
|---|---|---|---|
| Primary text on Window | `#191c20` | `#f7f9fc` | **16.21:1** |
| Primary text on Card | `#191c20` | `#ffffff` | **17.10:1** |
| Muted text on Window / Card | `#44474f` | `#f7f9fc` / `#ffffff` | **8.81:1** / **9.29:1** |
| Accent on Window | `#0b57d0` | `#f7f9fc` | **6.05:1** |
| Primary button text / bg | `#ffffff` | `#0b57d0` | **6.39:1** |
| Success / Warning on Card | `#146c2e` / `#8a5300` | `#ffffff` | **6.53:1** / **6.33:1** |
| Danger on Window | `#b3261e` | `#f7f9fc` | **6.20:1** |

- **Dark Mode Measured Contrast (`color.py`):**

| Token / Pair | Foreground | Background | Measured Contrast |
|---|---|---|---|
| Primary text on Window | `#e2e2e9` | `#111318` | **14.41:1** |
| Primary text on Card | `#e2e2e9` | `#1d2026` | **12.66:1** |
| Muted text on Window / Card | `#b8bcc8` | `#111318` / `#1d2026` | **9.79:1** / **8.60:1** |
| Accent on Window | `#a8c7fa` | `#111318` | **10.81:1** |
| Primary button text / bg | `#062e6f` | `#a8c7fa` | **7.50:1** |
| Success / Warning on Card | `#6dd58c` / `#ffb951` | `#1d2026` | **8.97:1** / **9.57:1** |
| Danger on Window | `#f2b8b5` | `#111318` | **10.88:1** |

### 2. Cupertino (iOS / iPadOS 16+ — `konnext-mobile`)
- **Surface Language:** `12pt` inset grouped list cards (`#c6c6c8` / `#38383a` hairline dividers), translucent tab/navigation header bars, bottom tab bar `< 600dp` / iPad sidebar split `>= 600dp`.
- **Light Mode Measured Contrast (`color.py`):**

| Token / Pair | Foreground | Background | Measured Contrast |
|---|---|---|---|
| Primary text on Window | `#1c1c1e` | `#f2f2f7` | **15.25:1** |
| Primary text on Card | `#1c1c1e` | `#ffffff` | **17.01:1** |
| Muted text on Window / Card | `#5c5c60` | `#f2f2f7` / `#ffffff` | **5.97:1** / **6.66:1** |
| Accent on Window | `#005ec4` | `#f2f2f7` | **5.54:1** |
| Primary button text / bg | `#ffffff` | `#005ec4` | **6.18:1** |
| Success / Warning on Card | `#176f37` / `#8f5600` | `#ffffff` | **6.24:1** / **6.00:1** |
| Danger on Window | `#c81d25` | `#f2f2f7` | **5.14:1** |

- **Dark Mode Measured Contrast (`color.py`):**

| Token / Pair | Foreground | Background | Measured Contrast |
|---|---|---|---|
| Primary text on Window | `#f5f5f7` | `#000000` | **19.29:1** |
| Primary text on Card | `#f5f5f7` | `#1c1c1e` | **15.63:1** |
| Muted text on Window / Card | `#a1a1a6` | `#000000` / `#1c1c1e` | **8.16:1** / **6.61:1** |
| Accent on Window | `#4da6ff` | `#000000` | **8.21:1** |
| Primary button text / bg | `#ffffff` | `#0060df` | **5.62:1** |
| Success / Warning on Card | `#4ce07a` / `#ffd60a` | `#1c1c1e` | **9.93:1** / **12.05:1** |
| Danger on Window | `#ff6961` | `#000000` | **7.45:1** |

### 3. Android TV Dark (10-Foot Material TV — `konnext-tv`)
- **Surface Language:** Deep living-room dark canvas (`#0e1117`), `16px` card radius, `48px`/`36px` TV overscan safe insets, `3px` high-visibility `#ffd54f` D-pad focus ring.
- **Dark Mode Measured Contrast (`color.py`):**

| Token / Pair | Foreground | Background | Measured Contrast |
|---|---|---|---|
| Primary text on Window | `#f3f6fc` | `#0e1117` | **17.46:1** |
| Primary text on Card | `#f3f6fc` | `#181d26` | **15.61:1** |
| Muted text on Window / Card | `#b4bccb` | `#0e1117` / `#181d26` | **9.90:1** / **8.85:1** |
| Accent on Window | `#7cb8ff` | `#0e1117` | **9.14:1** |
| Primary button text / bg | `#071b36` | `#7cb8ff` | **8.33:1** |
| D-pad focus ring on Window / Card | `#ffd54f` | `#0e1117` / `#181d26` | **13.39:1** / **11.98:1** |
| Success / Warning on Card | `#64e391` / `#ffca28` | `#181d26` | **10.41:1** / **11.05:1** |
| Danger on Window | `#ff7b72` | `#0e1117` | **7.49:1** |
