import Foundation
import Security

protocol SecretStore: AnyObject {
    func get(_ account: String) -> Data?
    func set(_ data: Data, for account: String)
    func delete(_ account: String)
}

final class MemoryStore: SecretStore {
    private var items: [String: Data] = [:]
    func get(_ account: String) -> Data? { items[account] }
    func set(_ data: Data, for account: String) { items[account] = data }
    func delete(_ account: String) { items[account] = nil }
}

/// Keychain, this device only. Values are never logged.
final class KeychainStore: SecretStore {
    private let service = "app.kratos.mobile"

    private func query(_ account: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: account]
    }

    func get(_ account: String) -> Data? {
        var q = query(account)
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        return SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess ? out as? Data : nil
    }

    func set(_ data: Data, for account: String) {
        delete(account)
        var q = query(account)
        q[kSecValueData as String] = data
        q[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(q as CFDictionary, nil)
    }

    func delete(_ account: String) { SecItemDelete(query(account) as CFDictionary) }
}
