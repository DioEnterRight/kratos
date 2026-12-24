import XCTest
@testable import Kratos

@MainActor
final class ActionsTests: XCTestCase {
    func testUrlValidation() {
        XCTAssertNotNil(DeviceActions.validated("https://example.com/a?b=c"))
        XCTAssertNotNil(DeviceActions.validated("http://example.com"))
        XCTAssertNotNil(DeviceActions.validated("tel:+911234567"))
        XCTAssertNotNil(DeviceActions.validated("mailto:a@b.com"))
        XCTAssertNil(DeviceActions.validated("javascript:alert(1)"))
        XCTAssertNil(DeviceActions.validated("file:///etc/passwd"))
        XCTAssertNil(DeviceActions.validated("sms:123"))
        XCTAssertNil(DeviceActions.validated("kratos://pair?x=1"))
        XCTAssertNil(DeviceActions.validated("https://"))
        XCTAssertEqual(DeviceActions.validated("geo:12.5,77.1")?.absoluteString, "https://maps.apple.com/?ll=12.5,77.1")
        XCTAssertEqual(DeviceActions.validated("geo:0,0?q=Connaught%20Place")?.absoluteString, "https://maps.apple.com/?q=Connaught%20Place")
        XCTAssertEqual(DeviceActions.validated("geo:12.5,77.1?z=12&q=Cafe")?.absoluteString, "https://maps.apple.com/?ll=12.5,77.1&q=Cafe")
        XCTAssertEqual(DeviceActions.validated("geo:12.5,77.1?z=12")?.absoluteString, "https://maps.apple.com/?ll=12.5,77.1")
        XCTAssertNil(DeviceActions.validated("geo:somewhere"))
        XCTAssertNil(DeviceActions.validated("geo:1,2abc"))
        XCTAssertEqual(DeviceActions.validated("geo:-1,2;u=35")?.absoluteString, "https://maps.apple.com/?ll=-1,2")
    }

    func testDoGating() async {
        let a = DeviceActions()
        let none = await a.runDo(op: "battery", args: [:], allowed: [])
        XCTAssertFalse(none.ok)
        let unsupported = await a.runDo(op: "open_app", args: ["name": "chrome"], allowed: Set(DeviceActions.supportedOps))
        XCTAssertFalse(unsupported.ok)
        XCTAssertFalse(DeviceActions.supportedOps.contains("volume"))
        let bad = await a.runDo(op: "open_url", args: ["url": "file:///x"], allowed: ["open_url"])
        XCTAssertFalse(bad.ok)
        let badTimer = await a.runDo(op: "timer", args: ["seconds": 0], allowed: ["timer"])
        XCTAssertFalse(badTimer.ok)
        let badAlarm = await a.runDo(op: "alarm", args: ["hour": 25, "minute": 0], allowed: ["alarm"])
        XCTAssertFalse(badAlarm.ok)
    }

    /// Links and calls have their own switches: one must not open what the other keeps shut.
    func testALinkToANumberNeedsTheCallSwitch() async {
        let a = DeviceActions()
        for url in ["tel:+911234567", "TEL:+911234567"] {
            let r = await a.runDo(op: "open_url", args: ["url": url], allowed: ["open_url"])
            XCTAssertFalse(r.ok)
            XCTAssertEqual(r.text, "Switched off on this phone: dial")
        }
    }

    func testWhatThePCSaysIsCleanedAndBounded() async {
        let a = DeviceActions()
        var said: [String] = []
        a.speak = {
            said.append($0)
            return true
        }
        let spoken = await a.runDo(op: "say", args: ["text": "Open\u{202E} it" + String(repeating: "a", count: 5000)], allowed: ["say"])
        XCTAssertTrue(spoken.ok)
        XCTAssertEqual(said.count, 1)
        XCTAssertTrue(said[0].hasPrefix("Open it"))
        XCTAssertLessThanOrEqual(said[0].count, 2000)
    }

    /// The PC repeats this answer to the user, so words nobody heard must not count as spoken.
    func testWhatWasNotSpokenIsNotReportedAsSpoken() async {
        let a = DeviceActions()
        a.speak = { _ in false }
        let busy = await a.runDo(op: "say", args: ["text": "Dinner is ready"], allowed: ["say"])
        XCTAssertFalse(busy.ok)
        a.speak = { _ in true }
        let empty = await a.runDo(op: "say", args: ["text": " \u{202E} "], allowed: ["say"])
        XCTAssertFalse(empty.ok)

        let voice = VoiceService()
        voice.seedDemo(listening: true)
        XCTAssertFalse(voice.speak("Dinner is ready", language: .english))
    }

    func testAReplacedKeyThatCannotBeSavedKeepsTheOldOne() {
        let store = StuckStore()
        let s = Settings(defaults: UserDefaults(suiteName: "kratos.test.\(UUID().uuidString)")!, store: store)
        XCTAssertTrue(s.setGeminiKey("old"))
        store.stuck = true
        XCTAssertFalse(s.setGeminiKey("new"))
        XCTAssertTrue(s.hasGeminiKey, "questions still go out with the old key")
        XCTAssertEqual(s.geminiKey, "old")
    }

    func testPretty() {
        XCTAssertEqual(DeviceActions.pretty(300), "5 min")
        XCTAssertEqual(DeviceActions.pretty(45), "45 s")
        XCTAssertEqual(DeviceActions.pretty(7200), "2 h")
        XCTAssertEqual(DeviceActions.pretty(90), "1 min 30 s")
    }

    func testEveryAbilityHasASwitch() {
        XCTAssertEqual(PermissionsView.listed.sorted(), DeviceActions.supportedOps.sorted())
    }

    func testAccentsAvoidMeaningfulColours() {
        XCTAssertEqual(Accent.allCases.map(\.title), ["Cyan", "Violet", "Blue", "Rose", "White"])
        // A colour an older version offered falls back to the default.
        let d = UserDefaults(suiteName: "kratos.test.\(UUID().uuidString)")!
        d.set("amber", forKey: "accent")
        XCTAssertEqual(Settings(defaults: d, store: MemoryStore()).accent, .cyan)
    }

    func testSettingsPersistAndKey() {
        let d = UserDefaults(suiteName: "kratos.test.\(UUID().uuidString)")!
        let store = MemoryStore()
        let s = Settings(defaults: d, store: store)
        XCTAssertFalse(s.hasGeminiKey)
        // The clipboard and links are off until the user turns them on.
        XCTAssertFalse(s.isAllowed("clip_get"))
        XCTAssertFalse(s.isAllowed("clip_set"))
        XCTAssertFalse(s.isAllowed("open_url"))
        XCTAssertTrue(s.isAllowed("battery"))
        s.setGeminiKey("  abc ")
        XCTAssertEqual(s.geminiKey, "abc")
        XCTAssertTrue(s.hasGeminiKey)
        s.setAllowed("torch", false)
        let s2 = Settings(defaults: d, store: store)
        XCTAssertFalse(s2.isAllowed("torch"))
        XCTAssertTrue(s2.isAllowed("timer"))
        s2.setGeminiKey("")
        XCTAssertNil(s2.geminiKey)
    }
}
