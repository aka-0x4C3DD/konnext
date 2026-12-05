import Foundation
import LocalAuthentication
import Security

public enum KeychainStoreError: Error, Equatable {
    case emptyInput
    case authenticationUnavailable
    case osStatus(Int32)
}

public final class KeychainBiometricStore {
    public static let serviceName = "org.konnext.Konnext.keychain"

    public init() {}

    public func buildProtectedQuery(account: String, requireBiometry: Bool) throws -> [String: Any] {
        guard !account.isEmpty else {
            throw KeychainStoreError.emptyInput
        }
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.serviceName,
            kSecAttrAccount as String: account,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        ]
        if requireBiometry {
            var error: Unmanaged<CFError>?
            if let access = SecAccessControlCreateWithFlags(
                nil,
                kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                .userPresence,
                &error
            ) {
                query[kSecAttrAccessControl as String] = access
            }
        }
        return query
    }

    public func storeProtectedSecret(account: String, secretData: Data, requireBiometry: Bool = true) throws {
        guard !account.isEmpty, !secretData.isEmpty else {
            throw KeychainStoreError.emptyInput
        }
        let deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.serviceName,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(deleteQuery as CFDictionary)

        var addQuery = try buildProtectedQuery(account: account, requireBiometry: requireBiometry)
        addQuery[kSecValueData as String] = secretData
        let status = SecItemAdd(addQuery as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw KeychainStoreError.osStatus(status)
        }
    }

    public func canAuthenticateWithBiometrics() -> Bool {
        let context = LAContext()
        var err: NSError?
        return context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &err)
    }

    public func authenticateUser(reason: String, completion: @escaping (Bool) -> Void) {
        let context = LAContext()
        var err: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &err) else {
            completion(false)
            return
        }
        context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { success, _ in
            completion(success)
        }
    }
}
