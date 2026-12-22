import Foundation
import Security

protocol SecretStore: AnyObject {
    func get(_ account: String) -> Data?
    @discardableResult func set(_ data: Data, for account: String) -> Bool
    func delete(_ account: String)
}

final class MemoryStore: SecretStore {
    private var items: [String: Data] = [:]
    func get(_ account: String) -> Data? { items[account] }
    @discardableResult func set(_ data: Data, for account: String) -> Bool {
        items[account] = data
        return true
    }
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

    @discardableResult func set(_ data: Data, for account: String) -> Bool {
        delete(account)
        var q = query(account)
        q[kSecValueData as String] = data
        q[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        return SecItemAdd(q as CFDictionary, nil) == errSecSuccess
    }

    func delete(_ account: String) { SecItemDelete(query(account) as CFDictionary) }
}
