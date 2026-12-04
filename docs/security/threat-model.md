# Konnext Threat Model (STRIDE)

**Scope:** All Konnext network protocols, pairing flows, local key storage, OS input/clipboard/filesystem bridges, and privileged system services (`org.konnext.Konnext`).

---

## Trust Boundaries

1. **Untrusted Network Boundary:** UDP `47900` (QUIC), UDP `47901` (LAN discovery), mDNS-SD `_konnext._udp.local.`, and optional Tailscale interfaces. Any host on the local subnet can send discovery probes or initiate unauthenticated pairing attempts.
2. **Paired Peer Boundary:** Authenticated peer with a pinned Ed25519 certificate fingerprint. Trusted **only** for the explicit capabilities currently enabled in its local `CapabilitySet`.
3. **Host OS / Filesystem Boundary:** Receive directory for incoming transfers/File Shelf, local clipboard (which may contain password-manager secrets), OS Keyring (`Secret Service` / Credential Manager / Keychain / Keystore), and desktop input injection APIs.
4. **Privileged System Boundary (Phase 4 `konnextd`):** Lock screen / login greeter / UAC elevation paths.

---

## STRIDE Threat Matrix & Mandatory Controls

| Category | Threat | Mandatory Control (Verified in Tests) |
|---|---|---|
| **Spoofing** | Rogue LAN device impersonates a paired peer or intercepts pairing | **1.** Long-term Ed25519 identity keypair + self-signed X.509 cert (`rcgen`), private key stored in OS Keyring (`keyring`, `0600` file fallback only when headless without keyring).<br>**2.** Mutual TLS on QUIC (`quinn` + `rustls`) verifying exact pinned DER cert digest on every connection.<br>**3.** **SPAKE2 PAKE + 6-digit SAS** verification on initial pairing so passive eavesdroppers and active LAN MITM cannot forge trust. |
| **Tampering** | Modified packets, corrupted file chunks, or symlink path-escape in File Shelf | **1.** All QUIC frames are AEAD-authenticated; file transfers compute streaming **BLAKE3** over every range into `.part` temp files and atomically rename only on full digest match.<br>**2.** Receive-folder sandboxing: strip/reject `..`, drive prefixes, absolute paths, NUL bytes, and symlinks resolving outside canonicalized receive root (`~/Downloads/Konnext`). Per-peer `"Auto-accept files"` defaults to prompt-first or enforces a configurable size cap (`2 GiB` default, prompting above cap). |
| **Repudiation** | Silent/unwanted remote control, power commands, or unlock actions | **1.** Every peer action requires explicit `Capability` authorization (`CapabilitySet::require(cap)`) checked at the protocol dispatch boundary.<br>**2.** Security-sensitive transitions (pairing accept/reject, capability grant/revoke, power/unlock commands) emit structured `tracing` audit events and native OS notifications. |
| **Information Disclosure** | Password-manager secrets leaked over clipboard sync; unintended internet exposure | **1.** **Sensitive Clipboard Guard:** Ignore clipboard updates carrying concealment hints (`x-kde-passwordManagerHint`, Windows `ExcludeClipboardContentFromMonitorProcessing` / `CanIncludeInClipboardHistory`, macOS `org.nspasteboard.ConcealedType`).<br>**2.** Default bind limited to private LAN / Tailscale interfaces (no `0.0.0.0` WAN exposure without explicit opt-in) and per-direction clipboard/file toggles. |
| **Denial of Service** | Unauthenticated pairing spam, QUIC amplification, oversized clipboard/memory OOM | **1.** Exponential backoff & per-IP/global pending-pairing cap on unauthenticated `PairRequest`s.<br>**2.** QUIC Retry address validation (`quinn` stateless retry) against spoofed UDP floods.<br>**3.** Hard frame size caps (`postcard` decode limit, configurable max clipboard image size default 16 MiB, bounded channel queues). |
| **Elevation of Privilege** | Compromise of a paired peer escalates to UAC/login unlock or arbitrary shell execution | **1.** Raw/unpaired peers start at `CapabilitySet::empty()`. Interactive pairing consent offers explicit checkboxes initialized to `CapabilitySet::default_desk()` (`Kvm \| Clipboard \| Files` only); `Screen`, `Audio`, `Camera`, `Power`, `Unlock`, and remote terminal (`Phase 2`) remain unchecked and opt-in.<br>**2.** Stuck-modifier safety: both `ModifierGuard` (disconnect/focus loss release-all) and `StatefulModifierMapper` (tracks exact target scancode emitted on `key_down` so releasing always frees the same target modifier even if remapping settings change mid-press) prevent stuck keys.<br>**3.** `unsafe_op_in_unsafe_fn = "deny"` across workspace; Flatpak sandbox isolates GUI from host root. |
| **Drop & Notification Privacy** | Oversized Drop spam, OTP 2FA leakage over clipboard sync, or command injection via URL/folder launcher or updater | **1.** `Drop` entries enforce `Capability::Clipboard`, a `8000` Unicode scalar / `32 KiB` frame ceiling, `<= 5 MiB` quick-file cap (gated by `Capability::Files`), `Uuid` deduplication, tombstone deletion, and `0600` Unix storage permissions (`drop.json`).<br>**2.** Extracted 2FA OTPs are copied locally while updating `last_local_clip_hash` so OTP secrets are never re-broadcast to peers or written into outbound clipboard history.<br>**3.** `About › Updates` queries only `https://api.github.com/repos/aka-0x4C3DD/konnext/releases/latest` over verified TLS (`rustls` + native OS trust roots), validates returned release `html_url` prefixes (`https://github.com/aka-0x4C3DD/konnext/`), and never executes unsigned binaries; `open_dir_in_os` and `open_konnext_github_url` reject arbitrary schemes, shell metacharacters, and non-existent paths.<br>**4.** Rolling logs (`<config_dir>/logs/konnext.log`, `2 MiB` rotation, `0600` Unix mode) exclude SAS codes, OTPs, PEM private keys, and clipboard/Drop bodies. |

---

## Phase 2 STRIDE Controls (Media / Virtual / Terminal)

Wire enforcement is uniform: every `Envelope` maps to a `Capability` via `Envelope::required_capability()`, and the dispatcher calls `CapabilitySet::require(cap)` for every message where `Envelope::is_host_request()` is true (and for `KvmDatagram::required_capability()`) before touching any OS resource. `Envelope::validate()` bounds-checks every Phase 2 payload on encode **and** decode.

| Category | Threat | Mandatory Control (Verified in Tests) |
|---|---|---|
| **Elevation of Privilege** | Paired peer opens a remote shell | **`Capability::Terminal` (`1 << 8`) is never in `CapabilitySet::default_desk()`** and needs an explicit grant **plus** a host-side `Terminal` module toggle (off by default). Each `PtyOpenRequest` is answered by a `PtyOpenDecision` after host approval; the peer cannot name an executable (the host picks the login shell). |
| **Denial of Service** | PTY fork/flood, huge frames | PTY resource limits: max concurrent sessions per peer, `MAX_PTY_CHUNK_BYTES` (32 KiB) per message, dimensions `<= 1000`, bounded output queue with back-pressure, session killed on peer disconnect or capability revoke. Screen/camera frames `<= 8 MiB` (`MAX_FRAME_PAYLOAD_BYTES`), audio `<= 64 KiB`, `MAX_VIRTUAL_DISPLAYS = 10`, `MAX_SHARED_FOLDERS = 10`, manifests `<= 64` records per part. |
| **Tampering** | Drive path escape / lost edits / corrupt sync | Drive operates only inside canonicalized shared-folder roots (`relative_path` rejects empty, absolute, `..`, `.`, `//`, `\`, NUL, symlink escape, `<= 512` bytes — enforced at the wire layer and again at the FS layer). Every file is BLAKE3-verified (`.part` + atomic rename). `{device_id: counter}` version vectors; deletions never beat edits; conflicts keep both files as conflict copies. Deletions go to the **OS Trash** (`trash`), never `unlink`/`remove_file` on user synced files. |
| **Spoofing / Info Disclosure** | Unauthenticated LAN client mounts a share | `Mount` endpoints (WebDAV/SFTP/FUSE) require `Capability::Files`, bind to private LAN/loopback only, serve a single sandboxed share root, require a per-offer random token (only `auth_token_hash` BLAKE3 travels in `MountEndpointInfo`; compared in constant time), honor `read_only`, and are torn down on `MountRevoke`, unpair, or revoke. |
| **Information Disclosure** | Silent screen/audio/camera capture | `Screen`, `Audio`, and `Camera` are never in `default_desk()`; each stream start (`ScreenStreamStart`, `AudioConfig`, `CameraControl`) is `require`d at dispatch, needs the OS permission flow (XDG ScreenCast/Camera portal, macOS TCC, Windows privacy) and shows a persistent "being shared" indicator + native notification; stopping or revoking tears the stream down. |
| **Elevation of Privilege** | Peer injects gamepad input without KVM rights | `KvmDatagram::GamepadInput` requires `Capability::Kvm`; `controller_id`/`seq` ordering drops stale datagrams; virtual-display and window-move commands require `Capability::Screen`. |
| **Repudiation** | Unattributed Phase 2 actions | Terminal open/close, mount offer/revoke, screen/audio/camera start/stop, and Drive conflict creation emit structured `tracing` audit events (never logging terminal bytes, tokens, or file contents). |

---

## Phase 2.5 STRIDE Controls (Off-Network BLE / Wi-Fi Direct, Persistent Clipboard, Shell/Edge Hooks & Drivers)

| Category | Threat | Mandatory Control |
|---|---|---|
| **Spoofing / Eavesdropping** | Unauthenticated Bluetooth LE peer or rogue Wi-Fi Direct station spoofs a paired device | BLE GATT (`blepipe`) and Wi-Fi Direct (`netlink`) carry the same SPAKE2 + pinned Ed25519 certificate identity handshake and AEAD session framing (`HKDF-SHA256` per-session keys + 64-packet replay window) — OS Bluetooth MAC addresses or SSIDs alone never grant trust or capabilities. |
| **Information Disclosure** | Persistent clipboard history exposes secrets on disk | Persistent clipboard history (`1 day – 1 year` configurable TTL) is encrypted at rest using an AEAD key stored in the OS Keyring (`keyring`), enforces `0600` Unix permissions, purges expired entries automatically, and **never persists items flagged by concealed-MIME guards or 2FA OTP extraction**. |
| **Command Injection** | Crafty filenames or hostnames passed to `"Send with Konnext"` context menus, drag-across-edge drops, or `ssh konnext` config writer | File-manager extensions pass canonical paths strictly as argv arrays (never shell strings), validate target peer fingerprints, and the `~/.ssh/config` `Host konnext` helper validates loopback/private host, integer port, and `IdentityFile` permissions (`0600`) with zero shell interpolation. |
| **Elevation of Privilege** | Windows/macOS virtual drivers or debug inspection leak host state | External virtual driver helpers (`ViGEmBus`, Windows IDD, `CMIOExtension`) only accept packets from `Capability::{Kvm, Screen, Camera}`-authorized streams and tear down virtual devices cleanly when revoked/disconnected; the `Debug` view redacts keys, tokens, OTPs, and clipboard contents. |

