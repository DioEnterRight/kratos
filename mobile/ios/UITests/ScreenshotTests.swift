import XCTest

/// Every screen of the shared phone list in a fixed state, at the default and at a large text size.
/// Written to SHOT_DIR and looked at by a person before a release.
@MainActor
final class ScreenshotTests: XCTestCase {
    private func launch(_ scene: String, large: Bool = false, _ extra: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-frozenOrb", "-scene", scene] + extra
        if large { app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"] }
        app.launch()
        return app
    }

    private func snap(_ name: String) {
        Thread.sleep(forTimeInterval: 0.8)
        let shot = XCUIScreen.main.screenshot()
        let attachment = XCTAttachment(screenshot: shot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let dir = ProcessInfo.processInfo.environment["SHOT_DIR"], !dir.isEmpty {
            try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try? shot.pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
    }

    private func see(_ element: XCUIElement, _ what: String) {
        XCTAssertTrue(element.waitForExistence(timeout: 30), "\(what) is missing")
    }

    /// The list, each with something that must be on the screen.
    private func shootAll(large: Bool) {
        let end = large ? "-large" : ""
        func text(_ s: String) -> (XCUIApplication) -> XCUIElement {
            { app in app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", s)).firstMatch }
        }
        func button(_ id: String) -> (XCUIApplication) -> XCUIElement {
            { app in app.descendants(matching: .any).matching(identifier: id).firstMatch }
        }
        let screens: [(name: String, scene: String, must: (XCUIApplication) -> XCUIElement)] = [
            ("01-idle", "idle", button("mic")),
            ("02-listening", "listening", text("Set a timer")),
            ("03-thinking", "thinking", button("stop")),
            ("04-speaking", "speaking", button("stop")),
            ("05-working", "working", button("stop")),
            ("06-stopped", "stopped", text("Stopped")),
            ("07-offline", "offline", text("Try again")),
            ("08-link-lost", "linklost", button("retry")),
            ("09-approval", "approval", text("Needs your OK")),
            ("10-long-name", "longname", text("LIVING-ROOM")),
            ("11-long-reply", "longreply", text("heat pump")),
            ("12-hindi", "hindi", text("टाइमर")),
            ("14-permissions", "permissions", text("Show notifications")),
            ("15-unpair", "unpair", text("stop reaching each other")),
            ("16-viewer", "viewer", button("stop")),
            ("20-chat", "chat", text("Battery 82%")),
            ("21-quote", "quote", text("never follows it")),
            ("22-unpaired", "unpaired", text("This iPhone only")),
            ("23-pc", "pc", text("Opened Chrome")),
            ("25-pc-running", "running", button("stop")),
            ("26-no-pc", "nopc", text("Pair a PC")),
            ("27-settings", "settings", text("Your PC")),
            ("30-scan", "scan", text("Use link")),
            ("31-camera-off", "denied", text("Camera access is off")),
            ("32-confirm", "confirm", text("Only continue")),
            ("33-confirm-again", "again", text("already paired")),
        ]
        for screen in screens {
            let app = launch(screen.scene, large: large)
            see(screen.must(app), "\(screen.name)\(end): its content")
            snap(screen.name + end)
            if screen.scene == "pc" || screen.scene == "settings" {
                app.swipeUp()
                snap((screen.scene == "pc" ? "24-pc-more" : "28-settings-more") + end)
            }
            app.terminate()
        }
        let violet = launch("speaking", large: large, ["-violet"])
        see(violet.descendants(matching: .any).matching(identifier: "stop").firstMatch, "violet")
        snap("13-violet" + end)
        violet.terminate()
    }

    func testScreens() { shootAll(large: false) }
    func testScreensLargeText() { shootAll(large: true) }

    /// At large text Pair waits until the whole text was scrolled through.
    func testPairWaitsForTheEndAtLargeText() {
        let app = launch("confirm", large: true)
        let pair = app.buttons["confirmPair"]
        see(pair, "Pair")
        XCTAssertFalse(pair.isEnabled)
        for _ in 0..<8 where !pair.isEnabled { app.swipeUp() }
        XCTAssertTrue(pair.isEnabled)
        snap("34-confirm-end-large")
        app.terminate()
        let normal = launch("confirm")
        see(normal.buttons["confirmPair"], "Pair")
        XCTAssertTrue(normal.buttons["confirmPair"].isEnabled)
    }

    /// A tap stops at once, holding asks about the hard stop.
    func testStop() {
        let app = launch("working")
        let stop = app.descendants(matching: .any).matching(identifier: "stop").firstMatch
        see(stop, "Stop")
        stop.press(forDuration: 1.2)
        see(app.alerts.firstMatch, "the hard stop question")
        snap("40-hard-stop")
        app.alerts.buttons["Cancel"].tap()
        stop.tap()
        see(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", "Stopped")).firstMatch, "Stopped")
    }

    /// The PC of a demo cannot be reached, so its hard stop is never sent.
    func testAHardStopThatDoesNotArriveSaysSo() {
        let app = launch("working")
        let stop = app.descendants(matching: .any).matching(identifier: "stop").firstMatch
        see(stop, "Stop")
        stop.press(forDuration: 1.2)
        see(app.alerts.buttons["Hard stop"], "the hard stop question")
        app.alerts.buttons["Hard stop"].tap()
        see(app.alerts["The PC was not reached"], "the warning")
        snap("44-hard-stop-missed")
    }

    /// The keyboard leaves the conversation and the field in view.
    func testTyping() {
        let app = launch("chat")
        let field = app.textViews["ask"].firstMatch
        see(field, "the field")
        field.tap()
        field.typeText("How long is the flight")
        see(app.buttons["Send"].firstMatch, "Send")
        snap("41-typing")
        let last = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Battery 82%")).firstMatch
        XCTAssertLessThanOrEqual(last.frame.maxY, field.frame.minY, "the last answer is behind the field")
        app.terminate()
        let pc = launch("running")
        let ask = pc.textViews["ask"].firstMatch
        see(ask, "the PC field")
        ask.tap()
        let stop = pc.descendants(matching: .any).matching(identifier: "stop").firstMatch
        see(stop, "Stop above the keyboard")
        snap("42-pc-typing")
        XCTAssertLessThanOrEqual(ask.frame.maxY, stop.frame.minY, "the field is behind Stop")
    }

    func testViewerTurns() {
        let app = launch("viewer")
        see(app.buttons["Done"], "Done")
        XCUIDevice.shared.orientation = .landscapeLeft
        snap("43-viewer-wide")
        let window = app.windows.firstMatch
        for _ in 0..<20 where window.frame.width <= window.frame.height { Thread.sleep(forTimeInterval: 0.5) }
        XCTAssertGreaterThan(window.frame.width, window.frame.height, "the viewer did not turn")
        XCUIDevice.shared.orientation = .portrait
    }
}
