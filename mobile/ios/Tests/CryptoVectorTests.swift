import CryptoKit
import XCTest
@testable import Kratos

final class CryptoVectorTests: XCTestCase {
    private func vectors() throws -> [String: Any] {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "vectors", withExtension: "json"),
                                "vectors.json missing from the test bundle (CI copies mobile/protocol/vectors.json)")
        return try XCTUnwrap(JSON.parse(try Data(contentsOf: url)))
    }

    private func b(_ o: [String: Any], _ k: String) throws -> Data {
        try XCTUnwrap(B64.fromURL(try XCTUnwrap(o[k] as? String)), k)
    }

    func testEveryHandshakeVector() throws {
        let v = try vectors()
        XCTAssertEqual(v["version"] as? Int, 1)
        let hs = try XCTUnwrap(v["handshakes"] as? [[String: Any]])
        XCTAssertEqual(hs.count, 2)
        for h in hs {
            let mode = try XCTUnwrap(h["mode"] as? String)
            let id = try XCTUnwrap(h["id"] as? String)
            let phone = try P256.KeyAgreement.PrivateKey(rawRepresentation: try b(h, "phone_private"))
            let pc = try P256.KeyAgreement.PrivateKey(rawRepresentation: try b(h, "pc_private"))
            XCTAssertEqual(phone.publicKey.x963Representation, try b(h, "phone_epk"))
            XCTAssertEqual(pc.publicKey.x963Representation, try b(h, "pc_epk"))
            let ss = try LinkCrypto.sharedSecret(phone, peerX963: try b(h, "pc_epk"))
            XCTAssertEqual(ss, try b(h, "shared_secret"))
            XCTAssertEqual(try LinkCrypto.sharedSecret(pc, peerX963: try b(h, "phone_epk")), ss)
            let th = LinkCrypto.transcript(mode: mode, id: id, epkPhone: try b(h, "phone_epk"), noncePhone: try b(h, "phone_nonce"),
                                           epkPC: try b(h, "pc_epk"), noncePC: try b(h, "pc_nonce"))
            XCTAssertEqual(th, try b(h, "transcript_hash"))
            let k = LinkCrypto.derive(psk: try b(h, "psk"), shared: ss, transcriptHash: th)
            XCTAssertEqual(k.phoneToPC, try b(h, "key_phone_to_pc"))
            XCTAssertEqual(k.pcToPhone, try b(h, "key_pc_to_phone"))
            XCTAssertEqual(LinkCrypto.mac(key: k.macPC, th: th), try b(h, "pc_mac"))
            XCTAssertEqual(LinkCrypto.mac(key: k.macPhone, th: th), try b(h, "phone_mac"))
            XCTAssertTrue(LinkCrypto.macValid(try b(h, "pc_mac"), key: k.macPC, th: th))
            XCTAssertFalse(LinkCrypto.macValid(try b(h, "phone_mac"), key: k.macPC, th: th))

            // Sealed frames: the phone seals the literal plain bytes with the phone->PC key.
            var phoneSend = SealedChannel(sendKey: k.phoneToPC, recvKey: k.pcToPhone)
            for f in try XCTUnwrap(h["phone_to_pc"] as? [[String: Any]]) {
                let plain = try XCTUnwrap(f["plain"] as? String)
                XCTAssertEqual(B64.url(try phoneSend.seal(Data(plain.utf8))), f["frame"] as? String)
            }
            var pcRecv = SealedChannel(sendKey: k.pcToPhone, recvKey: k.phoneToPC)
            for f in try XCTUnwrap(h["phone_to_pc"] as? [[String: Any]]) {
                let opened = try pcRecv.open(try b(f, "frame"))
                XCTAssertEqual(String(data: opened, encoding: .utf8), f["plain"] as? String)
            }
            var phoneRecv = SealedChannel(sendKey: k.phoneToPC, recvKey: k.pcToPhone)
            for f in try XCTUnwrap(h["pc_to_phone"] as? [[String: Any]]) {
                let opened = try phoneRecv.open(try b(f, "frame"))
                XCTAssertEqual(String(data: opened, encoding: .utf8), f["plain"] as? String)
            }
            var pcSend = SealedChannel(sendKey: k.pcToPhone, recvKey: k.phoneToPC)
            for f in try XCTUnwrap(h["pc_to_phone"] as? [[String: Any]]) {
                let plain = try XCTUnwrap(f["plain"] as? String)
                XCTAssertEqual(B64.url(try pcSend.seal(Data(plain.utf8))), f["frame"] as? String)
            }
        }
    }

    func testTamperedFrameIsRejected() throws {
        let h = try XCTUnwrap((try vectors()["handshakes"] as? [[String: Any]])?.first)
        let th = try b(h, "transcript_hash")
        let k = LinkCrypto.derive(psk: try b(h, "psk"), shared: try b(h, "shared_secret"), transcriptHash: th)
        let frames = try XCTUnwrap(h["pc_to_phone"] as? [[String: Any]])
        var bad = try b(frames[0], "frame")
        bad[bad.startIndex] ^= 0x01
        var ch = SealedChannel(sendKey: k.phoneToPC, recvKey: k.pcToPhone)
        XCTAssertThrowsError(try ch.open(bad)) { XCTAssertEqual($0 as? LinkError, .frame) }
        // Out of order (counter mismatch) and truncated frames fail too.
        var ch2 = SealedChannel(sendKey: k.phoneToPC, recvKey: k.pcToPhone)
        XCTAssertThrowsError(try ch2.open(try b(frames[1], "frame")))
        XCTAssertThrowsError(try ch2.open(Data([1, 2, 3])))
    }

    func testBase64URLRoundTrip() {
        let d = Data([0xfb, 0xff, 0xfe, 0x00, 0x10])
        XCTAssertEqual(B64.fromURL(B64.url(d)), d)
        XCTAssertFalse(B64.url(d).contains("="))
    }
}
