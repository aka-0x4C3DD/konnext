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
| **Elevation of Privilege** | Compromise of a paired peer escalates to UAC/login unlock or arbitrary shell execution | **1.** Raw/unpaired peers start at `CapabilitySet::empty()`. Interactive pairing consent offers explicit checkboxes initialized to `CapabilitySet::default_desk()` (`Kvm | Clipboard | Files` only); `Screen`, `Audio`, `Camera`, `Power`, `Unlock`, and remote terminal (`Phase 2`) remain unchecked and opt-in.<br>**2.** Stuck-modifier safety: on KVM focus loss or disconnect, immediately release all held remote modifier keys.<br>**3.** `unsafe_op_in_unsafe_fn = "deny"` across workspace; Flatpak sandbox isolates GUI from host root. |
