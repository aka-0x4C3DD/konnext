# KonnextMobileBridge (UniFFI Swift Bindings Target)

This Swift package target houses the Swift FFI surface generated from `crates/konnext-mobile-bridge` via `uniffi-bindgen`:

```bash
cargo build -p konnext-mobile-bridge --target aarch64-apple-ios
cargo build -p konnext-mobile-bridge --target aarch64-apple-ios-sim
cargo build -p konnext-mobile-bridge
cargo run -p konnext-mobile-bridge --bin uniffi-bindgen --features bindgen-cli -- \
  generate --library ../../target/debug/libkonnext_mobile_bridge.dylib \
  --language swift --out-dir Sources/KonnextMobileBridgeGenerated
```

`KonnextIos` wraps these UniFFI exports (`KonnextIosBridge`, `IosBridgeConfig`, `MobileFlavorKind`, `PhoneNetTunnelStats`, `PairingQrBundle`, `KeychainRecordRequest`, `PhotoBackupDecision`, `BleWakeFrame`, `IosBridgeError`) inside native `Security`, `LocalAuthentication`, `ReplayKit`, `FileProvider`, `AppIntents`, `CoreBluetooth`, and `NetworkExtension` adapters.
