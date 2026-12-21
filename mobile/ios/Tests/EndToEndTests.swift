import XCTest
@testable import Kratos

/// Runs only when KRATOS_LINK_URL (a kratos://pair link served by the PC side) is set.
@MainActor
final class EndToEndTests: XCTestCase {
    func testRealPC() async throws {
        guard let raw = ProcessInfo.processInfo.environment["KRATOS_LINK_URL"], !raw.isEmpty else {
            throw XCTSkip("KRATOS_LINK_URL not set")
        }
        let link = try XCTUnwrap(PairingLink.parse(raw), "KRATOS_LINK_URL is not a kratos://pair link")
        let mgr = LinkManager(store: MemoryStore(), deviceName: "iOS e2e", appVersion: "e2e")
        var ops: [String] = []
        mgr.capabilities = { DeviceActions.supportedOps }
        mgr.onDo = { op, _ in
            ops.append(op)
            return ActionResult(ok: op == "battery", text: "e2e", data: ["level": 50, "charging": false])
        }
        try await mgr.pair(link)                                   // pair, then reconnect as a device (+ hi)
        XCTAssertNotNil(mgr.pc)
        try await waitFor(15, "device connection") { mgr.status == .connected }
        let reply = try await mgr.ask("hi")
        XCTAssertFalse(reply.isEmpty)
        if ProcessInfo.processInfo.environment["KRATOS_LINK_EXPECT_DO"] == "1" {
            try await waitFor(10, "a do from the PC") { !ops.isEmpty }
        } else {
            try? await Task.sleep(nanoseconds: 1_500_000_000)
        }
        mgr.stop()
    }
}
