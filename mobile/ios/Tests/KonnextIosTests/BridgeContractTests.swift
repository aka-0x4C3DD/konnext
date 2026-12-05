import Foundation
import XCTest
@testable import KonnextIos
@testable import KonnextMobileBridge

final class BridgeContractTests: XCTestCase {
    func testPairQrAndConstantTimeSasMatchProtocolContract() throws {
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
        XCTAssertTrue(KonnextIosRuntime.verifySasConstantTime(lhs: "482910", rhs: "482910"))
        XCTAssertFalse(KonnextIosRuntime.verifySasConstantTime(lhs: "482910", rhs: "482911"))
        XCTAssertFalse(KonnextIosRuntime.verifySasConstantTime(lhs: "12345", rhs: "12345"))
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
}
