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

    func testNamesCarryNoTricks() {
        XCTAssertEqual(cleanName("My\u{202E}PC\n\u{0007}\u{200B}\u{2028} home "), "MyPC home")
        XCTAssertEqual(cleanName("\u{202E}\n"), "PC")
        XCTAssertEqual(cleanName(String(repeating: "a", count: 90)).count, 64)
        let key = B64.url(Data(repeating: 7, count: 32))
        let link = PairingLink.parse("kratos://pair?v=1&i=abc&k=\(key)&p=1&h=10.0.0.2&n=Home%E2%80%AE%0APC")
        XCTAssertEqual(link?.name, "HomePC")
    }

    /// A file name in an approval must not read as another one, and an approval never disappears.
    func testTextFromThePCCarriesNoTricks() {
        XCTAssertEqual(cleanText("Delete invoice\u{202E}fdp.exe\u{0007}\n", limit: 100), "Delete invoicefdp.exe")
        XCTAssertEqual(cleanText("two\nlines\tand a tab", limit: 100), "two\nlines\tand a tab")
        XCTAssertEqual(cleanText("क्\u{200D}ष", limit: 100), "क्\u{200D}ष")
        XCTAssertEqual(cleanText(String(repeating: "a", count: 5000), limit: 2000).count, 2000)
        XCTAssertEqual(PCState(["pending": "Run a\u{2066}b"]).pending, "Run ab")
        XCTAssertEqual(PCState(["pending": "\u{202E}"]).word, "Needs your OK")
        XCTAssertNil(PCState(["pending": ""]).pending)
        XCTAssertNil(PCState(["pending": NSNull()]).pending)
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
        // Only hosts on this network.
        for host in ["8.8.8.8", "evil.example.com", "localhost", "127.0.0.1", "172.32.0.1", "100.128.0.1",
                     "192.169.0.1", "2001:db8::1", "::1", "pc.local.example.com", "0x0a000001", "10.0.0.1.5",
                     "010.0.0.1", "192.168.001.1"] {
            XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=\(host)")), host)
        }
        for host in ["10.1.2.3", "172.16.0.9", "172.31.255.1", "192.168.0.4", "169.254.10.1", "100.64.0.1",
                     "100.127.9.9", "fd12:3456::1", "fe80::1", "My-PC.local", "my_pc.local"] {
            XCTAssertNotNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=\(host)")), host)
        }
        // One stray host spoils the link.
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=192.168.1.2,8.8.8.8")))
        XCTAssertNotNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=127.0.0.1"), allowLoopback: true))
        let nine = (1...9).map { "10.0.0.\($0)" }.joined(separator: ",")
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "h=192.168.1.2", with: "h=\(nine)")))
        XCTAssertNil(PairingLink.parse(good.replacingOccurrences(of: "i=abc", with: "i=" + String(repeating: "a", count: 65))))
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
