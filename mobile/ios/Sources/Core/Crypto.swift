import CryptoKit
import Foundation

enum LinkError: Error, Equatable, LocalizedError {
    case server(String)
    case badMac
    case timeout
    case closed
    case frame
    case tooLarge
    case refused(String)
    case proto(String)
    case unpaired
    case storage
    case noQuote

    /// An error frame before the handshake is unauthenticated: keep only codes the protocol names.
    static func handshake(code: Any?) -> LinkError {
        let known = ["version", "unknown", "expired", "auth", "busy"]
        guard let code = code as? String, known.contains(code) else { return .server("error") }
        return .server(code)
    }

    /// Plain words for people; codes and protocol detail stay out of the UI.
    var errorDescription: String? {
        switch self {
        case .server(let c):
            switch c {
            case "unknown": return "The PC does not know this phone. Pair again."
            case "expired": return "That pairing code expired. Show a new one on the PC."
            case "auth": return "The PC did not accept this phone. Pair again."
            case "version": return "The PC and phone apps are different versions. Update both."
            case "busy": return "The PC is busy. Try again in a moment."
            case "screen_off": return "Allow screen viewing on the PC, under Phone in its settings."
            default: return "The PC could not do that."
            }
        case .badMac: return "That PC could not prove who it is. Pair again."
        case .timeout: return "The PC did not answer in time."
        case .closed: return "The link to the PC dropped."
        case .frame, .proto: return "The PC sent something this phone could not read. Update KRATOS on both."
        case .tooLarge: return "That is too large to send."
        case .refused(let why): return why
        case .unpaired: return "The PC removed this phone."
        case .noQuote: return "Your PC cannot read shared text yet. Update KRATOS on the PC."
        case .storage: return "This iPhone could not save the pairing. Unlock it, show a new code and try again."
        }
    }
}

/// KRATOS Link v1 key schedule and sealed frames. See mobile/protocol/PROTOCOL.md.
enum LinkCrypto {
    static func transcript(mode: String, id: String, epkPhone: Data, noncePhone: Data, epkPC: Data, noncePC: Data) -> Data {
        var d = Data("kratos-link-v1".utf8)
        d.append(0); d.append(Data(mode.utf8))
        d.append(0); d.append(Data(id.utf8))
        d.append(0)
        d.append(epkPhone); d.append(noncePhone); d.append(epkPC); d.append(noncePC)
        return Data(SHA256.hash(data: d))
    }

    struct Keys {
        let phoneToPC: Data
        let pcToPhone: Data
        let macPC: Data
        let macPhone: Data
    }

    static func sharedSecret(_ priv: P256.KeyAgreement.PrivateKey, peerX963: Data) throws -> Data {
        let pub = try P256.KeyAgreement.PublicKey(x963Representation: peerX963)
        let ss = try priv.sharedSecretFromKeyAgreement(with: pub)
        return ss.withUnsafeBytes { Data($0) }
    }

    static func derive(psk: Data, shared: Data, transcriptHash th: Data) -> Keys {
        let info = Data("kratos-link-v1 keys".utf8) + th
        let okm = HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: shared), salt: psk, info: info, outputByteCount: 128)
        let b = okm.withUnsafeBytes { Data($0) }
        return Keys(phoneToPC: b.subdata(in: 0..<32), pcToPhone: b.subdata(in: 32..<64),
                    macPC: b.subdata(in: 64..<96), macPhone: b.subdata(in: 96..<128))
    }

    static func mac(key: Data, th: Data) -> Data {
        Data(HMAC<SHA256>.authenticationCode(for: th, using: SymmetricKey(data: key)))
    }

    /// Constant-time comparison.
    static func macValid(_ mac: Data, key: Data, th: Data) -> Bool {
        HMAC<SHA256>.isValidAuthenticationCode(mac, authenticating: th, using: SymmetricKey(data: key))
    }
}

/// AES-256-GCM frames with an implicit per-direction counter. Any failure must close the link.
struct SealedChannel {
    private let sendKey: SymmetricKey
    private let recvKey: SymmetricKey
    private(set) var sendCounter: UInt64 = 0
    private(set) var recvCounter: UInt64 = 0

    init(sendKey: Data, recvKey: Data) {
        self.sendKey = SymmetricKey(data: sendKey)
        self.recvKey = SymmetricKey(data: recvKey)
    }

    private static func nonce(_ counter: UInt64) throws -> AES.GCM.Nonce {
        var be = counter.bigEndian
        var d = Data(count: 4)
        withUnsafeBytes(of: &be) { d.append(contentsOf: $0) }
        return try AES.GCM.Nonce(data: d)
    }

    mutating func seal(_ plain: Data) throws -> Data {
        let box = try AES.GCM.seal(plain, using: sendKey, nonce: Self.nonce(sendCounter))
        sendCounter += 1
        return box.ciphertext + box.tag
    }

    mutating func open(_ frame: Data) throws -> Data {
        guard frame.count >= 16 else { throw LinkError.frame }
        let ct = frame.subdata(in: frame.startIndex..<(frame.endIndex - 16))
        let tag = frame.subdata(in: (frame.endIndex - 16)..<frame.endIndex)
        do {
            let box = try AES.GCM.SealedBox(nonce: Self.nonce(recvCounter), ciphertext: ct, tag: tag)
            let plain = try AES.GCM.open(box, using: recvKey)
            recvCounter += 1
            return plain
        } catch {
            throw LinkError.frame
        }
    }
}
