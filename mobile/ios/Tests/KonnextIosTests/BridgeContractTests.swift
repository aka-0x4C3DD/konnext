import Foundation
import XCTest
@testable import KonnextIos
@testable import KonnextMobileBridge

final class BridgeContractTests: XCTestCase {
    func testPairQrAndConstantTimeSasInvokeRustUniFFI() throws {
        XCTAssertEqual(KonnextBridgeConstants.appId, "org.konnext.Konnext")
        XCTAssertEqual(KonnextBridgeConstants.protocolVersion, 1)

        let runtime = try KonnextIosRuntime(deviceId: "knx-ios-1", deviceName: "iPhone")
        let fp = String(repeating: "ab", count: 32)
        let bundle = try runtime.buildPairQr(
            fingerprintHex: fp,
            host: "192.168.1.40",
            port: 47900,
            sasCode: "482910",
            expiresUnixSecs: 1_893_456_000
        )
        XCTAssertEqual(
            bundle.uri,
            "konnext://pair?v=1&id=knx-ios-1&fp=\(fp)&addr=192.168.1.40:47900&sas=482910&exp=1893456000"
        )
        XCTAssertTrue(runtime.verifySas(lhs: "482910", rhs: "482910"))
        XCTAssertFalse(runtime.verifySas(lhs: "482910", rhs: "482911"))
        XCTAssertTrue(KonnextIosRuntime.verifySasConstantTime(lhs: "482910", rhs: "482910"))
        XCTAssertFalse(KonnextIosRuntime.verifySasConstantTime(lhs: "12345", rhs: "12345"))
    }

    func testRustUniFFIKeychainBleWakePhoneNetAndPhotoBackup() throws {
        let runtime = try KonnextIosRuntime(deviceId: "knx-ios-2", deviceName: "iPad Pro")
        let bridge = runtime.nativeBridge

        let key = Data(repeating: 0x42, count: 32)
        let secret = Data("konnext-ed25519-identity-seed".utf8)
        let sealed = try bridge.sealKeychainRecord(
            req: KeychainRecordRequest(account: "primary", keyBytes: key, secretBytes: secret)
        )
        let opened = try bridge.openKeychainRecord(
            account: "primary",
            keyBytes: key,
            sealedEnvelope: sealed
        )
        XCTAssertEqual(opened, secret)

        let fp = String(repeating: "cd", count: 32)
        let wakeBytes = try bridge.encodeBleWakeFrame(
            frame: BleWakeFrame(
                peerFingerprintHex: fp,
                wakeFlags: 0x03,
                counter: 7,
                payload: Data("wake".utf8)
            )
        )
        let decodedWake = try bridge.decodeBleWakeFrame(raw: wakeBytes)
        XCTAssertEqual(decodedWake.peerFingerprintHex, fp)
        XCTAssertEqual(decodedWake.counter, 7)

        bridge.setPhonenetState(active: true, cellularConnected: true)
        var ssrfPkt = Data(repeating: 0, count: 28)
        ssrfPkt[0] = 0x45
        ssrfPkt[3] = 28
        ssrfPkt[9] = 17
        ssrfPkt[12] = 10; ssrfPkt[13] = 8; ssrfPkt[14] = 0; ssrfPkt[15] = 2
        ssrfPkt[16] = 169; ssrfPkt[17] = 254; ssrfPkt[18] = 169; ssrfPkt[19] = 254
        ssrfPkt[22] = 0; ssrfPkt[23] = 80
        ssrfPkt[25] = 8
        XCTAssertThrowsError(try bridge.enqueuePhonenetOutbound(ipv4Packet: ssrfPkt))

        var publicPkt = ssrfPkt
        publicPkt[16] = 1; publicPkt[17] = 1; publicPkt[18] = 1; publicPkt[19] = 1
        publicPkt[22] = 0x01; publicPkt[23] = 0xBB
        try bridge.enqueuePhonenetOutbound(ipv4Packet: publicPkt)
        XCTAssertEqual(bridge.pollPhonenetOutbound(), publicPkt)
        XCTAssertEqual(bridge.phonenetStats().bytesTx, 28)
    }

    func testFileProviderSandboxRejectsTraversalAndStagesAtomically() throws {
        let tmp = FileManager.default.temporaryDirectory
            .appendingPathComponent("konnext-fp-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tmp) }

        let bridge = try FileProviderShareBridge(sandboxRoot: tmp)
        XCTAssertThrowsError(try bridge.resolveSafeDestination(relativePath: "../escape.txt"))
        XCTAssertThrowsError(try bridge.resolveSafeDestination(relativePath: "/etc/passwd"))

        let staged = try bridge.atomicStageFile(data: Data("hello".utf8), relativePath: "Inbox/note.txt")
        XCTAssertEqual(try Data(contentsOf: staged), Data("hello".utf8))
    }

    func testReplayKitH264PhoneNetSsrfGuardAndShortcuts() throws {
        let idr = Data([0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E, 0x00, 0x00, 0x01, 0x65, 0x88])
        let meta = try ReplayKitH264Validator.validateAnnexB(width: 1280, height: 720, data: idr)
        XCTAssertTrue(meta.isKeyframe)
        XCTAssertEqual(meta.nalCount, 2)
        XCTAssertThrowsError(try ReplayKitH264Validator.validateAnnexB(width: 1280, height: 720, data: Data([1, 2, 3])))

        XCTAssertTrue(PhoneNetPacketGuard.isBlockedSsrfDestinationIPv4([169, 254, 169, 254]))
        XCTAssertTrue(PhoneNetPacketGuard.isBlockedSsrfDestinationIPv4([127, 0, 0, 1]))
        XCTAssertFalse(PhoneNetPacketGuard.isBlockedSsrfDestinationIPv4([1, 1, 1, 1]))

        XCTAssertEqual(
            KonnextShortcutDispatcher.validateAndFormat(action: "toggle_phonenet", argument: "on"),
            "toggle_phonenet:on"
        )
        XCTAssertNil(KonnextShortcutDispatcher.validateAndFormat(action: "rm -rf /", argument: nil))
        XCTAssertEqual(KonnextBridgeConstants.bleServiceUUID, BleWakeEnvelope.serviceUuidString)
    }

    func testIssueReporterValidatesGithubUrlsAndRedactsViaRustUniFFI() throws {
        let raw = "-----BEGIN PRIVATE KEY-----\nSECRET\n-----END PRIVATE KEY-----\ntoken=abc&ok=1 /Users/alice/app AA:BB:CC:DD:EE:FF user@example.org"
        let scrubbed = KonnextIssueReporter.redactDiagnostics(raw)
        XCTAssertFalse(scrubbed.contains("SECRET"))
        XCTAssertFalse(scrubbed.contains("=abc"))
        XCTAssertFalse(scrubbed.contains("/Users/alice"))
        XCTAssertFalse(scrubbed.contains("AA:BB:CC:DD:EE:FF"))
        XCTAssertFalse(scrubbed.contains("user@example.org"))
        XCTAssertTrue(scrubbed.contains("ok=1"))

        let unconsented = try KonnextIssueReporter.buildValidatedIssueUrl(
            kind: "bug",
            title: "ReplayKit drop",
            diagnostics: "SHOULD_NOT_BE_SENT token=secret",
            includeLogsWithConsent: false
        )
        XCTAssertFalse(unconsented.absoluteString.contains("SHOULD_NOT_BE_SENT"))
        XCTAssertTrue(unconsented.absoluteString.hasPrefix("https://github.com/aka-0x4C3DD/konnext/issues/new?"))

        let consented = try KonnextIssueReporter.buildValidatedIssueUrl(
            kind: "feedback",
            title: "Shortcut action",
            diagnostics: "token=secret /Users/bob/app",
            includeLogsWithConsent: true
        )
        XCTAssertFalse(consented.absoluteString.contains("secret"))
        XCTAssertFalse(consented.absoluteString.contains("/Users/bob"))
        XCTAssertEqual(try KonnextIssueReporter.validateIssueUrl(consented.absoluteString), consented)

        XCTAssertThrowsError(try KonnextIssueReporter.validateIssueUrl("https://evil.example/aka-0x4C3DD/konnext/issues/new"))
        XCTAssertThrowsError(try KonnextIssueReporter.validateIssueUrl("https://github.com/aka-0x4C3DD/konnext/issues/new?title=%ZZ"))
        XCTAssertThrowsError(try KonnextIssueReporter.validateIssueUrl("https://github.com/aka-0x4C3DD/konnext/issues/new?title=bad space"))
    }
}
