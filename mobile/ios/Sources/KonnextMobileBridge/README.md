# KonnextMobileBridge (UniFFI Swift Bindings Target)

This Swift package target houses the Swift FFI surface generated from `crates/konnext-mobile-bridge` via `uniffi-bindgen`:

```bash
cargo build -p konnext-mobile-bridge --target aarch64-apple-ios
cargo build -p konnext-mobile-bridge --target aarch64-apple-ios-sim
cargo build -p konnext-mobile-bridge
cargo run -p konnext-mobile-bridge --bin uniffi-bindgen --features bindgen-cli -- \
  generate --library ../../target/debug/libkonnext_mobile_bridge.dylib \
  --language swift --out-dir Sources/KonnextMobileBridge
mv Sources/KonnextMobileBridge/konnext_mobile_bridgeFFI.h \
  Sources/KonnextMobileBridgeFFI/include/konnext_mobile_bridgeFFI.h
mv Sources/KonnextMobileBridge/konnext_mobile_bridgeFFI.modulemap \
  Sources/KonnextMobileBridgeFFI/include/module.modulemap
```

`KonnextIos` wraps these UniFFI exports (`KonnextIosBridge`, `IosBridgeConfig`, `MobileFlavorKind`, `PhoneNetTunnelStats`, `PairingQrBundle`, `KeychainRecordRequest`, `PhotoBackupDecision`, `BleWakeFrame`, `IosBridgeError`) inside native `Security`, `LocalAuthentication`, `ReplayKit`, `FileProvider`, `AppIntents`, `CoreBluetooth`, and `NetworkExtension` adapters.
