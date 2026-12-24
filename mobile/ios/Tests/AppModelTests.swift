import UIKit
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

    func testALinkThatCannotBeUsedSaysSo() {
        let m = model("unpaired")
        m.handle(url: URL(string: "kratos://pair?v=9")!)
        XCTAssertTrue(m.showPair)
        XCTAssertNotNil(m.linkProblem)
        XCTAssertNil(m.link.pendingPairing)
        let key = B64.url(Data(repeating: 7, count: 32))
        m.handle(url: URL(string: "kratos://pair?v=1&i=other&k=\(key)&p=1&h=10.0.0.2&n=Other")!)
        XCTAssertNil(m.linkProblem)
        // A broken link leaves the pairing on the screen alone.
        m.handle(url: URL(string: "kratos://pair?v=9")!)
        XCTAssertEqual(m.link.pendingPairing?.id, "other")
        XCTAssertNil(m.linkProblem)
    }

    /// The pairing screen promises that links and the clipboard start switched off.
    func testPairingSwitchesLinksAndTheClipboardOff() {
        let m = model("idle")
        m.settings.setAllowed("clip_get", true)
        m.settings.setAllowed("open_url", true)
        m.settings.setAllowed("torch", false)
        m.link.onPaired?()
        XCTAssertFalse(m.settings.isAllowed("clip_get"))
        XCTAssertFalse(m.settings.isAllowed("open_url"))
        XCTAssertFalse(m.settings.isAllowed("torch"), "what the user switched off stays off")
        XCTAssertTrue(m.settings.isAllowed("battery"))
    }

    /// The Stop button under the PC screen comes and goes while something is being read.
    func testThePictureKeepsItsZoomWhenItsRoomChanges() {
        let image = UIGraphicsImageRenderer(size: CGSize(width: 400, height: 200)).image { $0.fill(CGRect(x: 0, y: 0, width: 400, height: 200)) }
        let view = ZoomView(image: image)
        view.frame = CGRect(x: 0, y: 0, width: 400, height: 600)
        view.layoutIfNeeded()
        view.zoomScale = 4
        view.contentOffset = CGPoint(x: 600, y: 100)
        view.frame = CGRect(x: 0, y: 0, width: 400, height: 500)
        view.layoutIfNeeded()
        XCTAssertEqual(view.zoomScale, 4, accuracy: 0.01)
        XCTAssertEqual(view.contentOffset.x, 600, accuracy: 2)
        XCTAssertEqual(view.contentOffset.y, 150, accuracy: 2)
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
