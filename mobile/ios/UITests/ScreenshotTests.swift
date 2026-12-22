import XCTest

/// Screens in demo mode, attached to the result and written to SHOT_DIR for review.
@MainActor
final class ScreenshotTests: XCTestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    private func launch(_ extra: [String] = [], largeText: Bool = false) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-frozenOrb"] + extra
        if largeText {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        }
        app.launch()
        return app
    }

    private func snap(_ name: String) {
        Thread.sleep(forTimeInterval: 1.0)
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

    private func open(_ tab: String, in app: XCUIApplication) {
        let button = app.tabBars.buttons[tab]
        XCTAssertTrue(button.waitForExistence(timeout: 30))
        button.tap()
    }

    private func tour(_ app: XCUIApplication, prefix: String) {
        XCTAssertTrue(app.tabBars.buttons["Home"].waitForExistence(timeout: 30))
        snap("\(prefix)1-home")
        open("PC", in: app)
        snap("\(prefix)2-pc")
        app.swipeUp()
        snap("\(prefix)3-pc-more")
        open("Settings", in: app)
        snap("\(prefix)4-settings")
        app.swipeUp()
        snap("\(prefix)5-settings-more")
    }

    func testLinked() {
        tour(launch(), prefix: "linked-")
    }

    func testFirstRun() {
        let app = launch(["-unlinked"])
        XCTAssertTrue(app.buttons["mic"].waitForExistence(timeout: 30))
        snap("empty-1-home")
        open("PC", in: app)
        snap("empty-2-pc")
    }

    func testPairing() {
        let scan = launch(["-unlinked", "-scanDemo"])
        XCTAssertTrue(scan.buttons["Use link"].waitForExistence(timeout: 30))
        snap("pair-1-scan")
        scan.terminate()
        let confirm = launch(["-unlinked", "-pairDemo"])
        XCTAssertTrue(confirm.buttons["confirmPair"].waitForExistence(timeout: 30))
        snap("pair-2-confirm")
        confirm.terminate()
        let replace = launch(["-pairDemo"])
        XCTAssertTrue(replace.buttons["confirmPair"].waitForExistence(timeout: 30))
        snap("pair-3-replace")
    }

    func testLargeText() {
        let app = launch(largeText: true)
        tour(app, prefix: "large-")
        app.terminate()
        let empty = launch(["-unlinked"], largeText: true)
        XCTAssertTrue(empty.buttons["mic"].waitForExistence(timeout: 30))
        snap("large-empty-home")
        empty.terminate()
        let confirm = launch(["-unlinked", "-pairDemo"], largeText: true)
        XCTAssertTrue(confirm.buttons["confirmPair"].waitForExistence(timeout: 30))
        snap("large-pair-confirm")
    }
}
