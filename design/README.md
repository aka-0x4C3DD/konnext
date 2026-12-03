# Konnext Design System & Jobs Map

Konnext renders via `iced 0.14` (desktop) and `slint 1.19` (mobile/TV) while adapting dynamically at runtime to the user's host OS/desktop environment. All UI tokens live here; screens compose kit primitives and never hardcode ad-hoc hex colors or spacing.

---

## Jobs Map (Phase 1 Desktop Screens)

| User Job | Screen | The Screen's One Question | Primary Action |
|---|---|---|---|
| Check connected desk status & act quickly | **Overview** | What is connected right now and what can I send immediately? | Send clipboard / Drop file to peer |
| Find, pair, or unpair nearby devices | **Connection** | Which devices are reachable and which are trusted? | Pair via 6-digit SAS / QR |
| Arrange screens and cross edges smoothly | **Monitor Map & KVM** | Where does my pointer go when I push past a screen edge? | Drag monitor onto edge / Set jump hotkey |
| Control & inspect shared clipboard | **Clipboard** | What is syncing right now and what did I copy recently? | Toggle send/receive / Copy history item |
| Send, receive, and stage files across peers | **Files & File Shelf** | Where are my files going and are they verified? | Pick files / Drop onto File Shelf |
| Customize look, device name, & ACL defaults | **General & Appearance** | How does Konnext look and behave on this machine? | Choose Auto or preview OS style |
| Jump straight to any setting or peer | **Quick Search (`Ctrl/Cmd+K`)** | What setting or device do I want to open right now? | Select matching command/page |

### UI States & Accessibility Rules
- Every screen implements explicit **First-Use / Empty**, **Loading / Discovering**, **Ready**, **Error (with retry)**, and **Permission Denied (portal/firewall hint)** states (`ui-states`).
- **Weight does not mark state** (status is carried by color + icon/shape + plain text, never bold-on-error alone).
- Interactive controls inside forms use crisp desktop-appropriate corners; pills are reserved for status tags/badges.
- Every foreground/background token pair meets **WCAG AA (`>= 4.5:1` for text)**, measured via `ui-design/scripts/color.py`.

---

## Desktop Design Token Profiles

### 1. GNOME Adwaita (Linux GNOME — Default on `XDG_CURRENT_DESKTOP=GNOME`)
- **Surface Language:** Opaque neutral window canvas, elevated `boxed-list` cards (`12px` radius, `1px` subtle separator), `6px` button radius, headerbar with split sidebar (`240px`), pill switches, `Cancel / Primary` split header actions.
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#fafafa`, Card `#ffffff`, Text `#1e1e1e` (**15.97:1**), Muted `#5e5c64` (**6.31:1**), Accent text `#1c71d8` (**4.57:1**), Primary btn `#1c71d8` / `#ffffff` (**4.77:1**), Danger `#c01c28` (**5.85:1**), Success `#1b6b43` (**6.23:1**), Warning `#8a5a00` (**5.68:1**).
  - Dark: Window `#242424`, Card `#303030`, Text `#ffffff` (**15.52:1**), Muted `#9a9996` (**5.45:1**), Accent text `#78aeed` (**6.71:1**), Primary btn `#1c71d8` / `#ffffff` (**4.77:1**), Danger `#ff7b63` (**6.11:1**), Success `#57e389` (**9.43:1**), Warning `#f8e45c` (**12.01:1**).

### 2. KDE Breeze (Linux KDE Plasma — Syncs `~/.config/kdeglobals`)
- **Surface Language:** Crisp `4px` radii on cards and controls, `1px` hairline frames, Breeze active selection wash with left accent stripe, server-side titlebar, `OK / Cancel` left-to-right button order.
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#eff0f1`, Card `#fcfcfc`, Text `#232629` (**13.33:1**), Muted `#5d656b` (**5.20:1**), Accent text `#1d70b8` (**4.53:1**), Primary btn `#1b6b9e` / `#ffffff` (**5.76:1**), Danger `#b32433` (**5.72:1**).
  - Dark: Window `#1b1e20`, Card `#232629`, Text `#fcfcfc` (**16.33:1**), Muted `#a1a9b1` (**7.04:1**), Accent text `#3daee9` (**6.73:1**), Primary btn `#3daee9` / `#1b1e20` (**6.73:1**), Danger `#f44336` (**4.55:1**).

### 3. Windows 11 Fluent 2 (Windows — + System Mica Backdrop)
- **Surface Language:** `8px` card / `4px` control radii, NavigationView left rail (`220px`) with `3px` vertical accent pill, `1px` card stroke, Mica-tinted window backdrop (`window-vibrancy`).
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#f3f3f3`, Card `#ffffff`, Text `#1b1b1b` (**15.52:1**), Muted `#5c5c5c` (**6.03:1**), Accent text `#005fb8` (**5.68:1**), Primary btn `#0067c0` / `#ffffff` (**5.67:1**), Danger `#c42b1c` (**5.10:1**).
  - Dark: Window `#202020`, Card `#2c2c2c`, Text `#ffffff` (**16.29:1**), Muted `#b4b4b4` (**7.86:1**), Accent text `#60cdff` (**9.06:1**), Primary btn `#60cdff` / `#000000` (**11.67:1**), Danger `#ff99a4` (**8.03:1**).

### 4. macOS HIG (macOS 13+ — + `NSVisualEffectView` Sidebar Vibrancy)
- **Surface Language:** `10px` inset grouped settings boxes, `6px` control radius, translucent vibrant sidebar (`220px`) with traffic-light top safe inset (`28px`), compact `13px` system scale, `Cancel / Primary` right-aligned.
- **Palette (Light / Dark) & Measured Contrast (`color.py`):**
  - Light: Window `#f5f5f7`, Card `#ffffff`, Text `#1d1d1f` (**15.46:1**), Muted `#636366` (**5.50:1**), Accent text `#0066cc` (**5.11:1**), Primary btn `#0066cc` / `#ffffff` (**5.57:1**), Danger `#d70015` (**4.94:1**).
  - Dark: Window `#1e1e1e`, Card `#2c2c2e`, Text `#f5f5f7` (**15.31:1**), Muted `#a1a1a6` (**6.48:1**), Accent text `#409cff` (**5.89:1**), Primary btn `#0060df` / `#ffffff` (**5.62:1**), Danger `#ff6961` (**5.91:1**).

### Optional Subtle Glass Mode
- Toggleable in `General › Appearance` (`Off` by default for crisp native readability; `On` enables translucent card surface washes over OS vibrancy on Windows/macOS and muted alpha surfaces on Linux).
