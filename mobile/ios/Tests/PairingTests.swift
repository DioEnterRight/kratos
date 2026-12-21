import XCTest
@testable import Kratos

final class PairingTests: XCTestCase {
    func testVectorLink() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "vectors", withExtension: "json"))
        let o = try XCTUnwrap(JSON.parse(try Data(contentsOf: url)))
        let p = try XCTUnwrap(o["pairing_link"] as? [String: Any])
        let l = try XCTUnwrap(PairingLink.parse(try XCTUnwrap(p["link"] as? String)))
        XCTAssertEqual(l.id, p["id"] as? String)
        XCTAssertEqual(B64.url(l.key), p["key"] as? String)
        XCTAssertEqual(l.port, p["port"] as? Int)
        XCTAssertEqual(l.hosts, p["hosts"] as? [String])
        XCTAssertEqual(l.name, p["name"] as? String)
    }

    func testRejectsBadLinks() {
        let key = B64.url(Data(repeating: 7, count: 32))
        let good = "kratos://pair?v=1&i=abc&k=\(key)&p=47815&h=192.168.1.2&n=PC"
        XCTAssertNotNil(PairingLink.parse(good))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "v=1", with: "v=2")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "kratos://", with: "https://")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "pair?", with: "other?")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "p=47815", with: "p=0")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "p=47815", with: "p=99999")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=evil.com/x")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: key, with: "AAAA")))
        XCTAssertNil(PairingLink.parse("not a link"))
        XCTAssertEqual(PairingLink.parse("  " + good + "\n")?.name, "PC")
    }

    func testNameDecoding() throws {
        let key = B64.url(Data(repeating: 1, count: 32))
        let l = try XCTUnwrap(PairingLink.parse("kratos://pair?v=1&i=x&k=\(key)&p=1&h=a.local,10.0.0.5&n=Dad%27s%20PC"))
        XCTAssertEqual(l.name, "Dad's PC")
        XCTAssertEqual(l.hosts, ["a.local", "10.0.0.5"])
        XCTAssertEqual(linkURL(host: "10.0.0.5", port: 9)?.absoluteString, "ws://10.0.0.5:9/link")
        XCTAssertEqual(linkURL(host: "fe80::1", port: 9)?.absoluteString, "ws://[fe80::1]:9/link")
    }
}
