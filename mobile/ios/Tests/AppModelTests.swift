import XCTest
@testable import Kratos

@MainActor
final class AppModelTests: XCTestCase {
    private func model(_ scene: String) -> AppModel { AppModel(arguments: ["-demo", "-scene", scene]) }

    func testCancelEndsPairingAtOnce() {
        let m = model("confirm")
        let link = m.link.pendingPairing!
        XCTAssertTrue(m.showPair)
        m.pair(link)
        XCTAssertTrue(m.pairBusy)
        m.cancelPairing()
        XCTAssertFalse(m.pairBusy)
        XCTAssertFalse(m.showPair)
        m.pairingClosed()
        XCTAssertNil(m.link.pendingPairing)
        XCTAssertNil(m.link.pc)
    }

    func testANewLinkReplacesARunningPairing() {
        let m = model("confirm")
        m.pair(m.link.pendingPairing!)
        let key = B64.url(Data(repeating: 7, count: 32))
        m.handle(url: URL(string: "kratos://pair?v=1&i=other&k=\(key)&p=1&h=10.0.0.2&n=Other")!)
        XCTAssertFalse(m.pairBusy, "nothing pairs until the new link is confirmed")
        XCTAssertEqual(m.link.pendingPairing?.id, "other")
        m.cancelPairing()
    }

    func testTheCoreShowsWhatHappens() {
        XCTAssertEqual(model("idle").phase, .idle)
        XCTAssertEqual(model("listening").phase, .listening)
        XCTAssertEqual(model("thinking").phase, .thinking)
        XCTAssertEqual(model("speaking").phase, .speaking)
        XCTAssertEqual(model("working").phase, .working)
        XCTAssertEqual(model("stopped").phase, .stopped)
        XCTAssertEqual(model("offline").phase, .offline)
        XCTAssertEqual(model("unpaired").phase, .idle)
    }

    func testStopEndsWhatRunsUntilTheNextQuestion() async {
        let m = model("working")
        XCTAssertTrue(m.phase.running)
        m.assistant.stop()
        XCTAssertFalse(m.assistant.busy)
        XCTAssertEqual(m.assistant.messages.last?.text, "Stopped.")
        m.assistant.target = .phone
        XCTAssertEqual(m.phase, .stopped)
        await m.assistant.submit("2+2")
        XCTAssertEqual(m.phase == .stopped, false)
        XCTAssertEqual(m.assistant.messages.last?.text.contains("4"), true)
    }
}
